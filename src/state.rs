//! What the bot keeps across restarts, in `matrix-state.json`. A file of
//! any version loads; keys the bot does not know are kept.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::Result;
use crate::seen::Seen;
use crate::wake::Wake;

/// Away is on while the owner is not at the desk: every agent that stops
/// or waits posts in the chat. The file holds `afk` or `auto`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Away {
    #[serde(rename = "afk")]
    On,
    #[default]
    #[serde(rename = "auto")]
    Off,
}

impl<'de> Deserialize<'de> for Away {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)?.as_str() {
            Some("afk") => Self::On,
            _ => Self::Off,
        })
    }
}

/// Which answers in a chat are spoken: the last message of each turn the
/// owner starts from the chat, of none, or of one a voice message starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaking {
    On,
    #[default]
    Off,
    Voice,
}

impl<'de> Deserialize<'de> for Speaking {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)?.as_str() {
            Some("on") => Self::On,
            Some("voice") => Self::Voice,
            _ => Self::Off,
        })
    }
}

/// What a call hears of the owner: all he says, or only what follows the
/// keyword of its agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Listen {
    #[default]
    Open,
    Keyword,
}

impl<'de> Deserialize<'de> for Listen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)?.as_str() {
            Some("keyword") => Self::Keyword,
            _ => Self::Open,
        })
    }
}

/// Whose turn a prompt that waits for its turn comes after: another's,
/// one that the bot delivered, or one that the record does not name, as
/// when a Claude Code agent worked when the prompt went and its record
/// holds no prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    #[default]
    Other,
    Own,
    Unnamed,
}

/// The call that says the last message of a turn, besides the chat. The
/// file holds `true` and `"aloud"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InCall {
    #[default]
    No,
    /// The owner said the prompt in the call
    Heard,
    /// The prompt was typed, or came from the machine, while the bot was in
    /// a call in the chat of the turn
    Aloud,
}

impl Serialize for InCall {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::No => serializer.serialize_bool(false),
            Self::Heard => serializer.serialize_bool(true),
            Self::Aloud => serializer.serialize_str("aloud"),
        }
    }
}

impl<'de> Deserialize<'de> for InCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)? {
            Value::Bool(true) => Self::Heard,
            Value::String(said) if said == "aloud" => Self::Aloud,
            _ => Self::No,
        })
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub since: Option<String>,
    #[serde(rename = "override")]
    pub away: Away,
    #[serde(skip_serializing_if = "is_default")]
    pub speaking: Speaking,
    /// Each voice message shows its text
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub transcript: bool,
    /// What a call hears of the owner
    #[serde(skip_serializing_if = "is_default")]
    pub listen: Listen,
    pub control: Option<String>,
    pub owner: Option<String>,
    pub attached: Option<String>,
    /// The display name and the sha256 of the picture last set
    pub profile: Option<(Option<String>, String)>,
    pub pending: IndexMap<String, Pending>,
    /// Event id → the pane it speaks for, oldest first
    pub sent: IndexMap<String, String>,
    /// Event id of the owner → the pane of the agent that got it, oldest
    /// first
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub delivered: IndexMap<String, String>,
    /// Event id of the owner → the room it came from, for those in
    /// `delivered`; an agent reacts only to one with a room
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub delivered_rooms: IndexMap<String, String>,
    /// Event id of the owner → the reaction of the agent that got it,
    /// oldest first
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub reactions: IndexMap<String, Reacted>,
    pub asked: IndexMap<String, Asked>,
    /// The messages that showed a choice, open or ended, oldest first
    #[serde(skip_serializing_if = "IndexSet::is_empty")]
    pub choices: IndexSet<String>,
    #[serde(rename = "spawned")]
    pub own_chats: IndexMap<String, Chat>,
    /// The sha256 of a picture → its mxc URI
    pub avatars: IndexMap<String, String>,
    /// The `cwd` of each configured agent whose own chat the owner closed:
    /// the bot opens it again only on `!chat`
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub left: BTreeSet<String>,
    /// `VERSION`; 0 in a file without it
    pub version: u64,
    /// The messages in `sent` of a file of version 0, which has no
    /// `choices`: a reaction on one only answers an open choice
    #[serde(skip_serializing_if = "IndexSet::is_empty")]
    pub earlier: IndexSet<String>,
    /// The calls the bot is in, for a start after a crash to end
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    /// The wakes the agents set, in the order they came
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wakes: Vec<Wake>,
    /// What the bot saw of the owner in the chats of the agents
    #[serde(skip_serializing_if = "is_default")]
    pub seen: Seen,
    /// The agents' messages that wait while the owner types, oldest first
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outbox: Vec<Outgoing>,
    /// The status message of each agent
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<StatusPost>,
    /// The polls of the agents that are open, oldest first
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub polls: Vec<PollPost>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A call the bot is in: its room, the user of the own chat in it and the
/// pane of that chat, none for the main chat, the id of its delayed leave,
/// and the answers it did not say whole.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Call {
    pub room: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsaid: Vec<Answer>,
}

