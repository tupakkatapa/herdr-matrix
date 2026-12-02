//! Kinds of agents, as `kinds.json` names them, and a reader for each kind
//! whose own record of a turn the bot knows: Claude Code's transcripts,
//! pi's sessions and OpenCode's database.

pub mod claude;
pub mod opencode;
pub mod pi;

use std::fmt;
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use serde::Deserialize;

use crate::files::open_inside;
use crate::herdr::{Agent, Turn};

/// Bytes of a session file read from its end
pub const TAIL: u64 = 512 * 1024;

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
}

/// The agent program in a pane, as herdr names it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Kind {
    #[default]
    Claude,
    Pi,
    OpenCode,
    Other(String),
}

/// The kinds with a reader
const READ: [Kind; 3] = [Kind::Claude, Kind::Pi, Kind::OpenCode];

impl Kind {
    #[must_use]
    pub fn parse(label: &str) -> Self {
        READ.into_iter()
            .find(|kind| kind.label() == label)
            .unwrap_or_else(|| Self::Other(label.to_owned()))
    }

    /// herdr's name of it.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Claude => "claude",
            Self::Pi => "pi",
            Self::OpenCode => "opencode",
            Self::Other(label) => label,
        }
    }

    fn facts(&self) -> Option<&'static Facts> {
        KINDS.get(self.label())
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

    fn reader(&self) -> Option<&'static dyn Reader> {
        match self {
            Self::Claude => Some(&claude::Claude),
            Self::Pi => Some(&pi::Pi),
            Self::OpenCode => Some(&opencode::OpenCode),
            Self::Other(_) => None,
        }
    }
}

/// A kind of the settings: one with a reader.
impl TryFrom<String> for Kind {
    type Error = String;

    fn try_from(label: String) -> Result<Self, String> {
        match Self::parse(&label) {
            Self::Other(_) => Err(format!("unknown agent kind \"{label}\"")),
            kind => Ok(kind),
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

/// How the bot reads the record of a turn that agents of one kind keep.
/// Each message of a turn has an id that stays the same while the record
/// grows, as the bot posts a message once by its id. A kind without an id
/// of its own for a message takes one from where the message starts in
/// the record, never from where it ends.
trait Reader {
    /// What `agent`, as herdr lists it, did since the last prompt; None
    /// when its record is not found. `home` stands for `$HOME`, and for
    /// the variables of the kind's own directories.
    fn turn(&self, agent: &Agent, home: Option<&Path>) -> Option<Turn>;

    /// What a confined agent did since the last prompt, from its newest
    /// session in `state`, its state directory. The agent writes there:
    /// what it holds is read as untrusted.
    fn confined_turn(&self, state: &Path) -> Option<Turn>;

    /// True when the record of `agent` is found by its folder, with no id
    /// from herdr: two such agents in one folder cannot be told apart.
    fn by_folder(&self, agent: &Agent) -> bool;
}

/// What the agent did since the last prompt, from its own record; None for
/// a kind without a reader. `home` stands for `$HOME`, and for the
/// variables of the kind's own directories.
#[must_use]
pub fn turn(agent: &Agent, home: Option<&Path>) -> Option<Turn> {
    agent.kind.reader()?.turn(agent, home)
}

/// What a confined agent of `kind` did since the last prompt, from its
/// state directory `state`.
#[must_use]
pub fn confined_turn(kind: &Kind, state: &Path) -> Option<Turn> {
    kind.reader()?.confined_turn(state)
}

/// True when the record of `agent` is found by its folder alone: another
/// agent of its kind there would read the same record.
#[must_use]
pub fn by_folder(agent: &Agent) -> bool {
    agent.kind.reader().is_some_and(|r| r.by_folder(agent))
}

/// The end of the newest session file two levels below `sessions` in
/// `state`. No symlink is followed and only regular files are read.
fn newest_session(state: &Path, sessions: &str) -> Option<String> {
    let sessions = state.join(sessions);
    if !fs::symlink_metadata(&sessions).ok()?.is_dir() {
        return None;
    }
    let newest = newest(
        entries(&sessions)
            .filter(|dir| dir.file_type().is_ok_and(|t| t.is_dir()))
            .flat_map(|dir| entries(&dir.path()).collect::<Vec<_>>()),
    )?;
    tail(open_inside(state, &newest).ok()?, TAIL)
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
        assert_eq!(confined_turn(&Kind::Claude, &state), None);
    }

    #[test]
    fn kind_of_the_settings_has_a_reader() {
        let kind = |label: &str| serde_json::from_value::<Kind>(serde_json::json!(label));
        assert_eq!(kind("pi").expect("pi"), Kind::Pi);
        assert_eq!(kind("claude").expect("claude"), Kind::Claude);
        assert!(kind("codex").is_err());
        assert_eq!(Kind::parse("codex"), Kind::Other("codex".into()));
        assert_eq!(
            [Kind::Claude, Kind::Pi, Kind::parse("codex")].map(|k| k.to_string()),
            ["Claude Code", "pi", "codex"]
        );
    }

    #[test]
    fn each_kind_of_the_table_has_a_reader_and_the_reverse() {
        let labels: Vec<String> = KINDS.keys().cloned().collect();
        assert_eq!(labels, READ.map(|k| k.label().to_owned()));
        for kind in READ {
            assert!(kind.reader().is_some(), "{kind:?}");
            assert_eq!(Kind::parse(kind.label()), kind);
        }
        assert_eq!(
            READ.map(|k| (k.to_string(), k.program().to_owned())),
            [
                ("Claude Code".into(), "claude".into()),
                ("pi".into(), "pi".into()),
                ("OpenCode".into(), "opencode".into())
            ]
        );
        let state = Path::new("/s");
        assert_eq!(
            Kind::Pi.dir("PI_CODING_AGENT_DIR", state),
            Some(state.into())
        );
        assert_eq!(
            Kind::OpenCode.dir("XDG_DATA_HOME", state),
            Some(state.join("data"))
        );
        assert_eq!(Kind::Claude.dir("XDG_DATA_HOME", state), None);
        assert_eq!(Kind::parse("codex").dir("HOME", state), None);
    }
}
