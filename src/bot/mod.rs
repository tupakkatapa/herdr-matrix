//! The bot: one chat with the owner, attached to one agent at a time, and
//! an own chat for each agent the owner gives one.

mod call;
mod choice;
mod commands;
mod hooks;
mod inbound;
mod onboard;
mod outbox;
mod own_chats;
mod poll;
mod polls;
mod record;
mod route;
mod seen;
mod status;
mod wakes;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::{IndexMap, IndexSet};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::herdr::{self, Agent, Herdr, RunHerdr, Status};
use crate::kind::Turn;
use crate::kind::{self, Kind, Unread};
use crate::matrix::{Api as _, As, Matrix, SYNC_WAIT, Syncs};
use crate::render::{EVENT_MAX, chunks, cut, escape, md, plain, screen_size, size};
use crate::state::{self, Away, Chat, Outgoing, State, Store, Thread, Unsent};
use crate::voice::{Audio, Heard, Runs};
use crate::worker::Jobs;
use crate::{Error, Result, files};

pub use call::{DEVICE, LEAVE_DELAY, RESTART_EVERY, state_key};
pub use polls::checked_poll;
pub use record::{Backfilled, Record};

/// Marks a prompt from the chat, so the agent answers for a phone
pub const MARK: &str = "[Matrix]";
/// Follows [`MARK`] when the words are a transcript of a voice message
pub const VOICE: &str = "[voice]";
/// Follows [`MARK`], or [`VOICE`], when the last message of the answer is
/// spoken
pub const SPOKEN: &str = "[spoken]";
/// Follows [`MARK`], in place of [`VOICE`] and [`SPOKEN`], when a call says
/// the answer
pub const CALL: &str = "[call]";
/// The first line of a prompt from the machine whose answer the chat shows,
/// outside a call
pub const CHAT: &str = "[chat]";
/// The whole last message of a turn that posts nothing
pub const SILENT: &str = "NOOP";
/// Lines of a screen at most
pub const SCREEN_MAX: u64 = 200;
/// Lines of a screen shown unless asked for more
pub const SCREEN_LINES: u64 = 20;
/// Lines of a screen read for a choice on it
const CHOICE_LINES: u64 = 40;
/// Messages whose replies find their agent
pub const SENT_MAX: usize = 200;
/// The start of the line under an agent's name that says how to answer it
const REPLY_HINT: &str = "Reply to this message to answer it, or !attach";
/// Transaction ids kept for messages not yet out whole
const TXNS_KEPT: usize = 100;
pub const POLL_EVERY: Duration = Duration::from_secs(3);
/// The shortest time between two ticks
pub const MIN_TICK: Duration = Duration::from_millis(500);
/// The longest time between two steps in a call
pub const CALL_STEP: Duration = Duration::from_millis(100);
/// The shortest wait for a step, so that what is due at once does not spin
/// the loop
const STEP_MIN: Duration = Duration::from_millis(10);
/// The shortest time between two herdr polls in the steps of a call: a
/// step that comes a little sooner than `CALL_STEP` still polls
pub(super) const TURN_POLL: Duration = Duration::from_millis(90);
/// A stage of a tick that takes longer has the journal log the stages
const SLOW_STAGE: Duration = Duration::from_millis(500);
/// The journal logs a slow tick once in this time at most
const SLOW_EVERY: Duration = Duration::from_mins(1);
/// Messages older than this when they arrive are skipped
pub const STALE: Duration = Duration::from_mins(10);
/// How long a prompt waits for its answer while the agent does nothing
pub const PENDING_TTL: Duration = Duration::from_mins(10);
/// How long files from the chat wait for more for the same agent
pub const FILES_WAIT: Duration = Duration::from_secs(5);
/// The wait after a step first fails; it doubles with each next failure
const RETRY_FIRST: Duration = Duration::from_secs(3);
const RETRY_MAX: Duration = Duration::from_hours(1);
/// The longest wait between two polls while herdr fails
const POLL_MAX: Duration = Duration::from_mins(1);
const PURGE_EVERY: Duration = Duration::from_hours(1);
/// How long the bot keeps what waits on the owner's next step or on an
/// agent that starts: an `!exit` to confirm, a message with no agent, a
/// pane started with `!new`
const FOLLOW_UP: Duration = Duration::from_mins(2);
/// Tries of a file of an agent that the homeserver fails to take
const UPLOAD_TRIES: u32 = 3;
/// The wait before a file the homeserver failed to take is tried again
const UPLOAD_RETRY: Duration = Duration::from_mins(1);
/// How long the agents' messages in a chat wait at most while the owner
/// types there, from the first
pub const TYPING_HOLD: Duration = Duration::from_secs(20);

/// What a recording says, and the runs that heard it; an utterance of a
/// call is heard whole
pub type Transcribe = Box<dyn Fn(&Path, bool) -> Result<(Heard, Runs)>>;
/// A text spoken, as `Audio` asks, and its length in ms
pub type Speak = Box<dyn Fn(&str, Audio) -> Result<(Vec<u8>, u64)>>;
/// A sentence of a call to speak, and the new wav file to stream it into
/// as the voice makes it; without one, the voice gives the whole wav
pub type Sentence = (String, Option<PathBuf>);
/// A sentence of a call spoken as a wav, empty for one streamed into its
/// file, its length in ms, and the seconds the voice took
pub type Spoken = (Result<(Vec<u8>, u64)>, f64);
/// What whisper heard in an utterance of a call, its runs, and the seconds
/// it took
pub type Transcript = (Result<(Heard, Runs)>, f64);
/// A file an agent plays in a call as music: its wav and length in ms
pub type MusicMade = Result<(PathBuf, u64)>;
/// What an agent did since the last prompt, read from its own record
pub type Answer = Box<dyn FnMut(&kind::Ask) -> kind::Read>;
/// The next two times of a calendar expression after a time
pub type Calendar = Box<dyn Fn(&str, f64) -> Result<Vec<f64>>>;
/// Times as the clock of this machine shows them
pub type LocalTimes = Box<dyn Fn(&[f64]) -> Vec<String>>;

/// How the own chat of the agent working in `cwd` looks; each unset part
/// is as for any agent.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    pub cwd: String,
    /// What `!new` starts there, and what runs in its sandbox
    pub kind: Kind,
    pub name: Option<String>,
    /// The bot's name before the agent's, in place of `own_chat_prefix`
    pub prefix: Option<bool>,
    pub avatar: Option<PathBuf>,
    pub sandbox: Option<Sandbox>,
    /// An own chat as soon as the bot sees the agent
    pub chat: bool,
    /// Started once when the bot comes up and it does not run
    pub autostart: bool,
    /// What the owner says first in a call in keyword mode
    pub keyword: Option<Keyword>,
    /// The settings of Claude Code with the hooks that report its turns,
    /// which `!new` and the autostart pass it
    pub hooks: Option<PathBuf>,
    /// `herdr-matrix wake` of an agent without a sandbox: off with `false`.
    /// A confined agent has it with `sandbox.wakes` alone.
    pub wakes: Option<bool>,
    /// `herdr-matrix status` of an agent without a sandbox: off with
    /// `false`. A confined agent has it with `sandbox.status` alone.
    pub status: Option<bool>,
    /// `herdr-matrix poll` of an agent without a sandbox: off with
    /// `false`. A confined agent has it with `sandbox.poll` alone.
    pub poll: Option<bool>,
}