/// A message that waits in the outbox: its room, the user of the own chat
/// that sends it, none for the bot, its transaction id and content as the
/// homeserver gets them, the pane a reply to it reaches, its thread, when
/// it began to wait, and what it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Outgoing {
    pub room: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub txn: String,
    pub content: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<Thread>,
    pub at: f64,
    pub unsent: Unsent,
}

/// What a message is, for what the chat says when it cannot go: a notice
/// of the bot, a message of the agent named, a file named, or a voice
/// message.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unsent {
    #[default]
    Notice,
    Message(String),
    File(String),
    Voice,
}

/// An answer of the agent in `pane`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Answer {
    pub pane: String,
    pub text: String,
}

/// The version of the state this bot writes
const VERSION: u64 = 1;

/// A reaction of an agent: its key, and its event.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reacted {
    pub key: String,
    pub event: String,
}

/// The status message of an agent in `room`: the event that the bot
/// posted and edits, as `user`, else as the bot. `owner` is the agent: the
/// id of its sandbox, else its folder. `pinned` when the bot pinned it;
/// `pin_again` when its pin failed for a while, so the next status tries
/// it again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusPost {
    pub room: String,
    pub owner: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub pinned: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pin_again: bool,
}

/// A poll of an agent in `room`, open: the event that the bot posted, as
/// `user`, else as the bot. `owner` is the agent, as for a status, and
/// `pane` and `name` its pane and name then. `question` and `options` are
/// as the agent wrote them; the id of each option is its number. `at` is
/// when the bot posted it, in seconds since the epoch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollPost {
    pub room: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub owner: String,
    pub pane: String,
    pub name: String,
    pub question: String,
    pub options: Vec<String>,
    pub at: f64,
    /// The option of the owner's vote, while its note waits to reach the
    /// agent
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voted: Option<String>,
    /// The end of the poll, once the bot closed it, until the homeserver
    /// took it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ending: Option<PollEnd>,
}

/// The end of a poll that the bot sends: its text, and when the bot first
/// tried it, in seconds since the epoch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollEnd {
    pub text: String,
    pub since: f64,
}

/// A prompt whose answer the bot waits for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pending {
    pub seen: Vec<Option<String>>,
    #[serde(flatten)]
    pub progress: Progress,
    #[serde(flatten)]
    pub origin: Origin,
    pub polls: u64,
    /// The newest message, held back, and when it came
    pub held: Option<(String, f64)>,
    pub at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// A prompt that waits for its turn: the id of the prompt entry its
    /// turn comes after, empty for none
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// While it waits: whose turn it comes after
    #[serde(skip_serializing_if = "is_default")]
    pub after: After,
    /// From the machine: progress is held, since the turn may end silent
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
    /// The thread of the prompt; none for the main timeline
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<Thread>,
    /// The last message is spoken too
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub spoken: bool,
    /// The call that says the last message while it goes on
    #[serde(skip_serializing_if = "is_default")]
    pub call: InCall,
    /// The turn in the record, and how the owner started it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub medium: Option<String>,
    /// What the owner said in the call that the chat did not show, until
    /// the chat shows the turn
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heard: Option<String>,
    /// True once the call got the last message or the note of its end,
    /// whose post failed
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub called: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Pending {
    /// True when the turn under way is one the bot delivered: that of this
    /// prompt, or the one it waits behind. A prompt that waits behind no
    /// prompt of the record waits behind none, unless the turn under way is
    /// one the record does not name.
    #[must_use]
    pub fn bot_turn(&self) -> bool {
        self.before
            .as_deref()
            .is_none_or(|before| before.is_empty() && self.after != After::Unnamed)
            || self.after == After::Own
    }
}

/// A thread a turn posts in: its first message, and the owner's message of
/// the turn, which each message of the bot replies to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub root: String,
    pub reply: String,
}

