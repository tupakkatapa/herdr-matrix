//! Kinds of agents, as `kinds.json` names them, and a reader for each kind
//! whose own record of a turn the bot knows: Claude Code's transcripts,
//! pi's sessions and OpenCode's database. A reader gives the `Turn`.

mod claude;
mod opencode;
mod pi;

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use crate::files::open_inside;
use crate::herdr::Agent;

/// Bytes of a session file read from its end
pub const TAIL: u64 = 512 * 1024;

/// An option of a question.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Opt {
    pub label: String,
    pub description: Option<String>,
}

/// A question of Claude's `AskUserQuestion`, or of OpenCode's question tool, which
/// names `multiSelect` `multiple`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Question {
    pub question: String,
    #[serde(alias = "multiple")]
    pub multi_select: bool,
    pub options: Vec<Opt>,
}

/// The questions an agent waits on, and their JSON as the transcript holds
/// it, which the choice's fingerprint is taken of.
#[derive(Clone, Debug, PartialEq)]
pub struct Questions {
    pub raw: Value,
    pub list: Vec<Question>,
}

impl From<Value> for Questions {
    fn from(raw: Value) -> Self {
        let one = |v: &Value| serde_json::from_value(v.clone()).unwrap_or_default();
        let list = match &raw {
            Value::Array(items) => items.iter().map(one).collect(),
            other => vec![one(other)],
        };
        Self { raw, list }
    }
}

/// What an agent did since the last prompt: its messages as (id, text),
/// and the questions it waits on, if any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    /// The id of the last prompt's entry; none when the transcript has none
    pub prompt: Option<String>,
    pub messages: Vec<(Option<String>, String)>,
    /// The messages of the turn before the last prompt: a prompt that
    /// waited for that turn starts at once, before the bot reads its end
    pub earlier: Vec<(Option<String>, String)>,
    pub question: Option<Questions>,
    /// A call of a tool other than a question waits for its result, as on a
    /// permission prompt
    pub tool_waits: bool,
}

/// The kinds by herdr's label; `module.nix` reads the same file
static KINDS: LazyLock<IndexMap<String, Facts>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("kinds.json")).expect("kinds.json is a table of kinds")
});

/// What `kinds.json` says of a kind that the bot needs.
#[derive(Deserialize)]
struct Facts {
    /// The name the chat gives it
    name: String,
    program: String,
    /// The variables of its state directory, each a path under it, empty
    /// for the directory itself
    variables: IndexMap<String, String>,
    /// The same variables, each a path under `$HOME` when it is unset
    defaults: IndexMap<String, String>,
}

/// The agent program in a pane: herdr's label for it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Kind(String);

/// The reader of each kind of the table, by herdr's label
const READERS: [(&str, &dyn Reader); 3] = [
    ("claude", &claude::Claude),
    ("pi", &pi::Pi),
    ("opencode", &opencode::OpenCode),
];

impl Kind {
    #[must_use]
    pub fn parse(label: &str) -> Self {
        Self(label.to_owned())
    }

    /// herdr's name of it.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.0
    }

    fn facts(&self) -> Option<&'static Facts> {
        KINDS.get(&self.0)
    }

    /// The command that starts it.
    #[must_use]
    pub fn program(&self) -> &str {
        self.facts().map_or(self.label(), |f| f.program.as_str())
    }

    /// The directory `variable` names in `state`, the state directory of a
    /// confined agent of this kind.
    fn dir(&self, variable: &str, state: &Path) -> Option<PathBuf> {
        let below = self.facts()?.variables.get(variable)?;
        Some(if below.is_empty() {
            state.to_path_buf()
        } else {
            state.join(below)
        })
    }

    /// The directory `variable` names for an agent of this kind that is not
    /// confined: as `env` sets it, a leading `~` for `home`; else its
    /// default in `home`. A path that is not absolute is unset.
    fn host_dir(
        &self,
        variable: &str,
        env: &dyn Fn(&str) -> Option<String>,
        home: &Path,
    ) -> Option<PathBuf> {
        let default = self.facts()?.defaults.get(variable)?;
        let set = env(variable)
            .map(PathBuf::from)
            .map(|path| match path.strip_prefix("~") {
                Ok(rest) => home.join(rest),
                Err(_) => path,
            })
            .filter(|path| path.is_absolute());
        Some(set.unwrap_or_else(|| home.join(default)))
    }

    fn reader(&self) -> Option<&'static dyn Reader> {
        let (_, reader) = READERS.into_iter().find(|(label, _)| *label == self.0)?;
        Some(reader)
    }
}