/// The keyword of an agent: as the owner says it, and the file of its
/// tokens, as the keyword model spells them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Keyword {
    pub text: String,
    pub tokens: PathBuf,
}

/// The places of a confined agent, which `herdr-matrix-agent-<id>` binds
/// into its sandbox. Everything the agent writes there is untrusted.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Sandbox {
    pub id: String,
    /// Its state directory, with its sessions
    pub state: PathBuf,
    /// Its queue of `herdr-matrix send`
    pub uploads: PathBuf,
    /// Files from the chat for it, read-only inside
    pub files: PathBuf,
    /// Its queue of `herdr-matrix react`, when it may react
    #[serde(default)]
    pub reactions: Option<PathBuf>,
    /// Its queue of `herdr-matrix hook`, with hooks
    #[serde(default)]
    pub events: Option<PathBuf>,
    /// Its queue of `herdr-matrix wake`, when it may set wakes
    #[serde(default)]
    pub wakes: Option<PathBuf>,
    /// Its queue of `herdr-matrix status`, when it may set a status
    #[serde(default)]
    pub status: Option<PathBuf>,
    /// Its queue of `herdr-matrix poll`, when it may post polls
    #[serde(default)]
    pub poll: Option<PathBuf>,
}

/// What the bot works with; the tests swap each part.
pub struct Deps {
    /// The only user the bot listens to
    pub owner: String,
    pub herdr: Box<dyn Herdr>,
    /// Seconds since the epoch
    pub now: Box<dyn Fn() -> f64>,
    /// Waits as long as it is told
    pub sleep: Box<dyn Fn(Duration)>,
    pub answer: Answer,
    pub transcribe: Option<Transcribe>,
    /// Hears the utterances of a call on a thread of its own, the wav at
    /// each path; none hears them in the step, with `transcribe`
    pub hear: Option<Box<dyn Jobs<PathBuf, Transcript>>>,
    /// True while the transcriber can hear: its model is there
    pub hear_ready: Box<dyn Fn() -> bool>,
    /// Speaks the last message of a turn that a voice message started
    pub speak: Option<Speak>,
    /// Makes the sentences of a call on a thread of its own; none makes
    /// them in the step, with `speak`
    pub voice: Option<Box<dyn Jobs<Sentence, Spoken>>>,
    /// True while the voice can speak
    pub speak_ready: Box<dyn Fn() -> bool>,
    /// A line of the journal
    pub log: Box<dyn Fn(&str)>,
    /// Where files from the chat go
    pub files: PathBuf,
    /// Where `!new` looks for folders
    pub workspace: PathBuf,
    pub name: Option<String>,
    /// The bot's picture
    pub avatar: Option<PathBuf>,
    /// The picture of the user of an agent's own chat
    pub own_chat_avatar: Option<PathBuf>,
    /// `name` before an agent's in the name of the user of its own chat
    pub own_chat_prefix: bool,
    /// Where `herdr-matrix prompt` queues prompts from the machine
    pub inbox: Option<PathBuf>,
    /// Where `herdr-matrix send` queues files of the agents
    pub uploads: Option<PathBuf>,
    /// Where `herdr-matrix react` queues reactions of the agents
    pub reactions: Option<PathBuf>,
    /// Where `herdr-matrix hook` queues the events of the hooks of the
    /// agents
    pub events: Option<PathBuf>,
    /// Where `herdr-matrix wake` queues the wakes of the agents
    pub wakes: Option<PathBuf>,
    /// Where `herdr-matrix status` queues the statuses of the agents
    pub status: Option<PathBuf>,
    /// Where `herdr-matrix poll` queues the polls of the agents
    pub poll: Option<PathBuf>,
    /// The next two times of a calendar expression after a time, in seconds
    /// since the epoch
    pub calendar: Calendar,
    /// Times as the clock of this machine shows them
    pub local_times: LocalTimes,
    pub agents: Vec<AgentSettings>,
    /// Calls the owner starts, which the bot joins; none leaves them alone
    pub calls: Option<crate::helper::Calls>,
    /// Makes the music of a call of a copy of a file, on a thread of its
    /// own; none plays no file
    pub music: Option<Box<dyn Jobs<PathBuf, MusicMade>>>,
    /// The local record of the turns; none keeps no record
    pub record: Option<Record>,
    /// How long the agents' messages in a chat wait at most while the
    /// owner types there; zero holds none
    pub typing_hold: Duration,
}

impl Default for Deps {
    fn default() -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        Self {
            owner: String::new(),
            herdr: Box::new(RunHerdr::default()),
            now: Box::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64())
            }),
            sleep: Box::new(std::thread::sleep),
            answer: {
                let mut records = kind::Records::from_env();
                Box::new(move |ask| records.read(ask))
            },
            transcribe: None,
            hear: None,
            hear_ready: Box::new(|| true),
            speak: None,
            voice: None,
            speak_ready: Box::new(|| true),
            log: Box::new(|line| eprintln!("{line}")),
            files: std::env::temp_dir().join("herdr-matrix"),
            workspace: Path::new(&home).join("Workspace"),
            name: None,
            avatar: None,
            own_chat_avatar: None,
            own_chat_prefix: true,
            inbox: None,
            uploads: None,
            reactions: None,
            events: None,
            wakes: None,
            status: None,
            poll: None,
            calendar: Box::new(crate::wake::times),
            local_times: Box::new(crate::wake::local),
            agents: Vec::new(),
            calls: None,
            music: None,
            record: None,
            typing_hold: TYPING_HOLD,
        }
    }
}

/// How long the service loop waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    /// From the start of the last tick to the next
    pub tick: Duration,
    /// From now to the next step at most; a wake brings it sooner. None
    /// for a step only at a wake
    pub step: Option<Duration>,
}

/// Where a message goes: a screen after it and a line under that, the
/// pane a reply to it reaches, quiet as a notice, an agent's own chat, a
/// thread, the event it replies to, and whether it waits while the owner
/// types.
#[derive(Clone, Copy, Default)]
pub struct To<'a> {
    pub pre: Option<&'a str>,
    pub after: Option<&'a str>,
    pub pane: Option<&'a str>,
    pub quiet: bool,
    pub chat: Option<&'a Chat>,
    pub thread: Option<&'a Thread>,
    pub reply: Option<&'a str>,
    pub hold: Option<&'a Unsent>,
}

impl<'a> To<'a> {
    /// The main chat, or an agent's own chat.
    #[must_use]
    pub fn chat(chat: Option<&'a Chat>) -> Self {
        Self {
            chat,
            ..Self::default()
        }
    }