/// How far an agent got with a prompt: it worked on it, said something,
/// the id of the first progress message of the turn, once the call said
/// it, whether the call said it as a tool call followed it, and the last
/// progress message of the turn when the chat did not show it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub worked: bool,
    pub said: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said_first: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub announced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<String>,
}

/// Where a prompt came from: a slash command, the start of a new agent, an
/// agent's own chat.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Origin {
    pub slash: bool,
    pub started: bool,
    #[serde(rename = "spawned")]
    pub own: bool,
}

/// An agent's own chat: its user and their direct room.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub user: String,
    pub room: String,
    pub since: Option<String>,
    /// The user's display name last set
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The sha256 of the user's picture last set
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// The `cwd` of the settings of its agent: the chat lasts while they do
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The message that showed the choice an agent waits on, and the
/// fingerprint of that choice. The file holds the pair, or the event
/// alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Asked {
    pub event: Option<String>,
    pub shown: Option<String>,
}

impl Serialize for Asked {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (&self.event, &self.shown).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Asked {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Pair(Option<String>, Option<String>),
            Event(Option<String>),
        }
        Ok(match Saved::deserialize(deserializer)? {
            Saved::Pair(event, shown) => Self { event, shown },
            Saved::Event(event) => Self { event, shown: None },
        })
    }
}

/// The sha256 of bytes, in hex.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// The fingerprint of a choice as the chat shows it, saved in `asked`: the
/// sha256 of its JSON in ASCII, with `", "` and `": "` between items, as
/// Python's `json.dumps` writes it.
#[must_use]
pub fn fingerprint(shown: &Value) -> String {
    sha256_hex(ascii_json(shown).as_bytes())
}