/// The kind the settings take when they name none.
impl Default for Kind {
    fn default() -> Self {
        Self::parse("claude")
    }
}

/// A kind of the settings: one of the table.
impl TryFrom<String> for Kind {
    type Error = String;

    fn try_from(label: String) -> Result<Self, String> {
        if KINDS.contains_key(&label) {
            Ok(Self(label))
        } else {
            Err(format!("unknown agent kind \"{label}\""))
        }
    }
}

/// The name the chat gives it.
impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(
            self.facts()
                .map_or(self.label(), |facts| facts.name.as_str()),
        )
    }
}

/// A record that is there but was not read this time, such as a database
/// that is busy: a later read may give the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unread;

/// A turn read from a record; None when there is no record to read.
pub type Read = Result<Option<Turn>, Unread>;

/// How the bot reads the record of a turn that agents of one kind keep.
/// Each message of a turn has an id that stays the same while the record
/// grows, as the bot posts a message once by its id. A kind without an id
/// of its own for a message takes one from where the message starts in
/// the record, never from where it ends. A session herdr reports is the
/// agent's when herdr names the agent's kind for it.
trait Reader {
    /// The variable of the kind's own directory, where its records are.
    fn variable(&self) -> &'static str;

    /// What `agent`, as herdr lists it, did since the last prompt, from
    /// `dir`, the kind's own directory; None when its record is not found.
    fn turn(&self, agent: &Agent, dir: &Path, cx: &mut Cx) -> Read;

    /// What a confined agent did since the last prompt, from its newest
    /// session in `dir`, the kind's own directory in `state`, its state
    /// directory. The agent writes there: what it holds is read as
    /// untrusted.
    fn confined_turn(&self, dir: &Path, state: &Path, cx: &mut Cx) -> Read;

    /// True when the record of `agent` is found by its folder, with no id
    /// from herdr: two such agents in one folder cannot be told apart.
    fn by_folder(&self, agent: &Agent) -> bool;
}

/// What a reader uses beside the record: the clock, in seconds since the
/// epoch, the journal, the bot's environment, and what reads keep.
struct Cx<'a> {
    now: &'a dyn Fn() -> f64,
    log: &'a dyn Fn(&str),
    env: &'a dyn Fn(&str) -> Option<String>,
    kept: &'a mut opencode::Kept,
    parsed: &'a mut Parsed,
}

/// The turn of each session file read, with the length and time of the
/// file it was read from
type Parsed = HashMap<PathBuf, ((u64, Option<SystemTime>), Turn)>;

/// The kind and the state directory of a confined agent, as its settings
/// name them.
#[derive(Clone, Copy)]
pub struct Confined<'a> {
    pub kind: &'a Kind,
    pub state: &'a Path,
}

/// The turn the bot asks for: of `agent`, which is `confined` when
/// settings confine the agents of its folder, with `siblings`, the other
/// agents herdr lists in that folder. A read takes the time from `now`, in
/// seconds since the epoch, and says in the journal `log` why it failed.
#[derive(Clone, Copy)]
pub struct Ask<'a> {
    pub agent: &'a Agent,
    pub confined: Option<Confined<'a>>,
    pub siblings: &'a [&'a Agent],
    pub now: &'a dyn Fn() -> f64,
    pub log: &'a dyn Fn(&str),
}

/// A variable of the environment
pub type Env = Box<dyn Fn(&str) -> Option<String>>;

/// The readers of the records, with where the records of agents that are
/// not confined are: by the variables of `env`, else in `home`; and what
/// the readers keep from one read to the next.
pub struct Records {
    env: Env,
    home: PathBuf,
    opencode: opencode::Kept,
    parsed: Parsed,
}

impl Records {
    #[must_use]
    pub fn new(env: Env, home: PathBuf) -> Self {
        Self {
            env,
            home,
            opencode: opencode::Kept::default(),
            parsed: Parsed::new(),
        }
    }