    /// A reply to it reaches the agent in `pane`.
    #[must_use]
    pub fn pane(self, pane: &'a str) -> Self {
        Self {
            pane: Some(pane),
            ..self
        }
    }

    /// A screen after the text.
    #[must_use]
    pub fn screen(self, pre: &'a str) -> Self {
        Self {
            pre: Some(pre),
            ..self
        }
    }

    /// A notice, which clients do not push.
    #[must_use]
    pub fn quiet(self) -> Self {
        Self {
            quiet: true,
            ..self
        }
    }

    /// A line under the last message.
    #[must_use]
    pub fn after(self, line: Option<&'a str>) -> Self {
        Self {
            after: line,
            ..self
        }
    }

    /// In a thread, whatever else is under way.
    #[must_use]
    pub fn thread(self, thread: Option<&'a Thread>) -> Self {
        Self { thread, ..self }
    }

    /// A reply to the event `reply`, if any.
    #[must_use]
    pub fn reply(self, reply: Option<&'a str>) -> Self {
        Self { reply, ..self }
    }

    /// What an agent posts unasked: it waits while the owner types in its
    /// chat; `unsent` says what the chat says when it cannot go.
    #[must_use]
    pub fn hold(self, unsent: &'a Unsent) -> Self {
        Self {
            hold: Some(unsent),
            ..self
        }
    }
}

/// Whether the homeserver answered after the bot's sync failed, since the
/// last sync that came.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answered {
    /// It did not answer, or no sync failed: the next failure may be an old
    /// one
    No,
    /// It answered, and the answer dropped the last failure as old: the
    /// next failure takes the answer, without asking again
    Dropped,
    /// It answered, and a tick failed since
    Yes,
}

/// Where a message goes whose `To` names no thread.
#[derive(Clone)]
enum Here {
    /// The thread of the turn of the agent in its pane
    Turn,
    /// The main timeline, where the event of the owner the bot handles is
    Main,
    /// The thread of the event of the owner the bot handles
    Thread(Thread),
}

impl Here {
    fn of(thread: Option<Thread>) -> Self {
        thread.map_or(Self::Main, Self::Thread)
    }

    /// The thread of the event of the owner the bot handles.
    fn thread(&self) -> Option<Thread> {
        match self {
            Self::Thread(thread) => Some(thread.clone()),
            Self::Turn | Self::Main => None,
        }
    }
}

/// What the herdr polls of the call steps leave for the tick.
#[derive(Default)]
struct StepPolls {
    /// One ended a turn since the last tick: the next tick polls, for what
    /// ends with the turn, such as the typing notice
    ended: bool,
    /// One failed: no step polls until a tick's poll works
    failed: bool,
}

/// What the record of each pane read in this tick.
#[derive(Default)]
struct Turns {
    read: HashMap<String, kind::Read>,
    /// True during a tick
    ticking: bool,
    /// The stages of the tick: each name and its time, in seconds; and
    /// when the last one ended
    stages: Vec<(&'static str, f64)>,
    lap: f64,
    /// When the journal last logged a slow tick, and the slow ticks since
    /// that it left out
    slow_at: Option<f64>,
    slow_skipped: u32,
}

/// A step that failed: how often in a row, when last, and what it said.
#[derive(Default)]
struct Retry {
    failures: u32,
    at: f64,
    said: String,
}

/// A pane the bot started that is not ready yet.
struct Starting {
    folder: String,
    /// When it started, or last waited on a choice
    at: f64,
    /// True once herdr listed it
    seen: bool,
    /// Polls and since when herdr no longer lists it
    missing: Option<(u32, f64)>,
}

/// A pane the bot started in this run for a configured agent: the `cwd`
/// and the sandbox id of its settings.
struct Started {
    cwd: String,
    sandbox: Option<String>,
    /// Polls and since when herdr no longer lists it
    missing: Option<(u32, f64)>,
}

/// How an agent's message is posted: its text, else its screen; quiet as a
/// notice; with how to answer it when another agent is attached; with a
/// line under it; with a mention of a user on its last message, as a choice
/// mentions the owner; whether it waits while the owner types.
#[derive(Clone, Copy)]
struct Post<'a> {
    text: Option<&'a str>,
    agents: &'a [Agent],
    screen: bool,
    quiet: bool,
    hint: bool,
    foot: Option<&'a str>,
    mention: Option<&'a str>,
    chat: Option<&'a Chat>,
    hold: Hold,
}

/// Whether a message goes at once, or waits while the owner types in its
/// chat, as `To::hold` says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    Never,
    Typing,
}

impl<'a> Post<'a> {
    fn new(agents: &'a [Agent], chat: Option<&'a Chat>) -> Self {
        Self {
            text: None,
            agents,
            screen: true,
            quiet: false,
            hint: true,
            foot: None,
            mention: None,
            chat,
            hold: Hold::Never,
        }
    }

    fn text(self, text: Option<&'a str>) -> Self {
        Self { text, ..self }
    }

    fn no_screen(self) -> Self {
        Self {
            screen: false,
            ..self
        }
    }

    fn quiet(self) -> Self {
        Self {
            quiet: true,
            ..self
        }
    }

    fn no_hint(self) -> Self {
        Self {
            hint: false,
            ..self
        }
    }

    fn foot(self, line: &'a str) -> Self {
        Self {
            foot: Some(line),
            ..self
        }
    }

    fn mention(self, user: &'a str) -> Self {
        Self {
            mention: Some(user),
            ..self
        }
    }

    fn hold(self) -> Self {
        Self {
            hold: Hold::Typing,
            ..self
        }
    }
}