fn ascii_json(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let mut out = String::from('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\x08' => out.push_str("\\b"),
                    '\x0c' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 || (c as u32) > 0x7f => {
                        for unit in c.encode_utf16(&mut [0; 2]) {
                            let _ = write!(out, "\\u{unit:04x}");
                        }
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(ascii_json).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!(
                    "{}: {}",
                    ascii_json(&Value::String(k.clone())),
                    ascii_json(v)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Where the state lives.
pub struct Store {
    path: PathBuf,
}

impl Store {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// The saved state; a broken file is moved aside, and the bot starts
    /// afresh with a new chat. The messages a file of version 0 sent are
    /// kept as `earlier`.
    ///
    /// # Errors
    /// When the file is there but cannot be read.
    pub fn load(&self, log: &dyn Fn(&str)) -> Result<State> {
        let mut state = self.read(log)?;
        if state.version == 0 {
            let sent = state.sent.keys().rev().take(crate::bot::SENT_MAX);
            state.earlier = sent.rev().cloned().collect();
            state.version = VERSION;
        }
        Ok(state)
    }

    fn read(&self, log: &dyn Fn(&str)) -> Result<State> {
        let path = self.path.display().to_string();
        let data = match fs::read(&self.path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
            Err(err) => return Err(err.into()),
        };
        let parsed = serde_json::from_slice::<Value>(&data)
            .map_err(|err| err.to_string())
            .and_then(|v| {
                if v.is_object() {
                    Ok(v)
                } else {
                    Err("not an object".into())
                }
            })
            .and_then(|v| {
                if let Some(listen) = v.get("listen").filter(|l| *l != "open" && *l != "keyword") {
                    log(&format!(
                        "state: listen {listen} is not open or keyword; it is open"
                    ));
                }
                serde_json::from_value::<State>(v).map_err(|err| err.to_string())
            });
        match parsed {
            Ok(state) => Ok(state),
            Err(err) => {
                log(&format!("error: {path}: {err}; moved aside"));
                fs::rename(&self.path, format!("{path}.broken"))?;
                Ok(State::default())
            }
        }
    }

    /// Writes the state, whole or not at all, readable by its user alone.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn save(&self, state: &State) -> Result<()> {
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let written = Self::write(&tmp, &serde_json::to_vec(state)?)
            .and_then(|()| Ok(fs::rename(&tmp, &self.path)?));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written?;
        // The rename is durable once the directory is
        let dir = self.path.parent().filter(|d| !d.as_os_str().is_empty());
        fs::File::open(dir.unwrap_or(Path::new(".")))?.sync_all()?;
        Ok(())
    }

    fn write(path: &Path, data: &[u8]) -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_without_a_prompt_before_it_is_the_bots_only_from_an_idle_agent() {
        let pending = |before: Option<&str>, after: After| Pending {
            before: before.map(str::to_owned),
            after,
            ..Pending::default()
        };
        assert!(pending(None, After::Other).bot_turn());
        assert!(pending(Some(""), After::Other).bot_turn());
        assert!(!pending(Some(""), After::Unnamed).bot_turn());
        assert!(pending(Some(""), After::Own).bot_turn());
        assert!(!pending(Some("p1"), After::Other).bot_turn());
        assert!(pending(None, After::Unnamed).bot_turn());
    }

    #[test]
    fn calls_load_and_save_only_while_there_are_some() {
        let call = serde_json::json!({"room": "!r", "delay": "d1",
            "unsaid": [{"pane": "wA:p1", "text": "All tests pass."}]});
        let state: State =
            serde_json::from_value(serde_json::json!({"calls": [call]})).expect("a state");
        let want = Call {
            room: "!r".into(),
            delay: Some("d1".into()),
            unsaid: vec![Answer {
                pane: "wA:p1".into(),
                text: "All tests pass.".into(),
            }],
            ..Call::default()
        };
        assert_eq!(state.calls, [want]);
        assert!(state.extra.is_empty());
        assert_eq!(
            serde_json::to_value(&state).expect("JSON")["calls"][0],
            call
        );
        let saved = serde_json::to_value(State::default()).expect("JSON");
        assert!(saved.get("calls").is_none());
    }

    #[test]
    fn pending_keeps_unknown_keys_apart() {
        let saved = serde_json::json!({"seen": ["u1"], "worked": true, "said": false, "slash": true,
            "started": false, "polls": 1, "held": null, "at": 2.5, "spawned": true, "later": 7});
        let pending: Pending = serde_json::from_value(saved.clone()).expect("a turn");
        assert!(pending.progress.worked && pending.origin.slash && pending.origin.own);
        assert_eq!(pending.extra.keys().collect::<Vec<_>>(), ["later"]);
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), saved);
    }

    #[test]
    fn pending_without_a_thread_loads_and_saves_without_it() {
        let saved = serde_json::json!({"seen": [], "worked": false, "said": false, "slash": false,
            "started": false, "spawned": false, "polls": 0, "held": null, "at": 1.0});
        let pending: Pending = serde_json::from_value(saved.clone()).expect("a turn");
        assert_eq!(pending.thread, None);
        assert!(!pending.spoken);
        assert!(pending.extra.is_empty());
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), saved);
        let mut threaded = saved;
        threaded["thread"] = serde_json::json!({"root": "$r", "reply": "$t"});
        let pending: Pending = serde_json::from_value(threaded.clone()).expect("a turn");
        let thread = Thread {
            root: "$r".into(),
            reply: "$t".into(),
        };
        assert_eq!(pending.thread, Some(thread));
        assert!(pending.extra.is_empty());
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), threaded);
    }

    #[test]
    fn first_progress_the_call_said_is_kept() {
        let saved = serde_json::json!({"seen": [], "worked": true, "said": true,
            "said_first": "u2", "slash": false, "started": false, "spawned": false, "polls": 0,
            "held": null, "at": 1.0});
        let pending: Pending = serde_json::from_value(saved.clone()).expect("a turn");
        assert_eq!(pending.progress.said_first.as_deref(), Some("u2"));
        assert!(pending.extra.is_empty());
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), saved);
    }

    #[test]
    fn spoken_turn_is_kept() {
        let saved = serde_json::json!({"seen": [], "worked": false, "said": false, "slash": false,
            "started": false, "spawned": false, "spoken": true, "polls": 0, "held": null, "at": 1.0});
        let pending: Pending = serde_json::from_value(saved.clone()).expect("a turn");
        assert!(pending.spoken && pending.extra.is_empty());
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), saved);
    }

    #[test]
    fn call_turn_is_kept() {
        let saved = serde_json::json!({"seen": [], "worked": false, "said": false, "slash": false,
            "started": false, "spawned": false, "call": true, "polls": 0, "held": null, "at": 1.0});
        let pending: Pending = serde_json::from_value(saved.clone()).expect("a turn");
        assert!(pending.call == InCall::Heard && pending.extra.is_empty());
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), saved);
        let mut aloud = saved.clone();
        aloud["call"] = serde_json::json!("aloud");
        let pending: Pending = serde_json::from_value(aloud.clone()).expect("a turn");
        assert_eq!(pending.call, InCall::Aloud);
        assert_eq!(serde_json::to_value(&pending).expect("JSON"), aloud);
        aloud["call"] = serde_json::json!(false);
        let pending: Pending = serde_json::from_value(aloud).expect("a turn");
        assert_eq!(pending.call, InCall::No);
        assert_eq!(
            serde_json::to_value(&pending).expect("JSON").get("call"),
            None
        );
    }

    #[test]
    fn speaking_is_left_out_while_off() {
        let state: State =
            serde_json::from_value(serde_json::json!({"since": "s"})).expect("a state");
        assert_eq!(state.speaking, Speaking::Off);
        assert_eq!(
            serde_json::to_value(&state).expect("JSON").get("speaking"),
            None
        );
        for (saved, speaking) in [("on", Speaking::On), ("voice", Speaking::Voice)] {
            let state: State =
                serde_json::from_value(serde_json::json!({"speaking": saved})).expect("a state");
            assert_eq!(state.speaking, speaking);
            assert_eq!(
                serde_json::to_value(&state).expect("JSON")["speaking"],
                saved
            );
        }
        let state: State =
            serde_json::from_value(serde_json::json!({"speaking": "loud"})).expect("a state");
        assert_eq!(state.speaking, Speaking::Off);
    }

    #[test]
    fn transcript_is_left_out_while_off() {
        let state: State =
            serde_json::from_value(serde_json::json!({"since": "s"})).expect("a state");
        assert!(!state.transcript);
        assert_eq!(
            serde_json::to_value(&state)
                .expect("JSON")
                .get("transcript"),
            None
        );
        let state: State =
            serde_json::from_value(serde_json::json!({"transcript": true})).expect("a state");
        assert!(state.transcript);
        assert_eq!(
            serde_json::to_value(&state).expect("JSON")["transcript"],
            true
        );
    }

    #[test]
    fn keyword_mode_is_kept_and_open_is_left_out() {
        let state: State =
            serde_json::from_value(serde_json::json!({"since": "s"})).expect("a state");
        assert_eq!(state.listen, Listen::Open);
        let json = serde_json::to_value(&state).expect("JSON");
        assert_eq!(json.get("listen"), None);
        for (file, listen) in [("keyword", Listen::Keyword), ("other", Listen::Open)] {
            let state: State =
                serde_json::from_value(serde_json::json!({"listen": file})).expect("a state");
            assert_eq!(state.listen, listen, "{file}");
        }
        let keyword = State {
            listen: Listen::Keyword,
            ..State::default()
        };
        assert_eq!(
            serde_json::to_value(&keyword).expect("JSON")["listen"],
            "keyword"
        );
    }

    #[test]
    fn delivered_is_left_out_while_empty() {
        let state: State =
            serde_json::from_value(serde_json::json!({"since": "s"})).expect("a state");
        assert!(state.delivered.is_empty());
        let saved = serde_json::to_value(&state).expect("JSON");
        assert!(saved.get("delivered").is_none(), "{saved}");
    }

    #[test]
    fn state_of_the_version_before_reactions_loads() {
        let saved = serde_json::json!({"since": "s", "delivered": {"$a": "wA:p1"},
            "asked": {"wA:p1": ["$c", "f"]}, "spawned": {}, "avatars": {}});
        let state: State = serde_json::from_value(saved.clone()).expect("a state");
        assert_eq!(state.delivered["$a"], "wA:p1");
        assert!(state.delivered_rooms.is_empty() && state.reactions.is_empty());
        assert!(state.choices.is_empty() && state.extra.is_empty());
        let again = serde_json::to_value(&state).expect("JSON");
        for key in ["delivered_rooms", "reactions", "choices"] {
            assert!(again.get(key).is_none(), "{again}");
        }
        assert_eq!(again["delivered"], saved["delivered"]);
    }

    #[test]
    fn reactions_and_choices_are_kept() {
        let saved = serde_json::json!({"delivered": {"$a": "wA:p1"},
            "delivered_rooms": {"$a": "!r:x"},
            "reactions": {"$a": {"key": "\u{1F440}", "event": "$r"}},
            "choices": ["$c"]});
        let state: State = serde_json::from_value(saved.clone()).expect("a state");
        assert_eq!(
            state.reactions["$a"],
            Reacted {
                key: "\u{1F440}".into(),
                event: "$r".into()
            }
        );
        assert!(state.choices.contains("$c"));
        let again = serde_json::to_value(&state).expect("JSON");
        for key in ["delivered", "delivered_rooms", "reactions", "choices"] {
            assert_eq!(again[key], saved[key], "{key}");
        }
    }

    #[test]
    fn wakes_are_kept_and_left_out_while_empty() {
        let state: State =
            serde_json::from_value(serde_json::json!({"since": "s"})).expect("a state");
        assert!(state.wakes.is_empty());
        let saved = serde_json::to_value(&state).expect("JSON");
        assert!(saved.get("wakes").is_none(), "{saved}");
        let wake = serde_json::json!({"id": "a", "cwd": "/w/a", "schedule": "every",
            "calendar": "hourly", "text": "Check.", "set": 1.0, "next": 3600.0});
        let state: State =
            serde_json::from_value(serde_json::json!({"wakes": [wake]})).expect("a state");
        assert_eq!(state.wakes[0].schedule, crate::wake::Schedule::Every);
        assert_eq!(
            serde_json::to_value(&state).expect("JSON")["wakes"][0],
            wake
        );
    }

    #[test]
    fn file_without_a_version_keeps_what_it_sent_as_earlier() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join("state.json");
        let saved = serde_json::json!({"since": "s", "override": "auto",
            "sent": {"$a": "wA:p1", "$b": "wA:p2"}, "asked": {}, "spawned": {}, "avatars": {}});
        fs::write(&path, saved.to_string()).expect("write");
        let store = Store::new(path.clone());
        let mut state = store.load(&|line| panic!("{line}")).expect("a state");
        assert_eq!(state.version, 1);
        assert_eq!(state.earlier.iter().collect::<Vec<_>>(), ["$a", "$b"]);
        state.sent.insert("$c".into(), "wA:p1".into());
        store.save(&state).expect("save");
        let again: Value = serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
        assert_eq!(again["version"], 1);
        assert_eq!(again["earlier"], serde_json::json!(["$a", "$b"]));
        assert_eq!(again["since"], saved["since"]);
        assert_eq!(again["override"], saved["override"]);
        let state = store.load(&|line| panic!("{line}")).expect("a state");
        assert_eq!(state.earlier.iter().collect::<Vec<_>>(), ["$a", "$b"]);
    }

    #[test]
    fn unknown_listen_mode_is_open_and_logged() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join("state.json");
        fs::write(&path, r#"{"listen": "deaf"}"#).expect("write");
        let logged = std::cell::RefCell::new(Vec::new());
        let state = Store::new(path)
            .load(&|line| logged.borrow_mut().push(line.to_owned()))
            .expect("a state");
        assert_eq!(state.listen, Listen::Open);
        assert_eq!(
            logged.into_inner(),
            ["state: listen \"deaf\" is not open or keyword; it is open"]
        );
    }

    #[test]
    fn new_file_has_a_version_and_no_earlier() {
        let dir = crate::testutil::TempDir::new();
        let store = Store::new(dir.path().join("state.json"));
        let state = store.load(&|line| panic!("{line}")).expect("a state");
        assert_eq!(state.version, 1);
        let saved = serde_json::to_value(&state).expect("JSON");
        assert_eq!(saved["version"], 1);
        assert!(saved.get("earlier").is_none(), "{saved}");
    }

    #[test]
    fn keys_of_a_later_version_are_kept() {
        let saved = serde_json::json!({"version": 1, "earlier": ["$a"], "later": 7,
            "sent": {}, "asked": {}, "spawned": {}, "avatars": {}});
        let state: State = serde_json::from_value(saved.clone()).expect("a state");
        assert!(state.earlier.contains("$a"));
        assert_eq!(state.extra.keys().collect::<Vec<_>>(), ["later"]);
        let again = serde_json::to_value(&state).expect("JSON");
        for key in ["version", "earlier", "later"] {
            assert_eq!(again[key], saved[key], "{key}");
        }
    }

    #[test]
    fn fingerprint_is_stable() {
        let shown = serde_json::json!([
            "Do you want to proceed?",
            ["Yes", "No \u{276F} \u{e9} \u{1F600}"],
            "\u{25CF} Bash\n\t\"x\""
        ]);
        assert_eq!(
            fingerprint(&shown),
            "de31238ba06c5db4f2ef7c6ad481ef3ee8f376c99dd20e7ad66c87325d4eed57"
        );
        let question: serde_json::Value = serde_json::from_str(
            r#"[{"question":"Pick?","multiSelect":false,"n":1,"options":[{"label":"A","description":null}]}]"#,
        )
        .expect("JSON");
        assert_eq!(
            fingerprint(&question),
            "4d166a091142347181965ba167e97e5d86ed17eb8c6307b90fd82914795a44c7"
        );
        assert_eq!(
            fingerprint(&Value::Null),
            "74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b"
        );
    }
}