    /// The records as the bot's environment places them.
    #[must_use]
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").unwrap_or_default();
        Self::new(Box::new(|name| std::env::var(name).ok()), home.into())
    }

    /// What the agent of `ask` did since the last prompt, from its own
    /// record; None for a kind without a reader, and for a record that may
    /// be another agent's. A confined agent cannot tell herdr its session:
    /// in its folder, the one agent without a session is it, read from the
    /// newest session of its state directory. Its folder never reads a
    /// record of the host. An agent read by its folder alone gets none
    /// beside another such agent of its kind.
    ///
    /// # Errors
    /// `Unread` when the record is there but cannot be read now.
    pub fn read(&mut self, ask: &Ask) -> Read {
        let Ask {
            agent,
            confined,
            siblings,
            now,
            log,
        } = *ask;
        let cx = &mut Cx {
            now,
            log,
            env: &*self.env,
            kept: &mut self.opencode,
            parsed: &mut self.parsed,
        };
        if let Some(Confined { kind, state }) = confined {
            let alone = siblings.is_empty()
                || (agent.session.is_none() && siblings.iter().all(|b| b.session.is_some()));
            let Some(reader) = kind.reader().filter(|_| alone) else {
                return Ok(None);
            };
            return match kind.dir(reader.variable(), state) {
                Some(dir) => reader.confined_turn(&dir, state, cx),
                None => Ok(None),
            };
        }
        let Some(reader) = agent.kind.reader() else {
            return Ok(None);
        };
        let unsure = |b: &&Agent| b.kind == agent.kind && reader.by_folder(b);
        if reader.by_folder(agent) && siblings.iter().any(unsure) {
            return Ok(None);
        }
        match agent.kind.host_dir(reader.variable(), cx.env, &self.home) {
            Some(dir) => reader.turn(agent, &dir, cx),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
impl Records {
    /// Records with `home` for `$HOME` and no variable set.
    fn at(home: &Path) -> Self {
        Self::new(Box::new(|_| None), home.into())
    }

    /// The turn of `agent` alone in its folder and not confined, at the
    /// epoch, with no journal.
    fn turn(&mut self, agent: &Agent) -> Read {
        self.read(&alone(agent, None))
    }

    /// The turn of a confined agent of `kind` alone in its folder, as
    /// `turn` reads it.
    fn confined(&mut self, kind: &Kind, state: &Path) -> Read {
        let agent = Agent {
            pane_id: "w:p".into(),
            status: crate::herdr::Status::Idle,
            name: "w".into(),
            kind: kind.clone(),
            cwd: None,
            session: None,
        };
        self.read(&alone(&agent, Some(Confined { kind, state })))
    }
}

/// What the tests ask for: the turn of `agent` alone in its folder, at the
/// epoch, with no journal.
#[cfg(test)]
fn alone<'a>(agent: &'a Agent, confined: Option<Confined<'a>>) -> Ask<'a> {
    fn epoch() -> f64 {
        0.0
    }
    fn quiet(_: &str) {}
    Ask {
        agent,
        confined,
        siblings: &[],
        now: &epoch,
        log: &quiet,
    }
}

/// The turn that `parse` reads in the end of the newest session file two
/// levels below `sessions`, a directory in `state`. No symlink is followed
/// and only regular files are read.
fn newest_session(
    state: &Path,
    sessions: &Path,
    parsed: &mut Parsed,
    parse: fn(&str) -> Turn,
) -> Option<Turn> {
    if !fs::symlink_metadata(sessions).ok()?.is_dir() {
        return None;
    }
    let newest = newest(
        entries(sessions)
            .filter(|dir| dir.file_type().is_ok_and(|t| t.is_dir()))
            .flat_map(|dir| entries(&dir.path()).collect::<Vec<_>>()),
    )?;
    let file = open_inside(state, &newest).ok()?;
    session_turn(&newest, file, parsed, parse)
}

/// The turn that `parse` reads in the end of the session file `file` at
/// `path`; the one read before while the file keeps its length and time.
fn session_turn(
    path: &Path,
    file: fs::File,
    parsed: &mut Parsed,
    parse: fn(&str) -> Turn,
) -> Option<Turn> {
    let meta = file.metadata().ok()?;
    let stamp = (meta.len(), meta.modified().ok());
    if let Some((at, turn)) = parsed.get(path)
        && *at == stamp
    {
        return Some(turn.clone());
    }
    let turn = parse(&tail(file, TAIL)?);
    parsed.insert(path.to_owned(), (stamp, turn.clone()));
    Some(turn)
}

/// The entries of a directory, but hidden ones.
fn entries(dir: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
}

/// The newest regular `.jsonl` file of `entries`.
fn newest(entries: impl Iterator<Item = fs::DirEntry>) -> Option<PathBuf> {
    let (_, path) = entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max()?;
    Some(path)
}

/// The last `bytes` of a session file, from its first whole line.
fn tail(mut file: fs::File, bytes: u64) -> Option<String> {
    let end = file.seek(SeekFrom::End(0)).ok()?;
    let start = end.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).ok()?;
    let text = String::from_utf8_lossy(&data);
    Some(if start > 0 {
        text.split_once('\n')
            .map_or_else(String::new, |(_, rest)| rest.to_owned())
    } else {
        text.into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn symlinked_projects_give_no_turn() {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let outside = dir.path().join("outside/-w-a");
        fs::create_dir_all(&state).expect("mkdir");
        fs::create_dir_all(&outside).expect("mkdir");
        let line = serde_json::json!({"type": "assistant", "uuid": "u1",
            "message": {"content": [{"type": "text", "text": "secret"}]}});
        fs::write(outside.join("s.jsonl"), format!("{line}\n")).expect("write");
        std::os::unix::fs::symlink(dir.path().join("outside"), state.join("projects"))
            .expect("symlink");
        assert_eq!(
            Records::at(dir.path()).confined(&Kind::parse("claude"), &state),
            Ok(None)
        );
    }

    #[test]
    fn kind_of_the_settings_is_one_of_the_table() {
        let kind = |label: &str| serde_json::from_value::<Kind>(serde_json::json!(label));
        assert_eq!(kind("pi").expect("pi"), Kind::parse("pi"));
        assert_eq!(kind("claude").expect("claude"), Kind::default());
        assert!(kind("codex").is_err());
        assert!(Kind::parse("codex").reader().is_none());
        assert_eq!(
            ["claude", "pi", "codex"].map(|k| Kind::parse(k).to_string()),
            ["Claude Code", "pi", "codex"]
        );
    }

    #[test]
    fn each_kind_of_the_table_has_a_reader_and_the_reverse() {
        let mut labels: Vec<&str> = KINDS.keys().map(String::as_str).collect();
        let mut read = READERS.map(|(label, _)| label);
        labels.sort_unstable();
        read.sort_unstable();
        assert_eq!(labels, read);
        assert_eq!(
            ["claude", "pi", "opencode"].map(|k| {
                let kind = Kind::parse(k);
                (kind.to_string(), kind.program().to_owned())
            }),
            [
                ("Claude Code".into(), "claude".into()),
                ("pi".into(), "pi".into()),
                ("OpenCode".into(), "opencode".into())
            ]
        );
        let state = Path::new("/s");
        let dir = |k: &str, v: &str| Kind::parse(k).dir(v, state);
        assert_eq!(dir("pi", "PI_CODING_AGENT_DIR"), Some(state.into()));
        assert_eq!(dir("opencode", "XDG_DATA_HOME"), Some(state.join("data")));
        assert_eq!(dir("claude", "XDG_DATA_HOME"), None);
        assert_eq!(dir("codex", "HOME"), None);
        for (label, facts) in KINDS.iter() {
            let keys = |map: &IndexMap<String, String>| map.keys().cloned().collect::<Vec<_>>();
            assert_eq!(keys(&facts.defaults), keys(&facts.variables), "{label}");
        }
    }

    #[test]
    fn own_directory_on_the_host_is_its_variable_else_its_default() {
        let home = Path::new("/home/u");
        let dir = |kind: &str, variable: &str, value: Option<&str>| {
            let value = value.map(str::to_owned);
            let env = move |name: &str| (name == variable).then(|| value.clone()).flatten();
            Kind::parse(kind).host_dir(variable, &env, home)
        };
        let pi = |value| dir("pi", "PI_CODING_AGENT_DIR", value);
        assert_eq!(pi(None), Some("/home/u/.pi/agent".into()));
        assert_eq!(pi(Some("")), Some("/home/u/.pi/agent".into()));
        assert_eq!(pi(Some("relative")), Some("/home/u/.pi/agent".into()));
        assert_eq!(pi(Some("/s/pi")), Some("/s/pi".into()));
        assert_eq!(pi(Some("~/p")), Some("/home/u/p".into()));
        assert_eq!(pi(Some("~")), Some("/home/u".into()));
        assert_eq!(
            dir("claude", "CLAUDE_CONFIG_DIR", None),
            Some("/home/u/.claude".into())
        );
        assert_eq!(
            dir("opencode", "XDG_DATA_HOME", Some("/d")),
            Some("/d".into())
        );
        assert_eq!(
            dir("opencode", "XDG_DATA_HOME", None),
            Some("/home/u/.local/share".into())
        );
        assert_eq!(dir("claude", "XDG_DATA_HOME", None), None);
    }
}