pub struct Bot {
    matrix: Box<dyn Matrix>,
    /// The syncs, on threads of their own
    syncs: Box<dyn Syncs>,
    deps: Deps,
    store: Store,
    state: State,
    statuses: Option<IndexMap<String, Status>>,
    reported: IndexMap<String, Option<String>>,
    /// Whether the voice was ready for a line of the bot in a call, and
    /// when the bot asked
    voice_ready: Option<(bool, f64)>,
    last_poll: Option<f64>,
    /// The workspace labels of the last listing of the agents
    labels: Option<serde_json::Map<String, Value>>,
    step_polls: StepPolls,
    was_away: bool,
    /// Panes with an own chat missing from the agent list: polls and since
    missing: IndexMap<String, (u32, f64)>,
    /// Agents a failure kept out of the sweep when away began
    unswept: BTreeSet<String>,
    /// The chats that show an agent typing: when the notice was sent
    typing: BTreeMap<Option<String>, f64>,
    user_id: Option<String>,
    /// True once the name and picture are set
    profiled: bool,
    /// Whether the homeserver answered after the bot's sync failed: once
    /// it did, the next failure is not an old one
    homeserver_answered: Answered,
    /// Transaction ids of messages not yet out whole, by what they send
    txns: IndexMap<String, String>,
    /// The sha256 of each own chat picture read in this run, by its path
    digests: HashMap<PathBuf, String>,
    /// Files from the chat that wait for more
    held_files: Vec<inbound::Held>,
    /// Notes for agents that wait on a choice, oldest first
    held_notes: Vec<inbound::HeldNote>,
    /// The prompts from the machine that went back to the queue in the
    /// last take, as their agent was busy
    waiting_prompts: Vec<crate::inbox::Prompt>,
    /// When the prompts from the machine were last taken
    prompts_taken: Option<f64>,
    /// The prompts from the machine that could not go back to the queue
    unqueued: Vec<crate::inbox::Prompt>,
    /// The agents herdr listed last
    listed: Vec<Agent>,
    /// The last listing of each pane with a turn under way
    polled: IndexMap<String, Agent>,
    /// Panes with a held message missing from the agent list: polls and since
    held_missing: IndexMap<String, (u32, f64)>,
    /// The last turn read of each pane whose record was read
    last_read: HashMap<String, Turn>,
    turns: Turns,
    /// Steps that failed, by what the journal calls them
    retries: IndexMap<String, Retry>,
    /// The name of the bot in the main chat as last set
    nicked: Option<String>,
    /// When the old files were last removed
    purged: Option<f64>,
    /// Queued files the homeserver failed to take, by their copy: the last
    /// error, and how often it failed
    failed_uploads: IndexMap<PathBuf, (String, u32, f64)>,
    /// The largest upload the homeserver takes, once it said; `u64::MAX`
    /// when it names none
    upload_limit: Option<u64>,
    /// The pane `!exit` last asked to confirm, and when
    exit_asked: Option<(String, f64)>,
    /// The attached pane and its agent's name, as last listed
    attached_name: Option<(String, String)>,
    /// Polls and since when the attached pane is missing
    attached_missing: Option<(u32, f64)>,
    /// Panes `!new` started that are not ready yet
    starting: IndexMap<String, Starting>,
    /// Panes the bot started in this run for a configured agent
    started_for: IndexMap<String, Started>,
    /// The last message that found no agent
    kept: Option<inbound::Kept>,
    /// The panes of the agents as the chat last listed them, by number
    numbered: Vec<String>,
    /// The folders as `!new` last listed them, by number
    folders: Vec<String>,
    /// Lists of herdr in a row that did not fail
    good_polls: u32,
    /// The `cwd` of the agents the bot tried to start in this run
    autostarted: BTreeSet<String>,
    /// The owner's messages that reached an agent in this run, oldest
    /// first: event id → the start of the text, as a quote
    excerpts: IndexMap<String, String>,
    /// The same messages: event id → their whole text as words to look for
    words: IndexMap<String, String>,
    /// When each room last said that the bot cannot read encrypted messages
    encrypted_said: BTreeMap<String, f64>,
    /// The number reactions of the open choices, by choice message
    numbers: IndexMap<String, choice::Numbers>,
    /// The messages before the last of each open choice shown in several,
    /// by pane
    parts: HashMap<String, Vec<String>>,
    /// The owner's events in this run that were a key or an answer to a
    /// choice, oldest first
    answers: IndexSet<String>,
    /// When the owner's answer to a choice went to an agent, by pane: herdr
    /// may still report the agent as waiting on that choice for a moment
    answered: HashMap<String, f64>,
    /// Panes whose screen the chat shows after a slash command: keys go
    /// there as keys until the agent works or waits, or the owner writes
    /// anything else
    on_screen: BTreeSet<String>,
    /// The choices whose refusal of what the owner said the call heard, by
    /// pane: what the chat showed of each
    voice_refused: HashMap<String, Option<String>>,
    /// The call and the record turn of each turn that a choice stopped, by
    /// pane, until the answer to that choice reached the agent
    choice_turns: HashMap<String, (state::InCall, Option<(String, String)>)>,
    /// The failures that the chat told once in this run: `speak`, `record`
    told: BTreeSet<&'static str>,
    /// Reactions of the agents the homeserver failed to take
    failed_reactions: Vec<inbound::Put>,
    /// Replaced reactions of the agents the homeserver failed to redact
    failed_redactions: Vec<inbound::Unput>,
    /// The owner's reactions that reached an agent in this run, oldest
    /// first: event id → what it did
    reacted_by_owner: IndexMap<String, inbound::OwnerReaction>,
    /// The owner's events the bot handled in this run, oldest first, by
    /// room
    handled: HashMap<String, IndexSet<String>>,
    here: Here,
    /// The messages the bot sent in a thread in this run, oldest first:
    /// event id → the thread
    threads: IndexMap<String, Thread>,
    rtc: call::Rtc,
    /// What the hooks reported of the turns of the chat under way, by pane
    hooked: HashMap<String, hooks::Hooked>,
    /// The entries of wakes refused in this run, newest last, by queue
    wakes_refused: HashMap<PathBuf, Vec<crate::wake::Refused>>,
    /// The failures in a row to read the next time of a repeating wake,
    /// and when the last was, by id
    wakes_failed: HashMap<String, (u32, f64)>,
    /// The last message of a turn that its hooks gave before the record
    /// had it, by pane, until the record shows it
    hook_said: HashMap<String, String>,
    /// The file of each agent of what the bot saw of the owner, as the bot
    /// wrote it in this run, by path
    seen_written: HashMap<PathBuf, crate::seen::File>,
    /// Polls and since when each file of a pane in the bot's folder of
    /// these files has no listed pane, by name
    seen_missing: HashMap<String, (u32, f64)>,
    /// The rooms whose outbox failed to send its first message
    stuck: HashMap<String, outbox::Stuck>,
    /// The rooms where the chat said in this run that the bot cannot pin
    /// a status
    pins_refused: HashSet<String>,
    /// Polls and since when no listed agent is the owner of a status
    /// notice, by owner
    status_missing: HashMap<String, (u32, f64)>,
}

impl Bot {
    #[must_use]
    pub fn new(
        matrix: Box<dyn Matrix>,
        syncs: Box<dyn Syncs>,
        store: Store,
        state: State,
        deps: Deps,
    ) -> Self {
        Self {
            matrix,
            syncs,
            deps,
            store,
            statuses: None,
            reported: IndexMap::new(),
            voice_ready: None,
            last_poll: None,
            labels: None,
            step_polls: StepPolls::default(),
            was_away: state.away == Away::On,
            missing: IndexMap::new(),
            unswept: BTreeSet::new(),
            typing: BTreeMap::new(),
            user_id: None,
            profiled: false,
            homeserver_answered: Answered::No,
            txns: IndexMap::new(),
            digests: HashMap::new(),
            held_files: Vec::new(),
            held_notes: Vec::new(),
            waiting_prompts: Vec::new(),
            prompts_taken: None,
            unqueued: Vec::new(),
            listed: Vec::new(),
            polled: IndexMap::new(),
            held_missing: IndexMap::new(),
            last_read: HashMap::new(),
            turns: Turns::default(),
            retries: IndexMap::new(),
            nicked: None,
            purged: None,
            failed_uploads: IndexMap::new(),
            upload_limit: None,
            exit_asked: None,
            attached_name: None,
            attached_missing: None,
            starting: IndexMap::new(),
            started_for: IndexMap::new(),
            kept: None,
            numbered: Vec::new(),
            folders: Vec::new(),
            good_polls: 0,
            autostarted: BTreeSet::new(),
            excerpts: IndexMap::new(),
            words: IndexMap::new(),
            encrypted_said: BTreeMap::new(),
            numbers: IndexMap::new(),
            parts: HashMap::new(),
            answers: IndexSet::new(),
            answered: HashMap::new(),
            on_screen: BTreeSet::new(),
            voice_refused: HashMap::new(),
            choice_turns: HashMap::new(),
            told: BTreeSet::new(),
            failed_reactions: Vec::new(),
            failed_redactions: Vec::new(),
            reacted_by_owner: IndexMap::new(),
            handled: HashMap::new(),
            here: Here::Turn,
            threads: IndexMap::new(),
            rtc: call::Rtc::default(),
            hooked: HashMap::new(),
            hook_said: HashMap::new(),
            wakes_refused: HashMap::new(),
            wakes_failed: HashMap::new(),
            seen_written: HashMap::new(),
            seen_missing: HashMap::new(),
            stuck: HashMap::new(),
            pins_refused: HashSet::new(),
            status_missing: HashMap::new(),
            state,
        }
    }

    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    #[doc(hidden)]
    pub fn state_mut(&mut self) -> &mut State {
        &mut self.state
    }

    #[must_use]
    pub fn deps(&self) -> &Deps {
        &self.deps
    }

    #[doc(hidden)]
    pub fn deps_mut(&mut self) -> &mut Deps {
        &mut self.deps
    }

    #[doc(hidden)]
    pub fn set_syncs(&mut self, syncs: Box<dyn Syncs>) {
        self.syncs = syncs;
    }

    /// Writes the state, whole or not at all.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn save(&self) -> Result<()> {
        self.store.save(&self.state)
    }

    /// Logs what the bot starts with.
    pub fn log_start(&self) {
        let away = if self.away() { "on" } else { "off" };
        self.log(&format!(
            "started: contacts {}, attached {}, away {away}",
            self.state.own_chats.len(),
            self.state.attached.as_deref().unwrap_or("none"),
        ));
    }

    fn log(&self, line: &str) {
        (self.deps.log)(line);
    }

    fn now(&self) -> f64 {
        (self.deps.now)()
    }

    /// True while away is on.
    fn away(&self) -> bool {
        self.state.away == Away::On
    }

    fn agents(&mut self) -> Result<Vec<Agent>> {
        self.agents_labelled(false)
    }

    /// The agents herdr lists, named with the workspace labels of the last
    /// listing when `kept`, else with new ones.
    fn agents_labelled(&mut self, kept: bool) -> Result<Vec<Agent>> {
        let labels = self.labels.as_ref().filter(|_| kept);
        let (agents, labels) = herdr::list_agents_labelled(self.deps.herdr.as_mut(), labels)
            .inspect_err(|_| self.good_polls = 0)?;
        self.labels = Some(labels);
        self.listed.clone_from(&agents);
        Ok(agents)
    }

    fn read(&mut self, pane: &str, lines: u64) -> Result<String> {
        herdr::read(self.deps.herdr.as_mut(), pane, lines)
    }

    /// The agent this chat talks to: the attached one while it runs; the
    /// only one when none is attached.
    fn attached<'a>(&self, agents: &'a [Agent]) -> Option<&'a Agent> {
        match &self.state.attached {
            Some(pane) => agents.iter().find(|a| &a.pane_id == pane),
            None if agents.len() == 1 => agents.first(),
            None => None,
        }
    }

    /// The name of the attached agent, as last listed.
    fn attached_name(&self) -> Option<&str> {
        self.attached_name
            .as_ref()
            .filter(|(pane, _)| Some(pane) == self.state.attached.as_ref())
            .map(|(_, name)| name.as_str())
    }

    /// Attaches the chat to an agent.
    fn attach_to(&mut self, a: &Agent) -> Result<()> {
        self.state.attached = Some(a.pane_id.clone());
        self.attached_name = Some((a.pane_id.clone(), a.name.clone()));
        self.save()?;
        self.music_follows_the_call();
        self.keyword_follows_the_agent(true);
        self.nick();
        Ok(())
    }

    fn listing(&self, agents: &[Agent]) -> String {
        let here = self.attached(agents).map(|a| a.pane_id.clone());
        let lines: Vec<String> = agents
            .iter()
            .enumerate()
            .map(|(i, a)| {
                format!(
                    "{} {}. {}  {}{}",
                    if Some(&a.pane_id) == here.as_ref() {
                        ">"
                    } else {
                        " "
                    },
                    i + 1,
                    a.name,
                    doing(&a.status),
                    if self.state.own_chats.contains_key(&a.pane_id) {
                        "  (own chat)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        if lines.is_empty() {
            "(none)".into()
        } else {
            lines.join("\n")
        }
    }

    /// The agent `query` names, or its number in the list last shown; with
    /// no query, the agent in the pane `replied` to; else asks in the main
    /// chat which one, as `which` says it ("Attach to which"), under the
    /// list of them. A name that is a number wins over the number; a number
    /// matches no other name.
    fn pick<'a>(
        &mut self,
        query: &str,
        agents: &'a [Agent],
        which: &str,
        replied: Option<&str>,
    ) -> Result<Option<&'a Agent>> {
        let number = !query.is_empty() && query.bytes().all(|b| b.is_ascii_digit());
        let pane = if query.is_empty() {
            replied
        } else if let Some(a) = agents.iter().find(|a| number && a.name == query) {
            Some(a.pane_id.as_str())
        } else {
            query
                .parse::<usize>()
                .ok()
                .and_then(|n| self.numbered.get(n.wrapping_sub(1)))
                .map(String::as_str)
        };
        if let Some(a) = pane.and_then(|p| agents.iter().find(|a| a.pane_id == p)) {
            return Ok(Some(a));
        }
        if number {
            let head = format!("No agent {query} in the last list.");
            self.ask_which(&head, agents, To::default().quiet())?;
            return Ok(None);
        }
        let head = match herdr::find(agents, query) {
            _ if query.is_empty() => format!("{which} agent?"),
            Ok(a) => return Ok(Some(a)),
            Err(0) => format!("No agent matches \"{query}\". {which} one?"),
            Err(n) => format!("\"{query}\" matches {n} agents. {which} one?"),
        };
        self.ask_which(&head, agents, To::default().quiet())?;
        Ok(None)
    }

    /// Asks which agent, under the list of them, `to` the main chat.
    fn ask_which(&mut self, head: &str, agents: &[Agent], to: To) -> Result<()> {
        let listing = self.listing(agents);
        self.numbered = agents.iter().map(|a| a.pane_id.clone()).collect();
        self.say(head, to.screen(&listing))?;
        Ok(())
    }

    fn me(&mut self) -> Result<String> {
        if let Some(me) = &self.user_id {
            return Ok(me.clone());
        }
        let me = self.matrix.whoami()?;
        self.user_id = Some(me.clone());
        Ok(me)
    }

    /// The room of the main chat, or of an agent's own chat, and who
    /// speaks there.
    fn room<'c>(&self, chat: Option<&'c Chat>) -> Result<(String, As<'c>)> {
        match chat {
            None => Ok((self.state.control.clone().ok_or(Error::NoChat)?, As::Bot)),
            Some(chat) => Ok((chat.room.clone(), As::User(&chat.user))),
        }
    }

    /// The name and picture until they are set, one sync, the files from
    /// the chat that no more joined, and a herdr poll when one is due, so a
    /// homeserver that answers /sync at once does not spin herdr. While a
    /// turn is under way, each tick polls. While herdr fails, its polls come
    /// further apart. A tick reads the record of each agent once.
    ///
    /// # Errors
    /// When Matrix fails.
    pub fn tick(&mut self) -> Result<()> {
        self.turns.read.clear();
        self.turns.stages.clear();
        self.turns.lap = self.now();
        self.turns.ticking = true;
        let ticked = self.tick_steps();
        self.turns.ticking = false;
        self.log_slow_tick();
        ticked
    }

    /// The work between two ticks: of the calls, what their helpers wrote,
    /// what was heard and made, and what is due, and a herdr poll while a
    /// call waits for an answer; and when only syncs that name no room
    /// came, those, so the next starts at once. A sync that came empty
    /// sooner than `MIN_TICK` waits for the tick, so a server that answers
    /// at once is not asked in a loop.
    pub fn call_step(&mut self) {
        let empty = self.syncs.came(Some(MIN_TICK)) && !self.syncs.came(None);
        if !empty {
            self.begin();
            self.keep_calls();
            if let Err(err) = self.poll_call_turn() {
                self.step_polls.failed = true;
                self.log(&format!("error: {err}"));
            }
        } else if let Err(err) = self.sync() {
            self.log(&format!("error: {err}"));
        }
    }

    /// When the next tick and step come: a tick `MIN_TICK` after the last
    /// while a sync came that failed or names a room, a turn is under way
    /// or the bot is in a call, else `SYNC_WAIT` after it; a step
    /// `CALL_STEP` apart in a call, and when what the owner said in it is
    /// due, `STEP_MIN` from now at the soonest.
    pub fn pace(&mut self) -> Pace {
        let busy = self.syncs.came(None) || !self.state.pending.is_empty() || self.in_call();
        let step = self.in_call().then_some(CALL_STEP);
        Pace {
            tick: if busy { MIN_TICK } else { SYNC_WAIT },
            step: step
                .into_iter()
                .chain(self.heard_due())
                .min()
                .map(|step| step.max(STEP_MIN)),
        }
    }

    /// Ends the stage `name` of a tick.
    fn lap(&mut self, name: &'static str) {
        if !self.turns.ticking {
            return;
        }
        let now = self.now();
        let took = now - self.turns.lap;
        self.turns.stages.push((name, took));
        self.turns.lap = now;
    }

    /// Logs the stages of a tick in ms when one of them was slow, once in
    /// `SLOW_EVERY` at most, with the count of slow ticks left out.
    fn log_slow_tick(&mut self) {
        let slow = SLOW_STAGE.as_secs_f64();
        if !self.turns.stages.iter().any(|(_, took)| *took > slow) {
            return;
        }
        let now = self.now();
        if self
            .turns
            .slow_at
            .is_some_and(|at| !due(now, at, SLOW_EVERY))
        {
            self.turns.slow_skipped += 1;
            return;
        }
        self.turns.slow_at = Some(now);
        let skipped = std::mem::take(&mut self.turns.slow_skipped);
        let skipped = if skipped > 0 {
            format!(" skipped={skipped}")
        } else {
            String::new()
        };
        let stages: Vec<String> = self
            .turns
            .stages
            .iter()
            .map(|(name, took)| format!("{name}={:.0}", took * 1000.0))
            .collect();
        self.log(&format!("slow tick: {}{skipped}", stages.join(" ")));
    }

    /// The steps of `tick`.
    fn tick_steps(&mut self) -> Result<()> {
        self.start_calls();
        self.lap("calls");
        if !self.profiled {
            self.profiled = self.retry("profile", RETRY_MAX, Self::profile);
        }
        self.onboard()?;
        self.lap("onboard");
        let synced = self.sync();
        self.hand_over_files();
        self.lap("files");
        synced?;
        if !self.retries.contains_key("poll")
            && let Err(err) = self.local()
        {
            self.log(&format!("error: prompts: {err}"));
        }
        self.lap("local");
        let now = self.now();
        let turn = !self.state.pending.is_empty() || std::mem::take(&mut self.step_polls.ended);
        if self
            .last_poll
            .is_none_or(|last| turn || due(now, last, POLL_EVERY))
        {
            // A call step polled just now: its listing is fresh
            if self.in_call() && self.last_poll.is_some_and(|at| !due(now, at, TURN_POLL)) {
                let agents = self.listed.clone();
                self.poll_listed(&agents)?;
            } else {
                self.poll_herdr(now)?;
            }
        }
        self.lap("poll");
        if self.purged.is_none_or(|at| due(now, at, PURGE_EVERY)) {
            self.purged = Some(now);
            self.purge_files(now);
            self.prune_record(now);
        }
        self.lap("purge");
        Ok(())
    }

    /// Polls herdr at `now`, unless it failed lately, and acts on what the
    /// agents did.
    fn poll_herdr(&mut self, now: f64) -> Result<()> {
        let mut listed = None;
        if self.retry("poll", POLL_MAX, |bot| {
            listed = Some(bot.agents()?);
            Ok(())
        }) {
            self.last_poll = Some(now);
        }
        if let Some(agents) = listed {
            self.poll_listed(&agents)?;
            self.step_polls.failed = false;
        }
        Ok(())
    }

    /// Runs `step` unless it failed lately: after a failure it waits
    /// `RETRY_FIRST`, twice as long after each next one, `max` at most.
    /// True when it ran and did not fail.
    fn retry(
        &mut self,
        label: &str,
        max: Duration,
        step: impl FnOnce(&mut Self) -> Result<()>,
    ) -> bool {
        if self.waits(label, max) {
            return false;
        }
        let at = self.now();
        let result = step(self);
        self.record(label, at, result)
    }

    /// Keeps the result of the step `label`, run at `at`, for `waits`. A
    /// failure is logged when it differs from the one before. True when it
    /// did not fail.
    fn record(&mut self, label: &str, at: f64, result: Result<()>) -> bool {
        let err = match result {
            Ok(()) => {
                if self.retries.shift_remove(label).is_some() {
                    self.log(&format!("{label}: ok again"));
                }
                return true;
            }
            Err(err) => err,
        };
        let said = err.to_string();
        let r = self.retries.entry(label.to_owned()).or_default();
        r.failures += 1;
        r.at = at;
        if r.said != said {
            r.said = said;
            self.log(&format!("error: {label}: {err}"));
        }
        false
    }

    /// True while the step `label` waits after it failed, as `retry` waits.
    fn waits(&self, label: &str, max: Duration) -> bool {
        self.retries.get(label).is_some_and(|r| {
            let wait = RETRY_FIRST
                .saturating_mul(1 << r.failures.saturating_sub(1).min(20))
                .min(max);
            !due(self.now(), r.at, wait)
        })
    }

    /// Removes the files from the chat older than `FILE_TTL`, the confined
    /// agents' too.
    fn purge_files(&mut self, now: f64) {
        let old = now - files::FILE_TTL.as_secs_f64();
        let sandboxes = self.deps.agents.iter().filter_map(|s| s.sandbox.as_ref());
        let dirs: Vec<PathBuf> = std::iter::once(self.deps.files.clone())
            .chain(sandboxes.map(|s| s.files.clone()))
            .collect();
        for dir in dirs {
            match files::purge(&dir, old) {
                Err(Error::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => self.log(&format!("error: {}: {err}", dir.display())),
                Ok(()) => {}
            }
        }
    }

    /// Posts to the chat, or to an agent's own chat, a long text in several
    /// messages; `pane` lets a reply to it find its agent. A quiet message
    /// is a notice, which clients do not push. The id of the last message.
    ///
    /// # Errors
    /// When Matrix refuses a message.
    pub fn say(&mut self, text: &str, to: To) -> Result<Option<String>> {
        Ok(self.say_all(text, to)?.pop())
    }

    /// Posts one message of `body`, and `html` as its formatted body, which
    /// the caller escapes.
    fn say_html(&mut self, body: &str, html: &str, to: To) -> Result<Option<String>> {
        let content = json!({"msgtype": if to.quiet { "m.notice" } else { "m.text" },
            "body": body, "format": "org.matrix.custom.html", "formatted_body": html});
        let key = format!("{} {content}", to.chat.map_or("", |c| c.room.as_str()));
        self.send_once(&key, |bot, txn| bot.send(&content, to, txn))
    }

    /// `say`; the id of each message, in order.
    fn say_all(&mut self, text: &str, to: To) -> Result<Vec<String>> {
        self.say_mentioning(text, to, None)
    }

    /// `say_all`; the last message mentions `user`, if any. A message tried
    /// again after a failure, until all its parts are out, keeps the
    /// transaction id of each part, so the homeserver drops what it stored
    /// already.
    fn say_mentioning(&mut self, text: &str, to: To, user: Option<&str>) -> Result<Vec<String>> {
        let mut parts: Vec<(String, Option<String>)> =
            chunks(text).into_iter().map(|p| (p, None)).collect();
        for screen in to.pre.map(|pre| cut(pre, screen_size)).unwrap_or_default() {
            match parts.last_mut() {
                Some(last)
                    if last.1.is_none() && size(&last.0) + screen_size(&screen) <= EVENT_MAX =>
                {
                    last.1 = Some(screen);
                }
                _ => parts.push((String::new(), Some(screen))),
            }
        }
        let mut events = Vec::new();
        let mut keys = Vec::new();
        let last = parts.len().saturating_sub(1);
        for (i, (part, screen)) in parts.into_iter().enumerate() {
            let after = to.after.filter(|_| i == last);
            let mut formatted = md(&part);
            if let Some(screen) = &screen {
                let _ = write!(formatted, "<pre>{}</pre>", escape(screen));
            }
            if let Some(after) = after {
                formatted.push_str(&md(after));
            }
            let text = plain(&part);
            let after = after.map(plain);
            let body: Vec<&str> = [Some(text.as_str()), screen.as_deref(), after.as_deref()]
                .into_iter()
                .flatten()
                .filter(|x| !x.is_empty())
                .collect();
            let mut content = json!({"msgtype": if to.quiet { "m.notice" } else { "m.text" },
                   "body": body.join("\n\n"),
                   "format": "org.matrix.custom.html",
                   "formatted_body": formatted});
            if let Some(user) = user.filter(|_| i == last) {
                content["m.mentions"] = json!({"user_ids": [user]});
            }
            let key = format!("{} {i} {content}", to.chat.map_or("", |c| c.room.as_str()));
            let txn = self.txn(&key);
            let sent = self.send(&content, to, &txn);
            keys.push(key);
            events.extend(sent?);
        }
        for key in &keys {
            self.txns.shift_remove(key);
        }
        Ok(events)
    }

    /// Sends an event, in the thread `to` names, else in the thread of the
    /// event of the owner the bot handles, else in the thread of the turn
    /// of the agent in its pane; a reply when `to` names the event. One
    /// that `to` holds waits in the outbox while the owner types in its
    /// room, or while what waits there failed to go; any other goes after
    /// what waits there, and fails when that fails. None while it waits.
    fn send(&mut self, content: &Value, to: To, txn: &str) -> Result<Option<String>> {
        let (room, by) = self.room(to.chat)?;
        let thread = match (to.thread, &self.here) {
            (Some(thread), _) | (None, Here::Thread(thread)) => Some(thread.clone()),
            (None, Here::Main) => None,
            (None, Here::Turn) => to.pane.and_then(|pane| self.turn_thread(pane)),
        };
        let mut content = content.clone();
        if let Some(thread) = &thread {
            content["m.relates_to"] = json!({"rel_type": "m.thread", "event_id": thread.root,
                "is_falling_back": to.reply.is_none(),
                "m.in_reply_to": {"event_id": to.reply.unwrap_or(&thread.reply)}});
        } else if let Some(reply) = to.reply {
            content["m.relates_to"] = json!({"m.in_reply_to": {"event_id": reply}});
        }
        let mut out = Outgoing {
            user: match by {
                As::Bot => None,
                As::User(user) => Some(user.to_owned()),
            },
            room,
            txn: txn.to_owned(),
            content,
            pane: to.pane.filter(|p| !p.is_empty()).map(str::to_owned),
            thread,
            at: self.now(),
            unsent: Unsent::default(),
        };
        if let Some(unsent) = to.hold
            && (self.holds(&out.room) || self.stuck.contains_key(&out.room))
        {
            out.unsent = unsent.clone();
            self.state.outbox.push(out);
            self.save()?;
            return Ok(None);
        }
        if !self.send_held(&out.room, true)? {
            let err = self.stuck.get(&out.room).map(outbox::Stuck::said);
            return Err(Error::Refused(format!(
                "an earlier message could not be sent: {}",
                err.unwrap_or_default()
            )));
        }
        self.send_out(&out)
    }

    /// Sends `out` now.
    fn send_out(&mut self, out: &Outgoing) -> Result<Option<String>> {
        let by = out.user.as_deref().map_or(As::Bot, As::User);
        let event = self.matrix.send(&out.room, by, &out.txn, &out.content)?;
        if let (Some(thread), Some(event)) = (&out.thread, &event) {
            self.threads.insert(event.clone(), thread.clone());
            while self.threads.len() > SENT_MAX {
                self.threads.shift_remove_index(0);
            }
        }
        if let (Some(pane), Some(event)) = (&out.pane, &event) {
            self.state.sent.insert(event.clone(), pane.clone());
            while self.state.sent.len() > SENT_MAX {
                self.state.sent.shift_remove_index(0);
            }
            self.save()?;
        }
        Ok(event)
    }

    /// The thread of the turn of the agent in `pane`, else of the choice it
    /// waits on.
    fn turn_thread(&self, pane: &str) -> Option<Thread> {
        if let Some(pending) = self.state.pending.get(pane) {
            return pending.thread.clone();
        }
        let event = self.state.asked.get(pane)?.event.as_ref()?;
        self.threads.get(event).cloned()
    }

    /// The transaction id kept under `key`, else a new one kept there.
    fn txn(&mut self, key: &str) -> String {
        if let Some(txn) = self.txns.get(key) {
            return txn.clone();
        }
        let txn = self.matrix.next_txn();
        self.txns.insert(key.to_owned(), txn.clone());
        while self.txns.len() > TXNS_KEPT {
            self.txns.shift_remove_index(0);
        }
        txn
    }

    /// Runs `step` with the transaction id kept under `key`, and forgets
    /// the id unless the step failed in a way that may pass: a step tried
    /// again keeps its id, so the homeserver drops what it stored already.
    fn send_once<T>(
        &mut self,
        key: &str,
        step: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        let txn = self.txn(key);
        let result = step(self, &txn);
        if !result.as_ref().is_err_and(Error::transient) {
            self.txns.shift_remove(key);
        }
        result
    }

    /// True when an agent speaks without its name: the attached one, and
    /// any agent in its own chat.
    fn speaks_unnamed(&self, a: &Agent, agents: &[Agent], chat: Option<&Chat>) -> bool {
        chat.is_some()
            || (!agents.is_empty()
                && self
                    .attached(agents)
                    .is_some_and(|x| x.pane_id == a.pane_id))
    }

    /// What an agent said, or its screen when that is unknown. An agent
    /// that speaks in its own voice has no name; another one names itself,
    /// and with `hint` says how to answer it. The id of each message.
    fn post(&mut self, a: &Agent, note: &str, how: Post) -> Result<Vec<String>> {
        let mut head = format!("**{}** {note}", a.name).trim_end().to_owned();
        if self.speaks_unnamed(a, how.agents, how.chat) {
            let mut chars = note.chars();
            head = chars
                .next()
                .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect());
        } else if !how.agents.is_empty() && how.hint {
            let _ = write!(head, "\n{REPLY_HINT} {}.", a.name);
        }
        let unsent = Unsent::Message(a.name.clone());
        let to = To {
            hold: (how.hold == Hold::Typing).then_some(&unsent),
            ..To::chat(how.chat).pane(&a.pane_id)
        };
        if how.text.is_none() && how.screen {
            let screen = self.read(&a.pane_id, SCREEN_LINES)?;
            let to = to.screen(&screen).after(how.foot);
            return self.say_mentioning(&head, to, how.mention);
        }
        let body: Vec<&str> = [Some(head.as_str()), how.text, how.foot]
            .into_iter()
            .flatten()
            .filter(|x| !x.is_empty())
            .collect();
        let to = if how.quiet { to.quiet() } else { to };
        self.say_mentioning(&body.join("\n\n"), to, how.mention)
    }

    /// What the agent did since the last prompt; a confined agent cannot
    /// tell herdr its session, so its newest session file is the one. A
    /// record not read this time gives the turn read before.
    fn turn(&mut self, a: &Agent) -> Turn {
        match self.read_turn(a) {
            Ok(turn) => turn.unwrap_or_default(),
            Err(Unread) => self.last_read.get(&a.pane_id).cloned().unwrap_or_default(),
        }
    }

    /// `turn`; None for an agent without a reader, `Unread` for a record
    /// not read this time. A tick reads each record once.
    fn read_turn(&mut self, a: &Agent) -> kind::Read {
        if let Some(read) = self.turns.read.get(&a.pane_id) {
            return read.clone();
        }
        let read = self.read_record(a);
        if let Ok(Some(turn)) = &read {
            self.last_read.insert(a.pane_id.clone(), turn.clone());
        }
        self.turns.read.insert(a.pane_id.clone(), read.clone());
        read
    }

    /// Starts a step that reads the agents' records: outside a tick, each
    /// one reads them anew.
    fn begin(&mut self) {
        if !self.turns.ticking {
            self.turns.read.clear();
        }
    }

    /// `read_turn`, from the record, beside the agents herdr listed last
    /// in the same folder.
    fn read_record(&mut self, a: &Agent) -> kind::Read {
        let same = |b: &Agent| {
            a.cwd
                .as_deref()
                .zip(b.cwd.as_deref())
                .is_some_and(|(x, y)| same_dir(x, y))
        };
        let siblings: Vec<&Agent> = self
            .listed
            .iter()
            .filter(|b| b.pane_id != a.pane_id && same(b))
            .collect();
        let confined = self
            .deps
            .agents
            .iter()
            .find(|s| a.cwd.as_deref().is_some_and(|cwd| same_dir(&s.cwd, cwd)))
            .and_then(|s| {
                let sandbox = s.sandbox.as_ref()?;
                Some(kind::Confined {
                    kind: &s.kind,
                    state: &sandbox.state,
                })
            });
        (self.deps.answer)(&kind::Ask {
            agent: a,
            confined,
            siblings: &siblings,
            now: &*self.deps.now,
            log: &*self.deps.log,
        })
    }

    /// The sandbox of the agent working in the directory of `a`.
    fn sandbox(&self, a: &Agent) -> Option<&Sandbox> {
        self.agent_settings(a)?.sandbox.as_ref()
    }
}

/// True once `wait` passed since `since`, or the clock went back before it.
fn due(now: f64, since: f64, wait: Duration) -> bool {
    now < since || now - since >= wait.as_secs_f64()
}

/// True when two directories are one, a trailing `/` aside.
fn same_dir(a: &str, b: &str) -> bool {
    a.strip_suffix('/').unwrap_or(a) == b.strip_suffix('/').unwrap_or(b)
}

/// True for a message that says the turn has nothing to post.
fn silent(text: &str) -> bool {
    text.trim() == SILENT
}

/// What the chat says when herdr fails to `action` ("send to") the agent
/// `name`: the first line of what herdr said.
fn herdr_failed(action: &str, name: &str, said: &str) -> String {
    let cause = said.lines().next().unwrap_or_default().trim();
    format!(
        "Could not {action} **{name}**: {}. Is herdr running?",
        cause.trim_end_matches('.')
    )
}

/// What the chat says when the agent a message is for is not running.
fn not_running(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("**{name}** is not running; nothing was sent."),
        None => "That agent is not running; nothing was sent.".into(),
    }
}

/// What an agent does, as the chat says it.
fn doing(status: &Status) -> String {
    match status {
        Status::Blocked => "waits on you".into(),
        other => other.to_string(),
    }
}
