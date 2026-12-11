//! Calls the owner starts in a chat: the bot joins as a member of the
//! call session, and the helper carries the audio.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::inbound::failure;
use super::{Bot, Here, RETRY_FIRST, Spoken, To, Transcript, due};
use crate::commands::end_phrase;
use crate::helper::{Command, Event, Helper, Join, Keepalive, Tone, UTTERANCE_END, UTTERANCE_MAX};
use crate::herdr::Agent;
use crate::matrix::{Api as _, As, CALL_EXPIRES, CallMember, Sync, unrecognized};
use crate::render::{Speech, speech};
use crate::state::{self, Chat, InCall, Listen, sha256_hex};
use crate::voice::{Audio, Heard, Runs, no_words};
use crate::{Error, Result, files};

mod listen;
mod music;

/// The device of the bot in a call
pub const DEVICE: &str = "HERDRCALL";
/// How long after the bot stops putting it off the homeserver ends its
/// membership
pub const LEAVE_DELAY: Duration = Duration::from_secs(30);
/// How often the bot puts off the end of its membership
pub const RESTART_EVERY: Duration = Duration::from_secs(10);
/// How long the bot's membership lasts before the bot puts it again, which
/// renews it: about 90 % of its `expires`
const RENEW_AFTER: Duration = Duration::from_secs(CALL_EXPIRES.as_secs() * 9 / 10);
/// The longest wait before the bot tries again to join a call
const JOIN_MAX: Duration = Duration::from_mins(1);
/// How long the bot stays in a call where no one else is
const ALONE_MAX: Duration = Duration::from_mins(2);
/// How long the helper may take to join the room
const JOIN_WAIT: Duration = Duration::from_secs(20);
/// How long past the longest utterance the bot waits for the helper to
/// hear the owner, who started to speak
const SPEECH_MARGIN: Duration = Duration::from_secs(2);
/// The wait before the bot starts a new helper for one that left
const RESPAWN_AFTER: Duration = RETRY_FIRST;
/// How long past its length the bot waits for its last line in a call
const LAST_LINE_MARGIN: Duration = Duration::from_secs(1);
/// How long after the helper said a sentence the owner's microphone may
/// still give it back
const ECHO_AFTER: Duration = Duration::from_secs(1);
/// What the chat says of a mode that a call heard while the bot played
pub(super) const NOT_QUIET: &str = "Mode not changed: say it again when the call is quiet.";
/// The longest cue tone of the helper
const CUE_LONGEST: Duration = Duration::from_millis(400);
/// What the helper's wav of an utterance keeps after its last sound, its
/// `TAIL_MS`; the length of the wav holds that and its `PRE_MS` before the
/// first sound
const HEARD_TAIL: Duration = Duration::from_millis(200);
/// How long before an utterance, and after it, any output of the bot
/// refuses a spoken open microphone in it: its echo may be in it
const QUIET_BEFORE: Duration = Duration::from_secs(3);
const QUIET_AFTER: Duration = Duration::from_millis(500);
/// How long the bot keeps what it played in a call: longer than an
/// utterance takes to reach it
const PLAYED_KEPT: Duration = Duration::from_mins(2);

/// Why the bot leaves a call: as the journal says it, and as the chat
/// says it after "I left the call: "; none when the owner need not know.
#[derive(Clone, Copy, PartialEq)]
struct Why {
    log: &'static str,
    said: Option<&'static str>,
}

const AUDIO_ENDED: &str = "my audio connection ended. Hang up and call again.";
/// The bot cannot put back its membership
const LOST: Why = Why {
    log: "the membership was lost",
    said: Some("the homeserver ended my membership of it. Hang up and call again."),
};
const CROWDED: Why = Why {
    log: "someone else is in the call",
    said: Some(
        "another participant joined (a second device of yours counts). Hang up and call again.",
    ),
};
const ALONE: Why = Why {
    log: "no one else is in the call",
    said: Some("you were not in it for 2 minutes. Call again to talk."),
};
const HELPER_LEFT: Why = Why {
    log: "the helper left",
    said: Some(AUDIO_ENDED),
};
const HELPER_EXITED: Why = Why {
    log: "the helper exited",
    said: Some(AUDIO_ENDED),
};
const CHAT_ENDED: Why = Why {
    log: "the chat ended",
    said: Some("this chat ended."),
};
const OWNER_EXPIRED: Why = Why {
    log: "the owner's membership expired",
    said: None,
};

/// The last error of the helper of `joined`, when the bot leaves for `why`,
/// as the helper left or exited.
fn joined_error(joined: Option<&Joined>, why: Why) -> Option<String> {
    let joined = joined?;
    [HELPER_LEFT, HELPER_EXITED]
        .contains(&why)
        .then(|| joined.last_error.clone())
        .flatten()
}

/// The state key of the membership of `user`'s `device` in the call of a
/// room, as matrix-js-sdk makes it for the application `m.call`.
#[must_use]
pub fn state_key(user: &str, device: &str) -> String {
    format!("_{user}_{device}_m.call")
}

/// A call the bot is in.
struct Joined {
    /// The pane of the own chat it is in; none for the main chat
    pane: Option<String>,
    /// The user of the own chat that is in the call; none for the bot
    user: Option<String>,
    /// The user id in the call
    me: String,
    /// The state key of the owner's membership that started it, and when
    /// that ends
    owner_key: String,
    owner_ends: f64,
    /// When the owner's membership was made, in ms
    owner_created: f64,
    /// The delayed leave, and what puts it off
    delay: Option<String>,
    keeper: Option<Box<dyn Keepalive>>,
    /// The bot's membership, when it was first put, and when last
    membership: Value,
    since: f64,
    renewed: f64,
    helper: Box<dyn Helper>,
    /// When the helper started, and true once it joined the room
    started: f64,
    ready: bool,
    /// The last error the helper wrote before it joined the room
    error: Option<String>,
    /// The last error the helper wrote in this call
    last_error: Option<String>,
    /// Since when no helper runs, until a new one starts
    down: Option<f64>,
    /// True once a new helper started for one that left
    respawned: bool,
    /// Where the helper writes what it hears, and the bot what it says
    dir: PathBuf,
    /// What the helper is to say, a sentence a file
    saying: Vec<Saying>,
    /// The file of each job of the voice that the bot dropped: a job that
    /// already ran may still write it, and it goes when its result comes
    unmade: Vec<(u64, PathBuf)>,
    /// Until when what the helper said last may come back through the
    /// owner's microphone, and what it said
    echo: (f64, Vec<String>),
    /// The lines of the helper that the bot read and did not act on yet,
    /// each with its event; none for a line that is no event
    unread: Vec<(String, Option<Event>)>,
    /// How many files the bot wrote to be said
    written: u64,
    /// Since when no one else is in the call, as the helper last said
    alone: Option<f64>,
    /// What the journal said once for this call
    logged: BTreeSet<&'static str>,
    /// The causes of failure that the call said once
    told: BTreeSet<&'static str>,
    /// What the owner said that waits for his silence
    kept: Option<Kept>,
    /// Since when the owner speaks, until the helper heard it, lost it, or
    /// the longest utterance and `SPEECH_MARGIN` passed
    speaking: Option<f64>,
    /// Since when a sound of the owner rises, which may become speech
    rising: Option<f64>,
    /// The silence that ends an utterance in the helper, and its longest
    /// utterance, in seconds, as its `joined` line says
    end_lag: f64,
    max_lag: f64,
    /// The times of what the bot keeps, and of the turn it started
    hearing: Times,
    turn: Option<Times>,
    /// The answers to what the owner said that the helper is to say whole
    unsaid: Vec<Unsaid>,
    /// The files of `saying` that wait for the owner to stop speaking
    held: Vec<PathBuf>,
    /// What the owner's speech over the helper did, until the helper heard
    /// what he said
    over: Over,
    /// How many texts the call started to say
    texts: u64,
    /// The texts that it said again after it hushed on its own voice
    echoed: Vec<u64>,
    /// The agent in this pane goes on with a turn whose answer his words
    /// dropped: the rest of it goes to the chat quietly
    muted: Option<Muted>,
    /// The answers to prompts from the machine that wait for a quiet
    /// moment
    later: Vec<String>,
    /// The last sentence of an answer of the agent in this pane that the
    /// helper said whole, not under his speech, since it last started one
    /// from silence
    heard_to: Option<(String, String)>,
    /// Where his words dropped an answer of the agent in this pane, for
    /// his next prompt to it
    cut: Option<(String, String)>,
    /// The text that ends the turn, while the voice makes its sentences:
    /// the times of the turn go to the journal once it made them
    ending: Option<u64>,
    /// The utterances that whisper hears, in order
    hearing_now: VecDeque<Utterance>,
    /// The owner cannot hear the call, as the helper last said
    unheard: bool,
    /// What an agent plays under the voice, and until when its echo may
    /// come back after it went quiet
    music: Option<music::Song>,
    music_until: f64,
    /// The pane of the agent that played the last music
    music_of: Option<String>,
    /// What keyword mode keeps of the window
    window: listen::Window,
    /// Since when the helper plays a sentence, a cue or a tone of the bot,
    /// and until when it did last, none while it does not; and when it and
    /// the music played before, each span to the end of its echo, and true
    /// for one that the owner did not stop, by his speech or his words
    playing: Option<(f64, f64)>,
    played: Vec<(f64, f64, bool)>,
}

/// An utterance of the owner that whisper hears: its job, its wav, its
/// length in ms, the end of its last sound, when the helper wrote its
/// line, and when the bot read that, in seconds since 1970.
struct Utterance {
    job: u64,
    path: PathBuf,
    ms: Option<u64>,
    end: f64,
    wrote: Option<f64>,
    read: f64,
}

/// True when a span of `outputs`, in seconds since 1970, is near
/// `spoke`, the span of what the owner said: from `QUIET_BEFORE` before it
/// to `QUIET_AFTER` after it.
fn output_near(outputs: &[(f64, f64)], (from, to): (f64, f64)) -> bool {
    let (before, after) = (QUIET_BEFORE.as_secs_f64(), QUIET_AFTER.as_secs_f64());
    outputs
        .iter()
        .any(|&(start, end)| start <= to + after && end >= from - before)
}

/// The start of a wav of `ms` that ended at `end`; `end` without its
/// length.
fn started(ms: Option<u64>, end: f64) -> f64 {
    ms.map_or(end, |ms| end - Duration::from_millis(ms).as_secs_f64())
}

/// What the owner said in a call that waits for his silence, with the
/// times of its words from `start`: when it goes, when its first utterance
/// with a time started, and when its last word ended, in seconds since
/// 1970.
struct Kept {
    heard: Heard,
    due: f64,
    start: Option<f64>,
    last: f64,
    /// True when the owner's microphone may have heard the music in it
    over_music: bool,
    /// From the start of the wav of its first utterance to the end of the
    /// wav of its last
    spoke: (f64, f64),
    /// In keyword mode, true when its first utterance started with the
    /// keyword
    keyed: bool,
}

impl Kept {
    /// `kept` with `heard` after it, the text of a wav of `ms` whose last
    /// sound was at `end`: after a space, or the mark of a pause longer
    /// than [`crate::voice::PAUSE_SHOWN`]. Due at `end`.
    fn add(kept: Option<Self>, heard: &Heard, ms: Option<u64>, end: f64) -> Self {
        // Without its length, the wav ends with its last segment; without
        // either, its start is not known
        let secs = |ms: u64| Duration::from_millis(ms).as_secs_f64();
        let length = ms.or_else(|| heard.span.map(|(_, to)| to));
        let start = length.map(|length| end - secs(length));
        let (from, to) = heard.span.unwrap_or((0, length.unwrap_or(0)));
        let first = start.map(|start| start + secs(from));
        let last = start.map_or(end, |start| start + secs(to));
        let kept_over_music = kept.as_ref().is_some_and(|kept| kept.over_music);
        let tail = HEARD_TAIL.as_secs_f64();
        let wav = (start.unwrap_or(end) + tail, end + tail);
        let spoke = kept.as_ref().map_or(wav, |kept| {
            (kept.spoke.0.min(wav.0), kept.spoke.1.max(wav.1))
        });
        let keyed = kept.as_ref().is_some_and(|kept| kept.keyed);
        let (heard, start) = match kept {
            None => (heard.clone(), start),
            Some(mut kept) => {
                let pause = first.map(|first| millis(first - kept.last));
                // The time line starts with the first utterance that has one
                let origin = kept.start.or(start);
                let shift = origin
                    .zip(start)
                    .map_or(0, |(origin, start)| millis(start - origin));
                kept.heard.extend(heard.clone(), pause, "", shift);
                (kept.heard, origin)
            }
        };
        Self {
            heard,
            due: end,
            start,
            last,
            over_music: kept_over_music,
            spoke,
            keyed,
        }
    }
}

/// What the owner said in a call that ended while whisper heard some of
/// it: the call's room and pane, what the bot kept of it, the utterances
/// that whisper hears and the jobs of those that started over the music,
/// the pane of the agent that played the music, in keyword mode the
/// keyword and the job of the utterance that the wake started, the
/// directory of their wavs, whether it goes to the agent, or to the chat
/// as not sent, and what the bot played in the call.
struct Orphan {
    room: String,
    pane: Option<String>,
    kept: Option<Kept>,
    hearing: VecDeque<Utterance>,
    over_music: Vec<u64>,
    music_of: Option<String>,
    keyword: Option<String>,
    wake: Option<u64>,
    dir: PathBuf,
    deliver: bool,
    outputs: Vec<(f64, f64)>,
}

/// How long the bot waits as it stops for whisper to hear the last words
/// of a call
const LAST_WORDS_WAIT: Duration = Duration::from_secs(5);

/// `secs`, at least 0, in whole ms.
fn millis(secs: f64) -> u64 {
    Duration::try_from_secs_f64(secs).map_or(0, |d| {
        u64::try_from((d.as_micros() + 500) / 1000).unwrap_or(u64::MAX)
    })
}

/// A sentence the helper is to say: its file, made or to make, and what
/// it is of.
struct Saying {
    file: PathBuf,
    sentence: String,
    made: bool,
    /// True once its file holds audio, also while the voice streams into
    /// it
    audio: bool,
    /// The job of the voice that makes it, while it does
    making: Option<u64>,
    of: Of,
    /// The number of the text it is of, in the call
    text: u64,
    /// For a sentence that goes to the helper once it has audio: true when
    /// its text ends the turn, false for progress. None for one that waits
    /// in `held`
    ends: Option<bool>,
    /// True when its text ends the turn, also while it waits
    ending: bool,
}

/// The agent in `pane` goes on with a turn whose answer the owner's words
/// dropped, the turn of the prompt entry `prompt`.
struct Muted {
    pane: String,
    prompt: Option<String>,
}

/// What the owner's speech over the helper did.
#[derive(Clone, Debug, PartialEq)]
enum Over {
    /// He did not speak over it
    No,
    /// It plays ducked
    Ducked,
    /// It hushed at `since`: all of `saying` is held, to say again or to
    /// drop the `texts` it was saying then, as what he says in the
    /// utterances after the job `after` decides
    Hushed {
        since: f64,
        texts: Vec<u64>,
        after: u64,
    },
}

/// What a text that a call says is of.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Of {
    /// An answer to the owner of the agent in this pane
    Answer(String),
    /// An answer to a prompt from the machine
    Later,
    /// A line of the bot
    Bot,
}

/// An answer to what the owner said in a call, which the chat did not show:
/// the agent's pane, and the files of it that the helper did not say yet.
struct Unsaid {
    text: String,
    pane: String,
    files: Vec<PathBuf>,
}

/// What a call did with a text: the files of it that went to the helper,
/// and whether they hold all of it.
pub(super) struct Told {
    files: Vec<PathBuf>,
    whole: bool,
}

/// How long a line of the bot in a call trusts what the voice server last
/// said of whether it is ready
const READY_EVERY: Duration = Duration::from_secs(10);

/// Ends the join notice when all works in the call: a phone may play
/// the call on another output than the one at the owner's ear
const CHECK_OUTPUT: &str = "If you hear nothing, check the audio output of the call.";
/// What the chat says once a call when the owner cannot hear it
const UNHEARD: &str = "I may have lost you in the call. My answers come here too. Open the call \
                       screen, or check your connection.";

/// When the stages of a call turn ended, in seconds on the bot's clock;
/// none for one that did not come. The journal says them in ms.
#[derive(Clone, Default)]
pub(super) struct Times {
    /// The end of the owner's last utterance, when the helper wrote it,
    /// and when the bot read that
    spoke: f64,
    wrote: Option<f64>,
    read: f64,
    /// The runs that heard the utterances
    runs: Runs,
    /// When the prompt went to herdr, and when it was there
    asked: f64,
    delivered: f64,
    /// When the bot read the first message of the turn, last saw the agent
    /// stop, and ended the turn
    pub(super) first: Option<f64>,
    pub(super) stopped: Option<f64>,
    pub(super) ended: Option<f64>,
    /// How long the voice took for the first sentence, to its first audio
    /// when it streams, and for all
    voice: Option<(f64, f64)>,
    /// When the first sentence of a text of the turn went to the helper,
    /// and the first of the text that ends it
    sound: Option<f64>,
    answer: Option<f64>,
    /// How many texts the call started to say before the turn
    texts: u64,
}

/// The ms from `from` to `to`, rounded, or `-`.
fn span(from: Option<f64>, to: Option<f64>) -> String {
    from.zip(to).map_or_else(
        || "-".into(),
        |(from, to)| {
            let us = Duration::try_from_secs_f64(to - from)
                .unwrap_or_default()
                .as_micros();
            ((us + 500) / 1000).to_string()
        },
    )
}

impl Times {
    /// The stages in ms, as the journal says them.
    fn line(&self) -> String {
        let whisper: Vec<String> = self
            .runs
            .whisper
            .iter()
            .map(|(ms, failed)| format!("{ms}{}", if *failed { "!" } else { "" }))
            .collect();
        let joined = |all: Vec<String>| {
            if all.is_empty() {
                "-".into()
            } else {
                all.join("+")
            }
        };
        let whisper = joined(whisper);
        let load = joined(self.runs.load.iter().map(u64::to_string).collect());
        let (first, all) = self.voice.unzip();
        [
            format!("detect={}", span(Some(self.spoke), self.wrote)),
            format!("pickup={}", span(self.wrote, Some(self.read))),
            format!("convert={} cut={}", self.runs.convert, self.runs.cut),
            format!("whisper={whisper}"),
            format!("load={load}"),
            format!("wait={}", span(Some(self.spoke), Some(self.asked))),
            format!("deliver={}", span(Some(self.asked), Some(self.delivered))),
            format!("first={}", span(Some(self.delivered), self.first)),
            format!("end={}", span(Some(self.delivered), self.ended)),
            format!("sure={}", span(self.stopped, self.ended)),
            format!("voice={}/{}", span(Some(0.0), first), span(Some(0.0), all)),
            format!("sound={}", span(Some(self.delivered), self.sound)),
            format!("answer={}", span(Some(self.delivered), self.answer)),
            format!("total={}", span(Some(self.spoke), self.sound)),
        ]
        .join(" ")
    }
}

impl Joined {
    fn by(&self) -> As<'_> {
        by(self.user.as_deref())
    }

    /// True while the owner neither speaks nor makes a sound that may
    /// become speech, and whisper hears nothing that he said.
    fn quiet(&self) -> bool {
        self.speaking.is_none() && self.rising.is_none() && self.hearing_now.is_empty()
    }

    /// The helper plays from `now` until `until` at least.
    fn plays(&mut self, now: f64, until: f64) {
        let (_, last) = self.playing.get_or_insert((now, now));
        *last = last.max(until);
    }

    /// The sentence of `file` went to the helper at `now`: the first of a
    /// text of an agent's turn is its first sound, and the first of the
    /// text that ends it is its answer.
    fn sounds(&mut self, file: &Path, now: f64) {
        let Some(saying) = self.saying.iter().find(|s| s.file == file) else {
            return;
        };
        let (ending, text) = (saying.ending, saying.text);
        if let (Of::Answer(_), Some(times)) = (&saying.of, self.turn.as_mut())
            && text > times.texts
        {
            times.sound.get_or_insert(now);
            if ending {
                times.answer.get_or_insert(now);
            }
        }
    }

    /// What the helper plays at `now`: while it has a sentence of the bot,
    /// it plays on; else what it played is over, and goes to `played`
    /// with its echo.
    fn play_seen(&mut self, now: f64) {
        match self.playing {
            Some((from, last)) if !self.saying.is_empty() => {
                self.playing = Some((from, last.max(now)));
            }
            Some((from, last)) if now > last => {
                self.played
                    .push((from, last + ECHO_AFTER.as_secs_f64(), true));
                self.playing = None;
            }
            _ => {}
        }
        let kept = PLAYED_KEPT.as_secs_f64();
        self.played.retain(|(_, until, _)| now - until < kept);
    }

    /// What the helper played stopped at `cut` for the owner's speech.
    fn stopped(&mut self, cut: f64) {
        cut_off(&mut self.playing, &mut self.played, cut);
    }

    /// Each span in which the bot played in the call: a sentence, a cue, a
    /// tone or the music, to the end of its echo; one that goes on ends
    /// never. True for one that played, or plays, to its end.
    fn spans(&self) -> Vec<(f64, f64, bool)> {
        let playing = self.playing.map(|(from, _)| (from, f64::INFINITY, true));
        let music = self
            .music
            .as_ref()
            .and_then(music::playing_since)
            .map(|since| (since, f64::INFINITY, true));
        self.played
            .iter()
            .copied()
            .chain(playing)
            .chain(music)
            .collect()
    }

    /// The spans of `spans`, without whether each played to its end.
    fn outputs(&self) -> Vec<(f64, f64)> {
        self.spans().into_iter().map(|(a, b, _)| (a, b)).collect()
    }

    /// Reads what the helper wrote since the last look into `unread`.
    fn pull(&mut self) {
        let lines = self.helper.lines().into_iter().map(|line| {
            let event = serde_json::from_str(&line).ok();
            (line, event)
        });
        self.unread.extend(lines);
    }

    /// True when the helper wrote `event` and the bot did not act on it
    /// yet.
    fn wrote(&self, event: &Event) -> bool {
        self.unread.iter().any(|(_, e)| e.as_ref() == Some(event))
    }

    /// The helper said the file `path`: an answer whose files it said all
    /// is carried.
    fn played(&mut self, path: &Path) {
        self.unsaid.retain_mut(|unsaid| {
            unsaid.files.retain(|file| file != path);
            !unsaid.files.is_empty()
        });
    }
}

/// Who speaks for `user` of an own chat; the bot for none.
fn by(user: Option<&str>) -> As<'_> {
    user.map_or(As::Bot, As::User)
}

/// A call of the owner the bot is to join: the pane of the own chat it is
/// in, the user id to join as, and the owner's membership.
#[derive(Clone)]
struct Waiting {
    pane: Option<String>,
    me: String,
    member: CallMember,
}

/// The calls of the bot.
#[derive(Default)]
pub(super) struct Rtc {
    /// By room
    joined: BTreeMap<String, Joined>,
    /// The owner's memberships the bot failed to join or left, by room,
    /// state key and the bits of their `created`, until they end: a new
    /// call of the same device is joined, even when no sync showed the end
    /// of the old one
    refused: BTreeSet<(String, String, u64)>,
    /// The calls the bot is to join, by room, once a passing failure
    /// passed
    waiting: BTreeMap<String, Waiting>,
    /// The rooms that logged a membership of someone else
    others: BTreeSet<String>,
    /// True once the homeserver showed it has no delayed events
    no_delays: bool,
    /// True once the files of earlier calls are gone
    started: bool,
    /// The rooms whose state the bot read in this run
    looked: BTreeSet<String>,
    /// The jobs of the voice and of whisper started in this run
    jobs: u64,
    /// The calls joined in this run
    joins: u64,
    /// What the owner said in calls that ended while whisper heard it
    orphans: Vec<Orphan>,
    /// The files that ffmpeg makes music of, for a call
    making: Vec<music::Making>,
}

/// Where a call is, as the journal names it: the pane of an own chat, else
/// the room.
fn place(pane: Option<&str>, room: &str) -> String {
    pane.unwrap_or(room).to_owned()
}

/// The step that joins a call, as `retry` calls it.
fn join_label(pane: Option<&str>, room: &str) -> String {
    format!("{} call", place(pane, room))
}

/// The sounds the owner makes to show that he listens, which go to no agent
const FILLERS: [&str; 5] = ["mm-hm", "mhm", "mm", "hmm", "uh-huh"];
/// The words that show he listens while the bot speaks, and answer the
/// agent when it does not
const NODS: [&str; 3] = ["okay", "ok", "yeah"];

/// Ends at `cut` what `playing` holds, into `played` with its echo, when
/// it began by then; one that began after the cut plays on.
fn cut_off(playing: &mut Option<(f64, f64)>, played: &mut Vec<(f64, f64, bool)>, cut: f64) {
    if let Some((from, _)) = playing.take_if(|(from, _)| *from <= cut) {
        played.push((from, cut + ECHO_AFTER.as_secs_f64(), false));
    }
}

/// True for one word that only shows that the owner listens, the bot
/// `playing` or not.
fn filler(text: &str, playing: bool) -> bool {
    let word = text
        .trim()
        .trim_matches(|c: char| c.is_ascii_punctuation() && c != '-')
        .to_lowercase();
    FILLERS.contains(&word.as_str()) || playing && NODS.contains(&word.as_str())
}

/// The words of `text`, in lower case, without punctuation and without
/// the marks of pauses, `[… 12 s]`.
fn words(text: &str) -> Vec<String> {
    text.split('[')
        .enumerate()
        .map(|(i, part)| {
            match part
                .strip_prefix('\u{2026}')
                .and_then(|p| p.split_once(']'))
            {
                Some((_, rest)) if i > 0 => rest,
                _ => part,
            }
        })
        .flat_map(|part| part.split(|c: char| !c.is_alphanumeric() && c != '\''))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// True when `heard`, of two words or more, holds only words of `said`:
/// the bot's own voice came back.
fn echoes(heard: &str, said: &[String]) -> bool {
    let heard = words(heard);
    let said: Vec<String> = said.iter().flat_map(|s| words(s)).collect();
    heard.len() >= 2 && heard.iter().all(|w| said.contains(w))
}

/// The journal line of a `hushed` line of the helper of the call at `at`:
/// its voiced ms, and its coupling, gate and level in dB.
fn hushed_line(
    at: &str,
    did: &str,
    voiced: Option<u64>,
    [coupling, gate, level]: [Option<f64>; 3],
) -> String {
    let voiced = voiced.map_or_else(|| "-".into(), |ms| ms.to_string());
    let db = |db: Option<f64>| db.map_or_else(|| "-".into(), |db| format!("{db:.1}"));
    let (coupling, gate, level) = (db(coupling), db(gate), db(level));
    format!("{at} call {did} {voiced} coupling={coupling} gate={gate} level={level}")
}

/// Writes `wav` to `file`, a new file: the helper can write in the
/// directory, and a symlink it left there may point anywhere.
fn write_new(file: &Path, wav: &[u8]) -> Result<()> {
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)?;
    out.write_all(wav)?;
    Ok(())
}

/// The most characters of the sentence that a cut note quotes
const CUT_QUOTE_MAX: usize = 60;

/// The mark that tells the agent where the helper hushed its answer:
/// after `heard`, the last sentence said whole, or none.
fn cut_note(heard: Option<&str>) -> String {
    heard.map_or_else(
        || "[cut: heard nothing]".into(),
        |heard| format!("[cut: heard up to \"{}\"]", flat(heard)),
    )
}

/// `text` on one line, without quotes or brackets, and cut with `…` at
/// `CUT_QUOTE_MAX` characters: it cannot end the mark it is quoted in.
fn flat(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| !"\"“”„«»[](){}<>".contains(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= CUT_QUOTE_MAX {
        return line;
    }
    let cut: String = line.chars().take(CUT_QUOTE_MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The fewest characters of a piece of speech that the voice makes alone
const SENTENCE_MIN: usize = 20;

/// The most characters of the first piece of speech, which the call plays
/// as soon as the voice made it
const FIRST_MAX: usize = 80;

/// `said` in sentences, to speak one by one: cut after `.`, `!`, `?` or `:`
/// before whitespace, and at each line end; a piece shorter than
/// [`SENTENCE_MIN`] goes with the next, the last with the one before. A
/// first piece longer than [`FIRST_MAX`] is cut after its last `,`, `;` or
/// dash within that many characters.
fn sentences(said: &str) -> Vec<String> {
    let mut pieces = whole_sentences(said);
    if let Some(first) = pieces.first()
        && first.chars().count() > FIRST_MAX
    {
        let within: String = first.chars().take(FIRST_MAX).collect();
        let cut = within
            .match_indices([',', ';', '\u{2013}', '\u{2014}'])
            .chain(within.match_indices(" - "))
            .map(|(i, mark)| i + mark.len())
            .filter(|&i| within[..i].chars().count() >= SENTENCE_MIN)
            .max();
        if let Some(cut) = cut {
            let rest = first[cut..].trim().to_owned();
            pieces[0].truncate(cut);
            pieces.insert(1, rest);
        }
    }
    pieces
}

/// `sentences` without the cap of the first piece.
fn whole_sentences(said: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut piece = String::new();
    let mut chars = said.chars().peekable();
    while let Some(c) = chars.next() {
        let end = c == '\n'
            || (".!?:".contains(c) && chars.peek().is_none_or(|next| next.is_whitespace()));
        if c != '\n' {
            piece.push(c);
        }
        if end && piece.trim().chars().count() >= SENTENCE_MIN {
            pieces.push(piece.trim().to_owned());
            piece.clear();
        } else if c == '\n' {
            piece.push(' ');
        }
    }
    let tail = piece.trim();
    match pieces.last_mut() {
        _ if tail.is_empty() => {}
        Some(last) if tail.chars().count() < SENTENCE_MIN => {
            last.push(' ');
            last.push_str(tail);
        }
        _ => pieces.push(tail.to_owned()),
    }
    pieces
}

/// True for a text that ends no sentence: it does not end with `.`, `?`
/// or `!`, closing quotes and brackets aside, or it ends with an ellipsis.
fn unfinished(text: &str) -> bool {
    let end = text
        .trim_end()
        .trim_end_matches(['"', '\'', ')', ']', '}', '\u{bb}', '\u{201d}', '\u{2019}']);
    !end.ends_with(['.', '?', '!']) || end.ends_with("...")
}

/// The time the helper stamped in ms, which the bot read at `now`, in
/// seconds; none for one that is missing or later than `now`.
fn stamp(ms: Option<f64>, now: f64) -> Option<f64> {
    ms.map(|ms| ms / 1000.0).filter(|at| *at <= now)
}

fn calls_off() -> Error {
    Error::Setting("calls are off: set call.enable".into())
}

/// True for a line of the helper that shows someone in the call beside the
/// owner, the one participant the bot expects.
fn is_crowded(event: &Event) -> bool {
    matches!(event, Event::Participants { count, strangers } if *count > 1 || *strangers > 0)
}

/// True for a failure that may pass: a transient one, or the call service
/// failing in any way.
fn passing(err: &Error) -> bool {
    err.transient() || matches!(err, Error::Tool(_))
}

/// True for a failure that says the homeserver has no such delayed event:
/// it was sent, and the bot's membership ended.
fn lost(err: &Error) -> bool {
    matches!(err, Error::Http { status: 404, .. })
        || err.errcode().as_deref() == Some("M_NOT_FOUND")
}

impl Bot {
    /// True while the bot is in a call.
    #[must_use]
    pub fn in_call(&self) -> bool {
        !self.rtc.joined.is_empty()
    }

    /// True while the bot is in a call in `room`.
    pub(super) fn in_call_in(&self, room: &str) -> bool {
        self.rtc.joined.contains_key(room)
    }

    /// Removes the files of the calls of an earlier run, once a run.
    pub(super) fn start_calls(&mut self) {
        if std::mem::replace(&mut self.rtc.started, true) {
            return;
        }
        for name in ["calls", "play"] {
            let dir = self.deps.files.join(name);
            if let Err(err) = files::remove_dir(&dir) {
                self.log(&format!("error: {}: {err}", dir.display()));
            }
        }
        self.end_earlier_calls();
    }

    /// Ends the calls an earlier run was in when it stopped without
    /// hanging up: sends their delayed leaves now, and posts the answers
    /// they did not say whole. A call the owner is still in is joined
    /// again, as the sync shows it.
    fn end_earlier_calls(&mut self) {
        let calls = std::mem::take(&mut self.state.calls);
        if calls.is_empty() {
            return;
        }
        for call in calls {
            let at = place(call.pane.as_deref(), &call.room);
            if let Some(id) = &call.delay
                && let Err(err) = self.matrix.delayed(id, by(call.user.as_deref()), "send")
                && !lost(&err)
            {
                self.log(&format!("error: {at} call: {err}"));
            }
            let unsaid = call.unsaid.into_iter().map(|answer| Unsaid {
                text: answer.text,
                pane: answer.pane,
                files: Vec::new(),
            });
            self.post_unsaid(&call.room, call.pane.as_deref(), unsaid.collect(), true);
        }
        if let Err(err) = self.save() {
            self.log(&format!("error: state: {err}"));
        }
    }

    /// Hangs up each call, as the bot stops: the answers that a call did
    /// not say whole go to its chat, and its delayed leave is sent now.
    pub fn shutdown(&mut self) {
        let rooms: Vec<String> = self.rtc.joined.keys().cloned().collect();
        for room in rooms {
            self.hang_up(&room, "the bot stops");
        }
        let until = self.now() + LAST_WORDS_WAIT.as_secs_f64();
        loop {
            self.take_heard();
            if self.rtc.orphans.is_empty() || self.now() >= until {
                break;
            }
            (self.deps.sleep)(Duration::from_millis(50));
        }
        for orphan in std::mem::take(&mut self.rtc.orphans) {
            let at = place(orphan.pane.as_deref(), &orphan.room);
            self.log(&format!(
                "{at} call: whisper did not hear the last words in time"
            ));
            self.remove_call_dir(&at, &orphan.dir);
            let chat = self.call_chat(orphan.pane.as_deref());
            if self
                .room(chat.as_ref())
                .is_ok_and(|(r, _)| r == orphan.room)
            {
                let said = "I stopped before I heard the last words you said in the call.";
                self.notice(said, To::chat(chat.as_ref()).quiet());
            }
            self.last_words(orphan);
        }
    }

    /// Keeps in the state what a start after a crash needs of each call:
    /// its delayed leave, and the answers it did not say whole.
    fn save_calls(&mut self) {
        let calls: Vec<state::Call> = self
            .rtc
            .joined
            .iter()
            .map(|(room, joined)| state::Call {
                room: room.clone(),
                user: joined.user.clone(),
                pane: joined.pane.clone(),
                delay: joined.delay.clone(),
                unsaid: joined
                    .unsaid
                    .iter()
                    .map(|unsaid| state::Answer {
                        pane: unsaid.pane.clone(),
                        text: unsaid.text.clone(),
                    })
                    .collect(),
            })
            .collect();
        if calls == self.state.calls {
            return;
        }
        self.state.calls = calls;
        if let Err(err) = self.save() {
            self.log(&format!("error: state: {err}"));
        }
    }

    /// Joins and leaves the owner's calls in the main chat, or in the own
    /// chat of the agent in `pane`, as the sync `resp` shows them. The
    /// first look in a run at a room reads its state too, as a sync does
    /// not repeat a membership that did not change: a call the bot was in
    /// before is joined again, and its membership of one that ended goes.
    pub(super) fn calls(&mut self, resp: &Sync, pane: Option<&str>) -> Result<()> {
        if self.deps.calls.is_none() {
            return Ok(());
        }
        let chat = match pane {
            Some(pane) => match self.state.own_chats.get(pane) {
                Some(chat) => Some(chat.clone()),
                None => return Ok(()),
            },
            None => None,
        };
        let (room, by) = self.room(chat.as_ref())?;
        let me = match &chat {
            Some(chat) => chat.user.clone(),
            None => self.me()?,
        };
        let at = place(pane, &room);
        let mut members = Vec::new();
        if !self.rtc.looked.contains(&room) {
            match self.matrix.room_state(&room, by) {
                Ok(state) => {
                    self.rtc.looked.insert(room.clone());
                    members.extend(state.iter().filter_map(CallMember::parse));
                }
                Err(err) => self.log(&format!("error: {at} call state: {err}")),
            }
        }
        let key = state_key(&me, DEVICE);
        let now = self.now();
        let stale = members
            .iter()
            .any(|m| m.sender == me && m.state_key == key && m.active(now));
        members.extend(resp.call_members(&room));
        let mine = members
            .iter()
            .rfind(|m| m.sender == me && m.state_key == key);
        if mine.is_some_and(|m| !m.active(now)) && self.rtc.joined.contains_key(&room) {
            self.put_back(&room, false);
        }
        for member in members {
            if member.sender == me {
                continue;
            }
            if member.sender != self.deps.owner {
                if self.rtc.others.insert(room.clone()) {
                    self.log(&format!("{at} call of someone else ignored"));
                }
                continue;
            }
            self.owner_call(&room, pane, &me, &member);
        }
        if stale && !self.rtc.joined.contains_key(&room) {
            match self.matrix.call_member(&room, by, &key, &json!({}), None) {
                Ok(_) => self.log(&format!(
                    "{at} call: the bot's membership of an earlier run ended"
                )),
                Err(err) => self.log(&format!("error: {at} call: {err}")),
            }
        }
        Ok(())
    }

    /// Follows a membership of the owner: joins the call it starts, leaves
    /// the call it ends.
    fn owner_call(&mut self, room: &str, pane: Option<&str>, me: &str, member: &CallMember) {
        let key = (
            room.to_owned(),
            member.state_key.clone(),
            member.created.to_bits(),
        );
        let ours = self
            .rtc
            .joined
            .get(room)
            .is_some_and(|j| j.owner_key == member.state_key);
        if !member.active(self.now()) {
            self.rtc
                .refused
                .retain(|(r, k, _)| !(r == room && *k == member.state_key));
            if self
                .rtc
                .waiting
                .get(room)
                .is_some_and(|w| w.member.state_key == member.state_key)
            {
                self.stop_waiting(room);
            }
            if ours {
                let why = if member.content.is_some() {
                    OWNER_EXPIRED.log
                } else {
                    "the owner left"
                };
                self.owner_ended(room, why);
            }
            return;
        }
        if let Some(joined) = self.rtc.joined.get_mut(room).filter(|_| ours) {
            joined.owner_ends = member.ends;
            return;
        }
        let application = member
            .content
            .as_ref()
            .and_then(|c| c["application"].as_str());
        if self.rtc.joined.contains_key(room)
            || self.rtc.refused.contains(&key)
            || application != Some("m.call")
        {
            return;
        }
        let waiting = Waiting {
            pane: pane.map(str::to_owned),
            me: me.to_owned(),
            member: member.clone(),
        };
        self.rtc.waiting.insert(room.to_owned(), waiting);
        self.try_join(room);
    }

    /// The own chat of the agent in `pane`; none for the main chat, and
    /// for a pane without one.
    fn call_chat(&self, pane: Option<&str>) -> Option<Chat> {
        pane.and_then(|p| self.state.own_chats.get(p)).cloned()
    }

    /// Joins the call in `room` that waits, unless it failed lately: after
    /// a passing failure it waits as `retry` waits, `JOIN_MAX` at most, and
    /// the first says so in the chat; another failure refuses the owner's
    /// membership.
    fn try_join(&mut self, room: &str) {
        let Some(Waiting { pane, me, member }) = self.rtc.waiting.get(room).cloned() else {
            return;
        };
        let label = join_label(pane.as_deref(), room);
        let chat = self.call_chat(pane.as_deref());
        if !member.active(self.now()) || pane.is_some() && chat.is_none() {
            self.stop_waiting(room);
            return;
        }
        if self.rtc.joined.contains_key(room) || self.waits(&label, JOIN_MAX) {
            return;
        }
        match self.join_call(room, chat.as_ref(), pane.as_deref(), &me, &member) {
            Err(err) if passing(&err) => self.join_later(room, err),
            Err(err) => {
                let created = member.created.to_bits();
                self.rtc
                    .refused
                    .insert((room.to_owned(), member.state_key, created));
                self.failed("join the call", &err, To::chat(chat.as_ref()));
                self.stop_waiting(room);
            }
            // The join waits for the helper's `joined` line
            Ok(()) => {}
        }
    }

    /// Joins the call in `room` that waits later, after `err`, a failure
    /// that may pass: `record` keeps it, logs it and sets the wait, and the
    /// first says so in the chat.
    fn join_later(&mut self, room: &str, err: Error) {
        let Some(pane) = self.rtc.waiting.get(room).map(|w| w.pane.clone()) else {
            return;
        };
        let label = join_label(pane.as_deref(), room);
        let said =
            format!("Could not join the call yet: {err}. I try again while you are in the call.");
        let first = !self.retries.contains_key(&label);
        self.record(&label, self.now(), Err(err));
        if first {
            let chat = self.call_chat(pane.as_deref());
            self.notice(&said, To::chat(chat.as_ref()));
        }
    }

    /// Why the helper of the call in `room`, which did not join the room
    /// yet, will not at `now`: it wrote an error or exited, or `JOIN_WAIT`
    /// passed.
    fn join_failed(&mut self, room: &str, now: f64) -> Option<String> {
        let joined = self.rtc.joined.get_mut(room)?;
        if joined.ready {
            return None;
        }
        if let Some(error) = joined.error.clone() {
            return Some(error);
        }
        if !joined.helper.running() {
            return Some("the helper exited".into());
        }
        due(now, joined.started, JOIN_WAIT).then(|| {
            format!(
                "the helper did not join the room in {} s",
                JOIN_WAIT.as_secs()
            )
        })
    }

    /// The helper of the call in `room` joined the room: the bot is in the
    /// call, and says what works in it.
    fn call_joined(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if std::mem::replace(&mut joined.ready, true) {
            return;
        }
        let (pane, respawned) = (joined.pane.clone(), joined.respawned);
        self.stop_waiting(room);
        self.log(&format!("{} call joined", place(pane.as_deref(), room)));
        if respawned {
            return;
        }
        let hears = self.deps.hear.is_some();
        let voiced = self.deps.voice.is_some();
        let (hear_ready, voice_ready) = ((self.deps.hear_ready)(), (self.deps.speak_ready)());
        let said = match (hears, hear_ready, voiced, voice_ready) {
            (false, ..) => "Joined the call, but I cannot hear you: set transcribe.enable.",
            (true, false, true, false) => {
                "Joined the call, but I cannot hear you yet: the model is still downloading. \
                 The voice is not ready yet either."
            }
            (true, false, ..) => {
                "Joined the call, but I cannot hear you yet: the model is still downloading."
            }
            (true, true, false, _) => "Joined the call: I hear you; answers come as text only.",
            (true, true, true, false) => {
                "Joined the call: I hear you, but the voice is not ready yet; answers come as \
                 text until it is."
            }
            (true, true, true, true) => "Joined the call: I hear you and say each answer.",
        };
        let said = if hears && hear_ready && voiced && voice_ready {
            format!("{said} {CHECK_OUTPUT}")
        } else {
            said.to_owned()
        };
        let keyword = self.keyword_greeting(pane.as_deref());
        let said = match &keyword {
            Some((chat, _)) => format!("{said} {chat}"),
            None => said,
        };
        let ready = hear_ready && (!voiced || voice_ready);
        let chat = self.call_chat(pane.as_deref());
        let to = To::chat(chat.as_ref());
        self.notice(&said, if ready || !hears { to.quiet() } else { to });
        let name = match &pane {
            Some(pane) => self.known_name(pane),
            None => self.attached(&self.listed).map(|a| a.name.clone()),
        };
        let greeting = match (name, keyword) {
            (Some(name), Some((_, call))) => format!("Hello. You talk to {name}. {call}"),
            (Some(name), None) => format!("Hello. You talk to {name}."),
            (None, Some((_, call))) => format!("{} {call}", self.no_agent_line()),
            (None, None) => self.no_agent_line().to_owned(),
        };
        self.call_line(chat.as_ref(), &greeting);
        self.join_turn(pane.as_deref(), chat.as_ref());
    }

    /// The turn under way of the agent of the call in the own chat of the
    /// agent in `pane`, or in the main chat, `chat`, that came from that
    /// chat: the call says its answer, unless it is a slash command. A
    /// choice that the agent waits on is read out, and the call says the
    /// answer after it.
    fn join_turn(&mut self, pane: Option<&str>, chat: Option<&Chat>) {
        let agent = match pane {
            Some(pane) => self.listed.iter().find(|a| a.pane_id == pane).cloned(),
            None => self.attached(&self.listed).cloned(),
        };
        let Some(a) = agent else {
            return;
        };
        if let Some(waiting) = self.state.pending.get_mut(&a.pane_id)
            && waiting.call == InCall::No
            && !waiting.origin.slash
            && waiting.origin.own == pane.is_some()
        {
            waiting.call = InCall::Aloud;
            if let Err(err) = self.save() {
                self.log(&format!("error: state: {err}"));
            }
        }
        if !self.state.asked.contains_key(&a.pane_id) || !self.bot_turn(&a.pane_id) {
            return;
        }
        let stopped = self.choice_turns.entry(a.pane_id.clone()).or_default();
        if stopped.0 == InCall::No {
            stopped.0 = InCall::Aloud;
        }
        if let Err(err) = self.read_out(&a, chat) {
            self.log(&format!("error: {}: {err}", a.pane_id));
        }
    }

    /// Joins the call in `room` no more, until the owner's membership shows
    /// again.
    fn stop_waiting(&mut self, room: &str) {
        if let Some(w) = self.rtc.waiting.remove(room) {
            self.retries
                .shift_remove(&join_label(w.pane.as_deref(), room));
        }
    }

    /// The authorization service of the media server that the owner's
    /// membership names, when it is the one set.
    fn service(&self, content: &Value) -> Result<String> {
        let named = content["foci_preferred"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|focus| focus["type"] == "livekit")
            .and_then(|focus| focus["livekit_service_url"].as_str())
            .map(|url| url.trim_end_matches('/'))
            .ok_or_else(|| Error::Refused("the call names no LiveKit service".into()))?;
        let set = &self.deps.calls.as_ref().ok_or_else(calls_off)?.service;
        if named != set.trim_end_matches('/') {
            return Err(Error::Refused(format!(
                "its service {named} is not call.livekitServiceUrl"
            )));
        }
        Ok(named.to_owned())
    }

    /// Joins the call of the owner's membership `owner` as `me`: a token of
    /// the service, a delayed leave, the bot's membership, then the helper.
    fn join_call(
        &mut self,
        room: &str,
        chat: Option<&Chat>,
        pane: Option<&str>,
        me: &str,
        owner: &CallMember,
    ) -> Result<()> {
        let content = owner.content.clone().unwrap_or_default();
        let by = by(chat.map(|c| c.user.as_str()));
        // Each join has a directory of its own: the words of a call that
        // ended may still wait for whisper in the last one
        self.rtc.joins += 1;
        let name = format!("{}-{}", &sha256_hex(room.as_bytes())[..16], self.rtc.joins);
        let dir = self.deps.files.join("calls").join(name);
        let start = self.helper_join((room, pane), by, me, &content, dir.clone())?;
        files::private_dir(&dir)?;
        let key = state_key(me, DEVICE);
        let delay = self.delayed_leave(room, by, &key)?;
        let mut mine = content;
        mine["device_id"] = json!(DEVICE);
        mine["membershipID"] = json!(format!("{me}:{DEVICE}"));
        mine["expires"] = json!(CALL_EXPIRES.as_millis());
        if let Some(fields) = mine.as_object_mut() {
            fields.remove("created_ts");
        }
        let joined = self
            .matrix
            .call_member(room, by, &key, &mine, None)
            .and_then(|_| (self.deps.calls.as_ref().ok_or_else(calls_off)?.start)(&start));
        let helper = match joined {
            Ok(helper) => helper,
            Err(err) => {
                self.end_membership(room, by, &key, delay.as_deref());
                let _ = fs::remove_dir(&dir);
                return Err(err);
            }
        };
        let now = self.now();
        let agent = pane
            .map(str::to_owned)
            .or_else(|| self.attached(&self.listed).map(|a| a.pane_id.clone()));
        self.rtc.joined.insert(
            room.to_owned(),
            Joined {
                pane: pane.map(str::to_owned),
                user: chat.map(|c| c.user.clone()),
                me: me.to_owned(),
                owner_key: owner.state_key.clone(),
                owner_created: owner.created,
                owner_ends: owner.ends,
                keeper: self.keeper(delay.as_deref(), chat.map(|c| c.user.as_str())),
                delay,
                membership: mine,
                since: now,
                renewed: now,
                helper,
                started: now,
                ready: false,
                error: None,
                last_error: None,
                down: None,
                respawned: false,
                dir,
                saying: Vec::new(),
                unmade: Vec::new(),
                echo: (0.0, Vec::new()),
                unread: Vec::new(),
                written: 0,
                alone: None,
                logged: BTreeSet::new(),
                told: BTreeSet::new(),
                kept: None,
                speaking: None,
                rising: None,
                end_lag: UTTERANCE_END.as_secs_f64(),
                max_lag: UTTERANCE_MAX.as_secs_f64(),
                hearing: Times::default(),
                turn: None,
                unsaid: Vec::new(),
                held: Vec::new(),
                over: Over::No,
                texts: 0,
                echoed: Vec::new(),
                muted: None,
                later: Vec::new(),
                heard_to: None,
                cut: None,
                ending: None,
                hearing_now: VecDeque::new(),
                unheard: false,
                music: None,
                music_until: 0.0,
                music_of: None,
                window: listen::Window {
                    agent,
                    ..listen::Window::default()
                },
                playing: None,
                played: Vec::new(),
            },
        );
        Ok(())
    }

    /// The join line of a helper for the call in `room`, in the own chat of
    /// the agent in `pane` or in the main chat, that `content`, a
    /// membership, names, for `me` as `by`: a token of the call's service
    /// for the media server, `dir`, the directory of the call's audio, and
    /// the mode with the keyword of the call's agent.
    fn helper_join(
        &mut self,
        (room, pane): (&str, Option<&str>),
        by: As,
        me: &str,
        content: &Value,
        dir: PathBuf,
    ) -> Result<Join> {
        let keyword = self.keyword_tokens(pane);
        let service = self.service(content)?;
        let token = self.matrix.openid(me, by)?;
        let ask = json!({"room": room, "openid_token": token, "device_id": DEVICE});
        let calls = self.deps.calls.as_ref().ok_or_else(calls_off)?;
        let sfu = (calls.post)(&format!("{service}/sfu/get"), &ask)?;
        let (Some(url), Some(jwt)) = (sfu["url"].as_str(), sfu["jwt"].as_str()) else {
            return Err(Error::Tool("the call service gave no url and jwt".into()));
        };
        if !crate::app::safe_media_url(url) {
            return Err(Error::Refused(format!(
                "the call service named the media server {url}, which is not wss://, and not on \
                 this host"
            )));
        }
        Ok(Join {
            url: url.to_owned(),
            token: jwt.to_owned(),
            owner: format!("{}:", self.deps.owner),
            dir,
            echo_coupling: calls.echo_coupling,
            listen: self.call_mode(),
            keyword,
            keyword_model: calls.keyword_model.clone(),
            keyword_threshold: calls.keyword_threshold,
            follow_ms: u64::try_from(calls.follow_up.as_millis()).unwrap_or(u64::MAX),
            hush_ms: u64::try_from(calls.hush.as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// The helper of the call in `room` left or exited, as `why` says, at
    /// `now`; true while the bot starts a new one. The first time in a call
    /// while the owner is in it, the bot starts it `RESPAWN_AFTER` later.
    fn helper_down(&mut self, room: &str, why: Why, now: f64) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        if joined.respawned || !joined.ready || now >= joined.owner_ends {
            return false;
        }
        let at = place(joined.pane.as_deref(), room);
        let Some(down) = joined.down else {
            joined.helper.stop();
            joined.down = Some(now);
            joined.speaking = None;
            self.helper_gone(room);
            self.log(&format!("{at} call: {}; it starts again", why.log));
            return true;
        };
        if !due(now, down, RESPAWN_AFTER) {
            return true;
        }
        let (user, me, content, dir, pane) = (
            joined.user.clone(),
            joined.me.clone(),
            joined.membership.clone(),
            joined.dir.clone(),
            joined.pane.clone(),
        );
        let started = self
            .helper_join(
                (room, pane.as_deref()),
                by(user.as_deref()),
                &me,
                &content,
                dir,
            )
            .and_then(|start| (self.deps.calls.as_ref().ok_or_else(calls_off)?.start)(&start));
        let helper = match started {
            Ok(helper) => helper,
            Err(err) => {
                self.log(&format!("error: {at} call: {err}"));
                return false;
            }
        };
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        joined.helper = helper;
        (joined.started, joined.ready, joined.error) = (now, false, None);
        joined.last_error = None;
        (joined.down, joined.respawned, joined.unheard) = (None, true, false);
        joined.unread.clear();
        true
    }

    /// Whether the owner hears the call in `room`, as its helper says.
    /// When he stops, the answers it did not say whole go to the chat, to
    /// notify, and it says them on.
    fn hears(&mut self, room: &str, hears: bool) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let was = std::mem::replace(&mut joined.unheard, !hears);
        if hears || was || joined.unsaid.is_empty() {
            return;
        }
        let unsaid = std::mem::take(&mut joined.unsaid);
        let pane = joined.pane.clone();
        self.unheard_hint(room);
        self.post_unsaid(room, pane.as_deref(), unsaid, false);
        self.save_calls();
    }

    /// Says in the chat of the call in `room`, once a call, that the owner
    /// may not hear it.
    fn unheard_hint(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if !joined.told.insert("unheard") {
            return;
        }
        let pane = joined.pane.clone();
        let chat = self.call_chat(pane.as_deref());
        let here = std::mem::replace(&mut self.here, Here::Main);
        self.notice(UNHEARD, To::chat(chat.as_ref()));
        self.here = here;
    }

    /// The helper of the call in `room` stopped: what it was to say goes,
    /// and so does the music; the answers it did not say whole go to the
    /// chat, and nothing waits for what the owner says over it.
    fn helper_gone(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let gone = std::mem::take(&mut joined.saying);
        let unsaid = std::mem::take(&mut joined.unsaid);
        joined.held.clear();
        joined.window.asked.clear();
        joined.over = Over::No;
        (joined.heard_to, joined.cut, joined.muted) = (None, None, None);
        let pane = joined.pane.clone();
        self.music_lost(room);
        self.remove_made(&gone);
        self.post_unsaid(room, pane.as_deref(), unsaid, false);
        self.save_calls();
    }

    /// Schedules the leave of the membership `key`, which the homeserver
    /// sends unless the bot puts it off; its id. A homeserver without
    /// delayed events is logged once, and gets none.
    fn delayed_leave(&mut self, room: &str, by: As, key: &str) -> Result<Option<String>> {
        if self.rtc.no_delays {
            return Ok(None);
        }
        match self
            .matrix
            .call_member(room, by, key, &json!({}), Some(LEAVE_DELAY))
        {
            Ok(resp) => {
                if let Some(id) = resp.get("delay_id").and_then(Value::as_str) {
                    return Ok(Some(id.to_owned()));
                }
            }
            Err(err) if !unrecognized(&err) => return Err(err),
            Err(_) => {}
        }
        self.rtc.no_delays = true;
        self.log(
            "call: the homeserver has no delayed events; the bot's membership outlasts a crash",
        );
        Ok(None)
    }

    /// Ends the membership `key`: sends its delayed leave now, else puts
    /// it empty.
    fn end_membership(&mut self, room: &str, by: As, key: &str, delay: Option<&str>) {
        let sent = delay.is_some_and(|id| self.matrix.delayed(id, by, "send").is_ok());
        if !sent && let Err(err) = self.matrix.call_member(room, by, key, &json!({}), None) {
            self.log(&format!("error: call: {err}"));
        }
    }

    /// Leaves the call in `room`, if the bot is in one: stops the helper
    /// and ends the membership. The answers it did not say whole go to the
    /// chat.
    pub(super) fn hang_up(&mut self, room: &str, why: &str) {
        self.leave_room(room, why, false);
    }

    /// `hang_up`. What the owner said, kept or still heard, goes to the
    /// agent once heard when `deliver`, else to the chat as not sent; until
    /// whisper heard it, the directory of the call stays.
    fn leave_room(&mut self, room: &str, why: &str, deliver: bool) {
        let Some(mut joined) = self.rtc.joined.remove(room) else {
            return;
        };
        joined.keeper = None;
        self.stop_making(&joined.saying);
        joined.helper.stop();
        joined.pull();
        for (_, event) in std::mem::take(&mut joined.unread) {
            if let Some(Event::Said { path }) = event {
                joined.played(&path);
            }
        }
        let unsaid = std::mem::take(&mut joined.unsaid);
        joined.later.clear();
        let kept = joined.kept.take();
        let key = state_key(&joined.me, DEVICE);
        self.end_membership(room, joined.by(), &key, joined.delay.as_deref());
        let at = place(joined.pane.as_deref(), room);
        let hearing = std::mem::take(&mut joined.hearing_now);
        if hearing.is_empty() {
            self.remove_call_dir(&at, &joined.dir);
        }
        self.log(&format!("{at} call left: {why}"));
        self.post_unsaid(room, joined.pane.as_deref(), unsaid, true);
        let over_music = hearing
            .iter()
            .filter(|u| music::music_heard(&joined, started(u.ms, u.end)))
            .map(|u| u.job)
            .collect();
        let orphan = Orphan {
            room: room.to_owned(),
            pane: joined.pane.clone(),
            kept,
            hearing,
            over_music,
            music_of: joined.music_of.clone(),
            keyword: self.call_keyword(joined.pane.as_deref()),
            wake: joined.window.wake,
            dir: joined.dir.clone(),
            deliver,
            outputs: joined.outputs(),
        };
        if orphan.hearing.is_empty() {
            self.last_words(orphan);
        } else {
            self.rtc.orphans.push(orphan);
        }
        self.save_calls();
    }

    /// Each span in which the bot played in a call, as [`Joined::outputs`]
    /// says, of all calls and of those that ended while whisper hears
    /// them: the mode is for all calls, and one call may hear another.
    pub(super) fn outputs(&self) -> Vec<(f64, f64)> {
        self.spans().into_iter().map(|(a, b, _)| (a, b)).collect()
    }

    /// As `outputs`, with whether each played to its end.
    pub(super) fn spans(&self) -> Vec<(f64, f64, bool)> {
        let ended = self
            .rtc
            .orphans
            .iter()
            .flat_map(|o| o.outputs.iter().map(|&(a, b)| (a, b, true)));
        self.rtc
            .joined
            .values()
            .flat_map(Joined::spans)
            .chain(ended)
            .collect()
    }

    /// Removes the directory `dir` of the call at `at`; a failure is logged.
    fn remove_call_dir(&self, at: &str, dir: &Path) {
        if let Err(err) = files::remove_dir(dir) {
            self.log(&format!("error: {at} call: {}: {err}", dir.display()));
        }
    }

    /// What the owner said in a call that ended, once whisper heard all of
    /// it: it goes to the agent, or to the chat as not sent. It goes as it
    /// would in the call: what the music may have said, and a spoken open
    /// without the keyword, go to the chat as not sent, and an end phrase
    /// in keyword mode goes nowhere.
    fn last_words(&mut self, orphan: Orphan) {
        let Some(kept) = orphan.kept else {
            return;
        };
        let (room, pane) = (orphan.room.as_str(), orphan.pane.as_deref());
        let text = kept.heard.text.as_str();
        if self.call_mode() == Listen::Keyword && end_phrase(text) {
            self.log(&format!("{} call heard the end", place(pane, room)));
            return;
        }
        if !orphan.deliver {
            self.post_unheard(room, pane, text, "Not sent: the call ended.");
            return;
        }
        let agent = orphan
            .pane
            .clone()
            .or_else(|| self.attached(&self.listed).map(|a| a.pane_id.clone()));
        if self.music_refuses(&kept, orphan.music_of.as_deref(), agent.as_deref()) {
            self.log(&format!("{} call heard over the music", place(pane, room)));
            self.post_unheard(room, pane, text, music::OVER_MUSIC);
        } else {
            let mut outputs = self.outputs();
            outputs.extend(&orphan.outputs);
            if !self.open_refused(pane, &kept, &outputs) {
                self.deliver_heard(&kept.heard, pane);
            }
        }
    }

    /// whisper heard `utterance` of a call that ended, as `transcript`
    /// says: its text joins what the bot kept of that call, and once
    /// whisper heard the last of them, it goes as `last_words` says. False
    /// for an utterance of no such call.
    fn heard_late(&mut self, job: u64, (mut heard, _): Transcript) -> bool {
        let found = self.rtc.orphans.iter_mut().enumerate().find_map(|(i, o)| {
            let at = o.hearing.iter().position(|u| u.job == job)?;
            Some((i, o.hearing.remove(at)?))
        });
        let Some((i, utterance)) = found else {
            return false;
        };
        if let Err(err) = files::remove(&utterance.path) {
            self.log(&format!("error: {}: {err}", utterance.path.display()));
        }
        let orphan = &mut self.rtc.orphans[i];
        let over_music = orphan.over_music.contains(&utterance.job);
        let woke = orphan.wake == Some(utterance.job);
        let keyed = listen::strip_heard(&mut heard, orphan.keyword.as_deref(), woke);
        match heard {
            Ok((heard, _)) if no_words(&heard.text) || filler(&heard.text, over_music) => {}
            Ok((heard, _)) => {
                let first = orphan.kept.is_none();
                let mut kept = Kept::add(orphan.kept.take(), &heard, utterance.ms, utterance.end);
                kept.over_music |= over_music;
                kept.keyed |= first && keyed;
                orphan.kept = Some(kept);
            }
            Err(err) => self.log(&format!("error: {err}")),
        }
        if self.rtc.orphans[i].hearing.is_empty() {
            let orphan = self.rtc.orphans.remove(i);
            let at = place(orphan.pane.as_deref(), &orphan.room);
            self.remove_call_dir(&at, &orphan.dir);
            self.last_words(orphan);
        }
        true
    }

    /// Posts in the main timeline the answers of the call in `room` that
    /// it did not say whole, while the chat of the call, the own chat of
    /// the agent in `pane` or the main chat, is in `room`; `quiet` as
    /// notices.
    fn post_unsaid(&mut self, room: &str, pane: Option<&str>, unsaid: Vec<Unsaid>, quiet: bool) {
        let chat = self.call_chat(pane);
        if unsaid.is_empty() || !self.room(chat.as_ref()).is_ok_and(|(r, _)| r == room) {
            return;
        }
        let here = std::mem::replace(&mut self.here, Here::Main);
        for unsaid in unsaid {
            let to = To::chat(chat.as_ref()).pane(&unsaid.pane);
            self.notice(&unsaid.text, if quiet { to.quiet() } else { to });
        }
        self.here = here;
    }

    /// Posts quietly in the main timeline `text`, what the owner said in
    /// the call in `room` that did not go to the agent before the call
    /// ended, then `why`, while the chat of the call is in `room`.
    fn post_unheard(&mut self, room: &str, pane: Option<&str>, text: &str, why: &str) {
        let chat = self.call_chat(pane);
        if !self.room(chat.as_ref()).is_ok_and(|(r, _)| r == room) {
            return;
        }
        let here = std::mem::replace(&mut self.here, Here::Main);
        let posted = self
            .echo(text, None, chat.as_ref(), true)
            .and_then(|_| self.say(why, To::chat(chat.as_ref()).quiet()));
        if let Err(err) = posted {
            self.log(&format!("error: notice: {err}"));
        }
        self.here = here;
    }

    /// Leaves the call in `room` that the owner ended, as `hang_up` does.
    /// What the bot kept of what he said, and what whisper still hears,
    /// goes to the agent: he finished speaking.
    fn owner_ended(&mut self, room: &str, why: &str) {
        self.leave_room(room, why, true);
    }

    /// Leaves the call in `room`, whose chat ended: says so in the call,
    /// then hangs up.
    pub(super) fn chat_ended(&mut self, room: &str) {
        self.leave_call(room, CHAT_ENDED);
    }

    /// Leaves the call in `room` as `hang_up` does. When the owner is to
    /// know why, the bot says it in the call, then in its chat, and does
    /// not join the owner's membership again: a new call is joined.
    fn leave_call(&mut self, room: &str, why: Why) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let Some(told) = why.said else {
            self.hang_up(room, why.log);
            return;
        };
        let (pane, owner_key) = (joined.pane.clone(), joined.owner_key.clone());
        let created = joined.owner_created.to_bits();
        if why == CROWDED
            && let Some(joined) = self.rtc.joined.get_mut(room)
        {
            joined.kept = None;
            let hearing: Vec<u64> = std::mem::take(&mut joined.hearing_now)
                .into_iter()
                .map(|u| u.job)
                .collect();
            if let Some(hear) = self.deps.hear.as_mut().filter(|_| !hearing.is_empty()) {
                hear.drop_jobs(&hearing);
            }
        }
        let chat = self.call_chat(pane.as_deref());
        let said = format!("I left the call: {told}");
        if why != CROWDED {
            self.say_last(room, &said);
        }
        let error = joined_error(self.rtc.joined.get(room), why);
        let said = match error {
            Some(error) => format!(
                "I left the call: {} ({error}).{}",
                told.split_once('.').map_or(told, |(cause, _)| cause),
                told.split_once('.').map_or("", |(_, rest)| rest)
            ),
            None => said,
        };
        self.rtc
            .refused
            .insert((room.to_owned(), owner_key, created));
        self.hang_up(room, why.log);
        if why != CHAT_ENDED && (pane.is_none() || chat.is_some()) {
            self.notice(&said, To::chat(chat.as_ref()));
        }
    }

    /// Says `text` in the call in `room` while its helper runs and the bot
    /// has a voice, and waits until the helper said it, or its length and
    /// `LAST_LINE_MARGIN` passed: the tick waits for a few seconds. A
    /// failure is logged.
    fn say_last(&mut self, room: &str, text: &str) {
        let running = self
            .rtc
            .joined
            .get_mut(room)
            .is_some_and(|j| j.helper.running());
        let Some(speak) = self.deps.speak.as_ref().filter(|_| running) else {
            return;
        };
        let spoken = speak(&speech(text).said, Audio::Wav);
        let (file, ms) = match spoken.and_then(|(wav, ms)| Ok((self.write_say(room, &wav)?, ms))) {
            Ok(written) => written,
            Err(err) => {
                let at = self.call_at(room);
                self.log(&format!("error: {at} call say: {err}"));
                return;
            }
        };
        self.tell_helper(room, &Command::Cue(Tone::Notice));
        if !self.tell_helper(room, &Command::Say(file.clone())) {
            return;
        }
        let wait = Duration::from_millis(ms) + LAST_LINE_MARGIN;
        let deadline = self.now() + wait.as_secs_f64();
        let said = Event::Said { path: file };
        while self.now() < deadline {
            let Some(joined) = self.rtc.joined.get_mut(room) else {
                return;
            };
            if !joined.helper.running() {
                return;
            }
            joined.pull();
            if joined.wrote(&said) {
                return;
            }
            (self.deps.sleep)(Duration::from_millis(20));
        }
    }

    /// Tries again the joins that wait; acts on what the voice made, on
    /// what whisper heard, and on what the helpers wrote; leaves each call
    /// whose chat ended, whose helper left or exited, or whose owner's
    /// membership expired; puts off the delayed leaves that are due, and
    /// renews the memberships that are.
    pub(super) fn keep_calls(&mut self) {
        let waiting: Vec<String> = self.rtc.waiting.keys().cloned().collect();
        for room in waiting {
            self.try_join(&room);
        }
        self.take_made();
        self.take_heard();
        self.take_music();
        let rooms: Vec<String> = self.rtc.joined.keys().cloned().collect();
        for room in rooms {
            let read = self.now();
            let mut leave = self.helper_lines(&room, read);
            // whisper may have taken a while: what came meanwhile counts,
            // and so does the time
            let now = self.now();
            if now > read {
                leave = leave.or(self.helper_lines(&room, now));
            }
            if let Some(why) = self.join_failed(&room, now) {
                if self.rtc.joined.get(&room).is_some_and(|j| j.respawned) {
                    self.leave_call(&room, HELPER_EXITED);
                } else {
                    self.hang_up(&room, &format!("the join failed: {why}"));
                    self.join_later(&room, Error::Tool(why));
                }
                continue;
            }
            match self.call_over(&room, now, leave) {
                Some(why) if why == OWNER_EXPIRED => self.owner_ended(&room, why.log),
                Some(why)
                    if [HELPER_LEFT, HELPER_EXITED].contains(&why)
                        && self.helper_down(&room, why, now) => {}
                Some(why) => self.leave_call(&room, why),
                None => {
                    self.music_follows_the_call();
                    self.keyword_follows_the_agent(false);
                    self.speech_lost(&room, now);
                    self.say_held(&room);
                    self.deliver_kept(&room, now);
                    self.say_later(&room);
                }
            }
            self.kept_alive(&room);
            let Some(joined) = self.rtc.joined.get(&room) else {
                continue;
            };
            let at = place(joined.pane.as_deref(), &room);
            if due(now, joined.renewed, RENEW_AFTER)
                && let Err(err) = self.renew(&room, now)
            {
                self.log(&format!("error: {at} call: {err}"));
            }
        }
        self.save_calls();
    }

    /// Renews the bot's membership of the call in `room` at `now`, as
    /// matrix-js-sdk does: the same `created_ts`, and an `expires` that
    /// ends it `CALL_EXPIRES` from now. The homeserver drops a state event
    /// that is the same as the one before, which renews nothing.
    fn renew(&mut self, room: &str, now: f64) -> Result<()> {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return Ok(());
        };
        let span = |secs: f64| Duration::try_from_secs_f64(secs).unwrap_or_default();
        joined.membership["created_ts"] = json!(span(joined.since).as_millis());
        joined.membership["expires"] = json!((span(now - joined.since) + CALL_EXPIRES).as_millis());
        self.put_membership(room, false)
    }

    /// What puts off the delayed leave `delay` of the membership of `user`
    /// of an own chat, of the bot's for none, every `RESTART_EVERY`.
    fn keeper(&self, delay: Option<&str>, user: Option<&str>) -> Option<Box<dyn Keepalive>> {
        let keep = &self.deps.calls.as_ref()?.keep;
        delay.map(|id| keep(id, user))
    }

    /// Acts on the failures to put off the delayed leave of the call in
    /// `room`: when the homeserver already sent it, the bot puts its
    /// membership back; another failure is logged.
    fn kept_alive(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let failures = joined
            .keeper
            .as_mut()
            .map(|keeper| keeper.failures())
            .unwrap_or_default();
        let at = place(joined.pane.as_deref(), room);
        for err in failures {
            if lost(&err) {
                self.put_back(room, true);
                return;
            }
            self.log(&format!("error: {at} call: {err}"));
        }
    }

    /// Puts back the bot's membership of the call in `room`, which ended;
    /// with a new delayed leave when the bot's was sent. A failure leaves
    /// the call.
    fn put_back(&mut self, room: &str, sent: bool) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let at = place(joined.pane.as_deref(), room);
        match self.put_membership(room, sent) {
            Ok(()) => self.log(&format!("{at} call: {}; put back", LOST.log)),
            Err(err) => {
                self.log(&format!("error: {at} call: {err}"));
                self.leave_call(room, LOST);
            }
        }
    }

    /// Puts the bot's membership in the call in `room` again, which renews
    /// it; one that was `lost` gets a new delayed leave first.
    fn put_membership(&mut self, room: &str, lost: bool) -> Result<()> {
        let Some(joined) = self.rtc.joined.get(room) else {
            return Ok(());
        };
        let (user, mine) = (joined.user.clone(), joined.membership.clone());
        let key = state_key(&joined.me, DEVICE);
        let by = by(user.as_deref());
        if lost {
            let delay = self.delayed_leave(room, by, &key)?;
            let keeper = self.keeper(delay.as_deref(), user.as_deref());
            if let Some(joined) = self.rtc.joined.get_mut(room) {
                (joined.delay, joined.keeper) = (delay, keeper);
            }
        }
        self.matrix.call_member(room, by, &key, &mine, None)?;
        let now = self.now();
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.renewed = now;
        }
        Ok(())
    }

    /// Acts on the lines the helper of the call in `room` wrote since the
    /// last look, at `now`: what it heard and said, and who else is in the
    /// call; the others are logged. Why the bot is to leave: the helper
    /// left, or someone beside the owner is in the call, and then what it
    /// heard is dropped.
    fn helper_lines(&mut self, room: &str, now: f64) -> Option<Why> {
        let joined = self.rtc.joined.get_mut(room)?;
        joined.play_seen(now);
        joined.pull();
        let lines = std::mem::take(&mut joined.unread);
        let at = place(joined.pane.as_deref(), room);
        let mut counts = lines.iter().filter_map(|(_, event)| match event {
            Some(Event::Participants { count, .. }) => Some(*count),
            _ => None,
        });
        let crowded = lines
            .iter()
            .any(|(_, event)| event.as_ref().is_some_and(is_crowded));
        if let Some(n) = counts.next_back() {
            joined.alone = (n == 0).then(|| joined.alone.unwrap_or(now));
        }
        let mut leave = crowded.then_some(CROWDED);
        for (line, event) in lines {
            match event {
                Some(Event::Heard { .. }) if crowded => {}
                Some(heard @ Event::Heard { .. }) => self.heard(room, heard, now),
                Some(Event::Speaking) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        (joined.speaking, joined.rising) = (Some(now), None);
                    }
                }
                Some(event @ (Event::Rising | Event::Fizzled)) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.rising = (event == Event::Rising).then_some(now);
                    }
                }
                Some(Event::Said { path }) => self.said(room, &path),
                Some(event @ (Event::Listening | Event::NotListening)) => {
                    self.log(&format!("{at} call helper: {line}"));
                    self.hears(room, event == Event::Listening);
                }
                Some(Event::Failed { path }) => {
                    self.log(&format!("{at} call helper: {line}"));
                    self.not_said(room, &path);
                }
                Some(event @ (Event::MusicEnded { .. } | Event::MusicFailed { .. })) => {
                    self.music_over(room, &event);
                }
                Some(Event::BargeIn) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room)
                        && joined.over == Over::No
                    {
                        joined.over = Over::Ducked;
                    }
                    self.log(&format!("{at} call barge-in"));
                }
                Some(event @ (Event::Hushed { .. } | Event::Quieted { .. })) => {
                    self.spoken_over(room, &at, &event);
                }
                Some(event) if is_crowded(&event) => {}
                Some(event) if listen::of_window(&event) => self.window_line(room, &at, &event),
                Some(Event::Error { message }) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.speaking = None;
                        joined.last_error = Some(message.clone());
                        if !joined.ready {
                            joined.error = Some(message);
                        }
                    }
                    self.barge_in_over(room, false);
                    self.log(&format!("{at} call helper: {line}"));
                }
                Some(Event::Lost) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.speaking = None;
                    }
                    self.barge_in_over(room, false);
                    self.log(&format!("{at} call helper: {line}"));
                }
                other => {
                    if let Some(Event::Joined { end_ms, max_ms }) = other
                        && let Some(joined) = self.rtc.joined.get_mut(room)
                    {
                        let secs = |ms: Option<u64>, or: f64| {
                            ms.map_or(or, |ms| Duration::from_millis(ms).as_secs_f64())
                        };
                        joined.end_lag = secs(end_ms, joined.end_lag);
                        joined.max_lag = secs(max_ms, joined.max_lag);
                        self.call_joined(room);
                    }
                    if other == Some(Event::Left) {
                        leave = leave.or(Some(HELPER_LEFT));
                    }
                    self.log(&format!("{at} call helper: {line}"));
                }
            }
        }
        leave
    }

    /// The helper of the call in `room` heard the owner say what the wav
    /// `path` holds, as its `heard` line `heard`, which the bot read at
    /// `read`, says: the wav lasts `ms`, the utterance ended at `end`, and
    /// the helper wrote the line at `at`, in ms. whisper hears it after the
    /// utterances it hears, and `heard_utterance` acts on what it heard.
    /// The utterance ended when the helper stamped, else the silence that
    /// ends an utterance before `read`. A path that is not a regular file
    /// in the call's directory, such as a symlink, is refused. An utterance
    /// of a wake on the bot's own output is dropped unheard.
    fn heard(&mut self, room: &str, heard: Event, read: f64) {
        let Event::Heard { path, ms, end, at } = heard else {
            return;
        };
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let end = stamp(end, read).unwrap_or(read - joined.end_lag);
        joined.speaking = None;
        let woke = std::mem::take(&mut joined.window.woke);
        let place = place(joined.pane.as_deref(), room);
        if path.parent() != Some(joined.dir.as_path())
            || !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
        {
            let dir = joined.dir.clone();
            self.log(&format!(
                "error: {place} call: {} is not a file in {}",
                path.display(),
                dir.display()
            ));
            self.barge_in_over(room, false);
            return;
        }
        if joined.window.echo {
            if let Err(err) = files::remove(&path) {
                self.log(&format!("error: {}: {err}", path.display()));
            }
            self.barge_in_over(room, false);
            return;
        }
        let Some(hear) = self.deps.hear.as_mut() else {
            if let Err(err) = files::remove(&path) {
                self.log(&format!("error: {}: {err}", path.display()));
            }
            self.call_once(room, "no transcriber; nothing said in it is heard");
            self.barge_in_over(room, false);
            return;
        };
        self.rtc.jobs += 1;
        let job = self.rtc.jobs;
        if woke {
            joined.window.wake = Some(job);
        }
        joined.hearing_now.push_back(Utterance {
            job,
            path: path.clone(),
            ms,
            end,
            wrote: at,
            read,
        });
        hear.start(job, path);
        self.take_heard();
    }

    /// Acts on what whisper heard since the last look, in order.
    fn take_heard(&mut self) {
        let Some(hear) = self.deps.hear.as_mut() else {
            return;
        };
        let heard: Vec<(u64, Transcript)> = hear.done();
        for (job, transcript) in heard {
            let found = self.rtc.joined.iter_mut().find_map(|(room, joined)| {
                let i = joined.hearing_now.iter().position(|u| u.job == job)?;
                Some((room.clone(), joined.hearing_now.remove(i)?))
            });
            match found {
                Some((room, utterance)) => self.heard_utterance(&room, utterance, transcript),
                None => {
                    self.heard_late(job, transcript);
                }
            }
        }
    }

    /// whisper heard `utterance` of the owner in the call in `room` as
    /// `transcript` says: the file goes, and the bot keeps the text. A
    /// transcript without words is dropped.
    fn heard_utterance(&mut self, room: &str, utterance: Utterance, (heard, _): Transcript) {
        let mut heard = heard;
        let keyed = self.strip_keyword(room, utterance.job, &mut heard);
        let Utterance {
            job,
            path,
            ms,
            end,
            wrote,
            read,
        } = utterance;
        if let Err(err) = files::remove(&path) {
            self.log(&format!("error: {}: {err}", path.display()));
        }
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        let chat = pane
            .as_ref()
            .and_then(|p| self.state.own_chats.get(p))
            .cloned();
        if pane.is_some() && chat.is_none() {
            self.barge_in_over(room, false);
            return;
        }
        // The music plays too, but it has no speech of the bot to stop
        let (saying, playing) = self.rtc.joined.get(room).map_or((false, false), |j| {
            let saying = j.over != Over::No || !j.saying.is_empty();
            (saying, saying || music::music_heard(j, end))
        });
        // A key or a command over the bot, such as "stop", is shorter than
        // the speech that makes the helper hush. "Attach" and a mode may be
        // the bot's own voice, and are refused while it plays; so may a
        // word it says
        let text = heard.as_ref().ok().map(|(heard, _)| heard.text.as_str());
        let stop = saying
            && text.is_some_and(|text| {
                let (typed, became) = self.typed(text);
                became
                    && !filler(text, playing)
                    && !typed.starts_with("!attach")
                    && !typed.starts_with("!listen")
                    && !self.own_word(room, text, end)
            });
        // What the helper hushed plays again when he meant no words to it
        let quiet = text
            .is_some_and(|text| no_words(text) || filler(text, playing) && !self.call_asks(room));
        let after = self.rtc.joined.get(room).and_then(|j| match j.over {
            Over::Hushed { after, .. } => Some(after),
            _ => None,
        });
        // An utterance that ended before the hush does not decide it
        let before = after.is_some_and(|after| job <= after);
        let hushed = after.is_some() && !before;
        // One word is its own voice only of the sentence that the helper
        // hushed: an answer to a choice that it reads out is one word too
        let own = |bot: &Self, text: &str| {
            if hushed {
                bot.own_word(room, text, end)
            } else {
                bot.own_voice(room, text, end)
            }
        };
        let own_heard = text.is_some_and(|text| own(self, text));
        // What he meant no words to waits for what he still says
        let waits =
            before || hushed && (quiet || own_heard) && after.is_some_and(|a| self.speaks(room, a));
        let keep = !waits && (quiet || own_heard && self.first_echo(room));
        if stop {
            self.tell_helper(room, &Command::Hush);
            self.barged_in(room, None, true);
        }
        if !waits {
            self.barge_in_over(room, keep);
        }
        match heard {
            Err(err) => {
                if self.call_failed(chat.as_ref(), "hear", "I could not hear that.") {
                    self.failed("hear what you said", &err, To::chat(chat.as_ref()));
                } else {
                    self.log(&format!("error: {err}"));
                }
            }
            Ok((heard, _)) if no_words(&heard.text) => {}
            Ok((heard, _)) if filler(&heard.text, playing) && !self.call_asks(room) => {
                self.log(&format!("{at} call heard a filler"));
            }
            Ok(_) if own_heard => {
                self.log(&format!("{at} call heard its own voice"));
            }
            Ok((heard, runs)) => {
                self.log(&format!("{at} call heard {}", heard.text.chars().count()));
                if let Some(joined) = self.rtc.joined.get_mut(room) {
                    let times = &mut joined.hearing;
                    (times.spoke, times.read) = (end, read);
                    times.wrote = stamp(wrote, read);
                    times.runs.add(&runs);
                }
                self.keep_heard(room, (&heard, keyed), ms, end);
            }
        }
    }

    /// Keeps what the owner said in the call in `room`, in a wav of `ms`
    /// whose last sound was at `end`, after what it keeps, with a space,
    /// or with the mark of a pause longer than [`crate::voice::PAUSE_SHOWN`]: it goes to
    /// the agent once he was silent for the silence of `Calls` from `end`,
    /// the longer one when it ends with no full stop. The helper says at
    /// once that a sound rises, which holds the text until it fizzles or is
    /// heard, so a pause as long as the silence holds the text. A key alone
    /// goes at once while the agent of the call waits on a choice.
    fn keep_heard(
        &mut self,
        room: &str,
        (heard, keyed): (&Heard, bool),
        ms: Option<u64>,
        end: f64,
    ) {
        let pane = match self.rtc.joined.get(room).map(|j| j.pane.clone()) {
            Some(Some(pane)) => Some(pane),
            Some(None) => self.attached(&self.listed).map(|a| a.pane_id.clone()),
            None => return,
        };
        let asked = pane.is_some_and(|p| self.state.asked.contains_key(&p));
        let (typed, became) = self.typed(&heard.text);
        let Some(calls) = self.deps.calls.as_ref() else {
            return;
        };
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        // An utterance that started while the music played is over it
        let over_music = music::music_heard(joined, started(ms, end));
        if joined.kept.is_none() && asked && became && !typed.starts_with('!') && !over_music {
            let pane = joined.pane.clone();
            self.deliver_heard(heard, pane.as_deref());
            return;
        }
        let first = joined.kept.is_none();
        let mut kept = Kept::add(joined.kept.take(), heard, ms, end);
        kept.over_music |= over_music;
        kept.keyed |= first && keyed;
        let silence = if unfinished(&kept.heard.text) {
            calls.unfinished_silence
        } else {
            calls.silence
        };
        kept.due = end + silence.as_secs_f64();
        joined.kept = Some(kept);
    }

    /// True when `text`, which the owner's microphone in the call in `room`
    /// heard until `end`, is what the bot says there, or said up to
    /// `ECHO_AFTER` before.
    fn own_voice(&self, room: &str, text: &str, end: f64) -> bool {
        echoes(text, &self.played(room, end))
    }

    /// True when `text`, which the owner's microphone in the call in `room`
    /// heard until `end`, is what the bot says there, or said up to
    /// `ECHO_AFTER` before; one word only of the sentence that the helper
    /// plays, or of those it said then.
    fn own_word(&self, room: &str, text: &str, end: f64) -> bool {
        let heard = words(text);
        let [word] = heard.as_slice() else {
            return self.own_voice(room, text, end);
        };
        let Some(joined) = self.rtc.joined.get(room) else {
            return false;
        };
        let playing = match &joined.over {
            Over::Hushed { texts, .. } => joined
                .saying
                .iter()
                .find(|s| s.audio && texts.contains(&s.text)),
            _ => joined
                .saying
                .iter()
                .find(|s| s.audio && !joined.held.contains(&s.file)),
        }
        .map(|s| &s.sentence);
        let echo = joined.echo.1.iter().filter(|_| end <= joined.echo.0);
        playing
            .into_iter()
            .chain(echo)
            .any(|s| words(s).contains(word))
    }

    /// The sentences that the helper of the call in `room` says, and said
    /// up to `ECHO_AFTER` before `end`.
    fn played(&self, room: &str, end: f64) -> Vec<String> {
        let Some(joined) = self.rtc.joined.get(room) else {
            return Vec::new();
        };
        let mut said: Vec<String> = joined.saying.iter().map(|s| s.sentence.clone()).collect();
        if end <= joined.echo.0 {
            said.extend(joined.echo.1.iter().cloned());
        }
        said
    }

    /// True while the helper of the call in the room of `chat` has
    /// something of the bot to play, or the music may be heard.
    pub(super) fn call_plays(&self, chat: Option<&Chat>) -> bool {
        let now = self.now();
        self.call_room(chat)
            .and_then(|room| self.rtc.joined.get(&room))
            .is_some_and(|joined| !joined.saying.is_empty() || music::music_heard(joined, now))
    }

    /// True while the owner speaks in the call in `room`, or whisper hears
    /// an utterance of his after the job `after`.
    fn speaks(&self, room: &str, after: u64) -> bool {
        self.rtc
            .joined
            .get(room)
            .is_some_and(|j| j.speaking.is_some() || j.hearing_now.iter().any(|u| u.job > after))
    }

    /// True while the agent of the call in `room` waits on a choice.
    fn call_asks(&self, room: &str) -> bool {
        self.call_agent(room)
            .is_some_and(|p| self.state.asked.contains_key(&p))
    }

    /// The pane of the agent that the call in `room` talks to: of its own
    /// chat, else the attached one.
    fn call_agent(&self, room: &str) -> Option<String> {
        match self.rtc.joined.get(room).map(|j| j.pane.clone()) {
            Some(Some(pane)) => Some(pane),
            Some(None) => self.attached(&self.listed).map(|a| a.pane_id.clone()),
            None => None,
        }
    }

    /// The speech of the owner over the helper of the call in `room` is
    /// over: the helper plays at full volume again. What it hushed plays
    /// again from the sentence it stopped when he meant to `keep` it, and
    /// is dropped when not.
    fn barge_in_over(&mut self, room: &str, keep: bool) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if let Over::Hushed { texts, .. } = std::mem::replace(&mut joined.over, Over::No)
            && !keep
        {
            self.barged_in(room, Some(&texts), true);
        }
    }

    /// True: the helper of the call in `room` hushed on its own voice, and
    /// says again what it hushed. A text that it hushed on its own voice
    /// before goes to the chat instead, as it would only hush again.
    fn first_echo(&mut self, room: &str) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return true;
        };
        let Over::Hushed { texts, .. } = &joined.over else {
            return true;
        };
        if texts.iter().any(|t| joined.echoed.contains(t)) {
            let at = place(joined.pane.as_deref(), room);
            let texts = texts.clone();
            self.log(&format!("{at} call hushed on its own voice twice"));
            self.barged_in(room, Some(&texts), false);
            return true;
        }
        let texts = texts.clone();
        joined.echoed.extend(texts);
        true
    }

    /// The helper of the call in `room` hushed while the owner speaks:
    /// what it was to say waits for what he says, with what it hushed
    /// before he was heard.
    fn hushed(&mut self, room: &str) {
        let (now, jobs) = (self.now(), self.rtc.jobs);
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            let (since, mut texts, after) = match std::mem::replace(&mut joined.over, Over::No) {
                Over::Hushed {
                    since,
                    texts,
                    after,
                } => (since, texts, after),
                _ => (now, Vec::new(), jobs),
            };
            texts.extend(
                joined
                    .saying
                    .iter()
                    .filter(|s| s.audio && !joined.held.contains(&s.file))
                    .map(|s| s.text),
            );
            texts.dedup();
            joined.over = Over::Hushed {
                since,
                texts,
                after,
            };
            joined.held = joined.saying.iter().map(|s| s.file.clone()).collect();
        }
    }

    /// The helper of the call in `room`, `at`, stopped what it played as
    /// the owner spoke over it, as `event`, a `hushed` or `quieted` line,
    /// says: the journal says so, with the levels. What it played ends when
    /// the helper stopped it, else when the bot read the line.
    fn spoken_over(&mut self, room: &str, at: &str, event: &Event) {
        let read = self.now();
        let stamped = match *event {
            Event::Hushed { at, .. } | Event::Quieted { at, .. } => at,
            _ => None,
        };
        let cut = stamp(stamped, read).unwrap_or(read);
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.stopped(cut);
        }
        match *event {
            Event::Hushed {
                voiced,
                coupling,
                gate,
                level,
                margin,
                now,
                ..
            } => {
                let db = |db: Option<f64>| db.map_or_else(|| "-".into(), |db| format!("{db:.1}"));
                let line = hushed_line(at, "hushed", voiced, [coupling, gate, level]);
                let line = line.replacen(" level=", &format!(" now={} level=", db(now)), 1);
                self.log(&format!("{line} margin={}", db(margin)));
                self.hushed(room);
            }
            Event::Quieted {
                voiced,
                coupling,
                gate,
                level,
                ..
            } => {
                self.log(&hushed_line(at, "quieted", voiced, [coupling, gate, level]));
                self.quieted(room, cut);
            }
            _ => {}
        }
    }

    /// The helper of the call in `room`, asleep in keyword mode, stopped
    /// what it played and paused the music as the owner spoke over it, and
    /// kept nothing of what he said: no transcript comes. The rest of the
    /// answers goes to the chat quietly at once, the next prompt has no cut
    /// note, and the music is paused, `at`.
    fn quieted(&mut self, room: &str, at: f64) {
        self.barged_in(room, None, true);
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.cut = None;
        }
        self.music_quieted(room, at);
    }

    /// Stops waiting for the utterance of the owner in the call in `room`
    /// at `now`, when he started to speak longer ago than the longest
    /// utterance and `SPEECH_MARGIN`: the helper lost it.
    fn speech_lost(&mut self, room: &str, now: f64) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if joined
            .rising
            .is_some_and(|since| due(now, since, SPEECH_MARGIN))
        {
            joined.rising = None;
        }
        let margin = Duration::from_secs_f64(joined.max_lag) + SPEECH_MARGIN;
        if let Over::Hushed { since, .. } = joined.over
            && due(now, since, margin)
        {
            self.barge_in_over(room, false);
        }
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if joined.speaking.is_some_and(|since| due(now, since, margin)) {
            joined.speaking = None;
            let at = place(joined.pane.as_deref(), room);
            self.log(&format!("{at} call: the helper heard no end of the speech"));
            self.barge_in_over(room, false);
        }
    }

    /// Gives the helper of the call in `room` the files to say that wait,
    /// in order, once the owner does not speak and what he said did not
    /// drop them. The voice makes the sentences that have no audio yet, and
    /// the files after one wait until it has some. One it does not make or
    /// take goes to the chat with its answer.
    fn say_held(&mut self, room: &str) {
        loop {
            let Some(joined) = self.rtc.joined.get(room) else {
                return;
            };
            if joined.speaking.is_some() || joined.over != Over::No {
                return;
            }
            let Some(file) = joined.held.first().cloned() else {
                return;
            };
            let Some(saying) = joined.saying.iter().find(|s| s.file == file) else {
                self.unhold(room, &file);
                continue;
            };
            if !saying.audio {
                if saying.making.is_none() {
                    self.voice_start(room, &file);
                    self.take_made();
                }
                let made = self
                    .rtc
                    .joined
                    .get(room)
                    .and_then(|j| j.saying.iter().find(|s| s.file == file))
                    .map(|s| s.audio);
                match made {
                    Some(true) => {}
                    Some(false) => return,
                    None => continue,
                }
            }
            self.unhold(room, &file);
            if !self.tell_helper(room, &Command::Say(file.clone())) {
                self.not_said(room, &file);
            }
        }
    }

    /// The file `file` of the call in `room` no longer waits.
    fn unhold(&mut self, room: &str, file: &Path) {
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.held.retain(|held| held != file);
        }
    }

    /// Starts the voice on the sentence of the file `file` of the call in
    /// `room`; without a voice, the sentence cannot be said. The first
    /// sentence that the call is to say streams into its file, so that it
    /// plays as the voice makes it; the voice makes the others while it
    /// plays.
    fn voice_start(&mut self, room: &str, file: &Path) {
        self.rtc.jobs += 1;
        let id = self.rtc.jobs;
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let first = joined.saying.first().is_some_and(|s| s.file == file);
        let Some(saying) = joined.saying.iter_mut().find(|s| s.file == file) else {
            return;
        };
        let Some(voice) = self.deps.voice.as_mut() else {
            self.not_said(room, file);
            return;
        };
        saying.making = Some(id);
        let stream = first.then(|| file.to_owned());
        voice.start(id, (saying.sentence.clone(), stream));
    }

    /// Acts on the sentences that the voice began to stream, then on those
    /// it made, since the last look, in order: one whose file went is
    /// dropped. Then logs the times of each turn whose last text the voice
    /// made.
    fn take_made(&mut self) {
        let (made, begun) = self
            .deps
            .voice
            .as_mut()
            .map(|voice| (voice.done(), voice.begun()))
            .unwrap_or_default();
        let making = |bot: &Self, id: u64| {
            bot.rtc.joined.iter().find_map(|(room, joined)| {
                let saying = joined.saying.iter().find(|s| s.making == Some(id))?;
                Some((room.clone(), saying.file.clone()))
            })
        };
        for (id, took) in begun {
            if let Some((room, file)) = making(self, id) {
                self.voice_begun(&room, &file, took);
            }
        }
        for (id, spoken) in made {
            if let Some((room, file)) = making(self, id) {
                self.made(&room, &file, spoken);
            } else if let Some((joined, i)) = self.rtc.joined.values_mut().find_map(|j| {
                let i = j.unmade.iter().position(|(job, _)| *job == id)?;
                Some((j, i))
            }) {
                let (_, file) = joined.unmade.swap_remove(i);
                if let Err(err) = files::remove(&file) {
                    self.log(&format!("error: {}: {err}", file.display()));
                }
            }
        }
        let rooms: Vec<String> = self.rtc.joined.keys().cloned().collect();
        for room in rooms {
            self.settle_turn(&room);
        }
    }

    /// Logs the times of the turn of the call in `room` once the voice
    /// made the text that ends it, and its first sentence went to the
    /// helper, or none of it waits to go.
    fn settle_turn(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(text) = joined.ending else {
            return;
        };
        let mut of_it = joined.saying.iter().filter(|s| s.text == text);
        let unsent = joined.turn.as_ref().is_some_and(|t| t.answer.is_none());
        if of_it.clone().any(|s| !s.made) || unsent && of_it.next().is_some() {
            return;
        }
        joined.ending = None;
        self.log_turn(room);
    }

    /// The file `file` of the call in `room` holds the first audio of its
    /// sentence, `took` seconds after the voice started on it, and grows
    /// while the voice makes the rest: it goes on as a made one does.
    fn voice_begun(&mut self, room: &str, file: &Path, took: f64) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(saying) = joined.saying.iter_mut().find(|s| s.file == file) else {
            return;
        };
        saying.audio = true;
        let Some(ends) = saying.ends else {
            return;
        };
        let over = self.helper_unread(room);
        if over == Some(true) {
            self.drop_text(room, file);
            return;
        }
        if let Some(times) = self
            .rtc
            .joined
            .get_mut(room)
            .and_then(|joined| joined.turn.as_mut())
            .filter(|_| ends)
        {
            times.voice.get_or_insert((took, 0.0));
        }
        self.offer(room, file, over);
    }

    /// The voice made the sentence of the file `file` of the call in
    /// `room`, as `spoken` holds it, or failed. A sentence that waits in
    /// `held` is written; a failure is logged. Another goes to the helper
    /// as `offer` says. A failure drops the rest of its text, and stops the
    /// helper on a sentence that went to it as the voice streamed it.
    fn made(&mut self, room: &str, file: &Path, (spoken, took): Spoken) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let pane = joined.pane.clone();
        let Some(saying) = joined.saying.iter_mut().find(|s| s.file == file) else {
            return;
        };
        saying.making = None;
        let streamed = saying.audio;
        let went = streamed && !joined.held.iter().any(|held| held == file);
        // The voice streamed into the file: there is no wav to write
        let write = |spoken: Result<(Vec<u8>, u64)>| {
            if streamed {
                spoken.map(|_| ())
            } else {
                spoken.and_then(|(wav, _)| write_new(file, &wav))
            }
        };
        let Some(ends) = saying.ends else {
            match write(spoken) {
                Ok(()) => (saying.made, saying.audio) = (true, true),
                Err(err) if went => self.stream_failed(room, pane.as_deref(), file, &err),
                Err(err) => {
                    let at = self.call_at(room);
                    self.log(&format!("error: {at} call say: {err}"));
                    self.drop_text(room, file);
                }
            }
            return;
        };
        let over = if streamed {
            None
        } else {
            self.helper_unread(room)
        };
        if over == Some(true) {
            self.drop_text(room, file);
            return;
        }
        if let Err(err) = write(spoken) {
            if went {
                self.stream_failed(room, pane.as_deref(), file, &err);
            } else {
                let chat = self.call_chat(pane.as_deref());
                self.voice_failed(room, chat.as_ref(), &err);
                self.drop_text(room, file);
            }
            return;
        }
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if let Some(saying) = joined.saying.iter_mut().find(|s| s.file == file) {
            (saying.made, saying.audio) = (true, true);
        }
        if let Some(times) = joined.turn.as_mut().filter(|_| ends) {
            let (first, all) = times.voice.unwrap_or((took, 0.0));
            times.voice = Some((first, all + took));
        }
        if !streamed {
            self.offer(room, file, over);
        }
    }

    /// The voice failed with `err` on the sentence of the file `file` of
    /// the call in `room`, in `pane`, after it went to the helper as the
    /// voice streamed it: the helper stops, and the rest of its text goes.
    fn stream_failed(&mut self, room: &str, pane: Option<&str>, file: &Path, err: &Error) {
        let now = self.now();
        if self.tell_helper(room, &Command::Hush)
            && let Some(joined) = self.rtc.joined.get_mut(room)
        {
            joined.stopped(now);
        }
        let chat = self.call_chat(pane);
        self.voice_failed(room, chat.as_ref(), err);
        self.drop_text(room, file);
    }

    /// The file `file` of the call in `room` holds audio, and `over` is
    /// what the helper's unread lines show: it goes to the helper unless
    /// the owner speaks, a hush waits, or a file waits before it: then it
    /// waits too.
    fn offer(&mut self, room: &str, file: &Path, over: Option<bool>) {
        let hush = self.hush_waits(room);
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let waits = over == Some(false)
            || hush
            || joined.speaking.is_some()
            || joined.over != Over::No
            || !joined.held.is_empty();
        if waits {
            if !joined.held.iter().any(|held| held == file) {
                joined.held.push(file.to_owned());
            }
        } else if !self.tell_helper(room, &Command::Say(file.to_owned())) {
            self.drop_text(room, file);
        }
    }

    /// The sentence of the file `file` of the call in `room` cannot be
    /// said: it goes, with the sentences of its text not made yet, and the
    /// answer it is of goes to the chat, to notify.
    fn drop_text(&mut self, room: &str, file: &Path) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(text) = joined
            .saying
            .iter()
            .find(|s| s.file == file)
            .map(|s| s.text)
        else {
            return;
        };
        let (dropped, kept): (Vec<Saying>, Vec<Saying>) = std::mem::take(&mut joined.saying)
            .into_iter()
            .partition(|s| s.file == file || s.text == text && !s.made);
        joined.saying = kept;
        joined.window.unsaid(&dropped);
        joined
            .held
            .retain(|held| !dropped.iter().any(|s| s.file == *held));
        let (unsaid, still): (Vec<Unsaid>, Vec<Unsaid>) = std::mem::take(&mut joined.unsaid)
            .into_iter()
            .partition(|u| dropped.iter().any(|s| u.files.contains(&s.file)));
        joined.unsaid = still;
        let pane = joined.pane.clone();
        self.remove_made(&dropped);
        self.post_unsaid(room, pane.as_deref(), unsaid, false);
    }

    /// Gives the agent what the bot keeps of what the owner said in the
    /// call in `room`, when he was silent long enough at `now`, the time
    /// the bot read the helper's lines.
    fn deliver_kept(&mut self, room: &str, now: f64) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if !joined.quiet() || !joined.kept.as_ref().is_some_and(|kept| now >= kept.due) {
            return;
        }
        let pane = joined.pane.clone();
        let Some(kept) = joined.kept.take() else {
            return;
        };
        let text = kept.heard.text.as_str();
        if self.call_mode() == Listen::Keyword && end_phrase(text) {
            self.tell_helper(room, &Command::Sleep);
            self.log(&format!(
                "{} call heard the end",
                place(pane.as_deref(), room)
            ));
            return;
        }
        let outputs = self.outputs();
        if self.open_refused(pane.as_deref(), &kept, &outputs) || self.music_word(room, text) {
            return;
        }
        let music_of = self.rtc.joined.get(room).and_then(|j| j.music_of.clone());
        if self.music_refuses(&kept, music_of.as_deref(), self.call_agent(room).as_deref()) {
            self.over_music(room, text);
        } else {
            if !self.typed(text).1 {
                self.asked_in_window(room);
            }
            self.deliver_heard(&kept.heard, pane.as_deref());
        }
    }

    /// True when `kept` may be what the music of the agent in `music_of`
    /// said, and does not go to `agent`, the agent of the call: a stop
    /// always goes, and words go as words to the agent that played the
    /// music while it waits on no choice.
    fn music_refuses(&self, kept: &Kept, music_of: Option<&str>, agent: Option<&str>) -> bool {
        let (typed, became) = self.typed(&kept.heard.text);
        let asks = agent.is_some_and(|p| self.state.asked.contains_key(p));
        kept.over_music && typed != "!stop" && (became || music_of != agent || asks)
    }

    /// Gives the agent `heard`, what the owner said in a call in the own
    /// chat of the agent in `pane`, or in the main chat; dropped when that
    /// own chat ended.
    fn deliver_heard(&mut self, heard: &Heard, pane: Option<&str>) {
        let chat = self.call_chat(pane);
        if pane.is_some() && chat.is_none() {
            return;
        }
        self.said_in_call(heard, chat.as_ref(), pane);
    }

    /// How long until what the owner said in a call goes to the agent;
    /// none while the bot keeps nothing, or he speaks or makes a sound, or
    /// the call's helper is down.
    #[must_use]
    pub fn heard_due(&self) -> Option<Duration> {
        let now = self.now();
        self.rtc
            .joined
            .values()
            .filter(|j| j.quiet() && j.down.is_none())
            .filter_map(|j| j.kept.as_ref())
            .map(|kept| Duration::try_from_secs_f64(kept.due - now).unwrap_or_default())
            .min()
    }

    /// The prompt that went to herdr at `asked` from the call in the room
    /// of `chat` reached its agent: the turn's times start.
    pub(super) fn call_delivered(&mut self, chat: Option<&Chat>, asked: f64) {
        let now = self.now();
        let Some(joined) = self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
        else {
            return;
        };
        let mut times = std::mem::take(&mut joined.hearing);
        (times.asked, times.delivered, times.texts) = (asked, now, joined.texts);
        let room = self.call_room(chat);
        if let Some(room) = &room {
            self.log_turn(room);
        }
        if let Some(joined) = room.and_then(|room| self.rtc.joined.get_mut(&room)) {
            joined.ending = None;
            joined.turn = Some(times);
        }
    }

    /// Marks the times of the turn of the call in the room of `chat`, now.
    pub(super) fn call_turn(&mut self, chat: Option<&Chat>, mark: impl FnOnce(&mut Times, f64)) {
        let now = self.now();
        let turn = self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
            .and_then(|joined| joined.turn.as_mut());
        if let Some(times) = turn {
            mark(times, now);
        }
    }

    /// Logs the times of the turn of the call in the room of `chat`, which
    /// ended, if the bot did not yet, and the voice does not make the text
    /// that ends it: then they go once it made it.
    pub(super) fn call_turn_over(&mut self, chat: Option<&Chat>) {
        if let Some(room) = self.call_room(chat)
            && self
                .rtc
                .joined
                .get(&room)
                .is_some_and(|j| j.ending.is_none())
        {
            self.log_turn(&room);
        }
    }

    /// Logs the times of the turn of the call in `room`, once.
    fn log_turn(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(times) = joined.turn.take() else {
            return;
        };
        let at = place(joined.pane.as_deref(), room);
        self.log(&format!("{at} call turn: {}", times.line()));
    }

    /// The helper of the call in `room` cannot say the file `path` the bot
    /// gave it: the file goes, and the answer it is of goes to the chat,
    /// to notify.
    fn not_said(&mut self, room: &str, path: &Path) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(i) = joined.saying.iter().position(|s| s.file == path) else {
            return;
        };
        let saying = joined.saying.remove(i);
        joined.held.retain(|file| *file != saying.file);
        let (unsaid, kept): (Vec<Unsaid>, Vec<Unsaid>) = std::mem::take(&mut joined.unsaid)
            .into_iter()
            .partition(|unsaid| unsaid.files.contains(&saying.file));
        joined.unsaid = kept;
        let pane = joined.pane.clone();
        if let Of::Answer(of) = &saying.of {
            self.answer_dropped(room, of);
        }
        self.remove_made(&[saying]);
        self.post_unsaid(room, pane.as_deref(), unsaid, false);
    }

    /// The helper of the call in `room` said the file `path` the bot gave
    /// it: the file goes.
    fn said(&mut self, room: &str, path: &Path) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(i) = joined.saying.iter().position(|s| s.file == path) else {
            return;
        };
        let Saying {
            file, sentence, of, ..
        } = joined.saying.remove(i);
        let answer = of.clone();
        joined.held.retain(|held| *held != file);
        let chars = sentence.chars().count();
        let until = self.now() + ECHO_AFTER.as_secs_f64();
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if joined.echo.0 < until - ECHO_AFTER.as_secs_f64() {
            joined.echo.1.clear();
        }
        joined.echo = (until, std::mem::take(&mut joined.echo.1));
        if let Of::Answer(pane) = of
            && joined.over == Over::No
        {
            joined.heard_to = Some((pane, sentence.clone()));
        }
        joined.echo.1.push(sentence);
        joined.played(&file);
        let at = place(joined.pane.as_deref(), room);
        if let Err(err) = files::remove(&file) {
            self.log(&format!("error: {}: {err}", file.display()));
        }
        self.log(&format!("{at} call said {chars}"));
        self.answer_said(room, &answer);
    }

    /// What the owner said over the helper of the call in `room` dropped
    /// what it was to say, or of it the `texts` it said when it hushed:
    /// the files of it go, and the answers it did not say whole go to the
    /// chat. When his `words` did, and it was an answer of an agent, his
    /// next prompt to that agent is told where it was cut, the rest of
    /// that turn goes to the chat, and so do the answers that wait for a
    /// quiet moment. What came after the hush waits to be said.
    fn barged_in(&mut self, room: &str, texts: Option<&[u64]>, words: bool) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let hushed = |s: &Saying| texts.is_none_or(|texts| texts.contains(&s.text));
        let cut = joined
            .saying
            .iter()
            .filter(|s| words && hushed(s))
            .find_map(|s| match &s.of {
                Of::Answer(pane) => Some(pane.clone()),
                _ => None,
            });
        let of_cut = |s: &Saying| cut.as_ref().is_some_and(|p| s.of == Of::Answer(p.clone()));
        let (dropped, kept): (Vec<Saying>, Vec<Saying>) = std::mem::take(&mut joined.saying)
            .into_iter()
            .partition(|s| hushed(s) || of_cut(s));
        if let Some(pane) = cut.clone() {
            let heard = joined.heard_to.take().filter(|(p, _)| *p == pane);
            let note = cut_note(heard.as_ref().map(|(_, s)| s.as_str()));
            joined.cut = Some((pane.clone(), note));
        }
        joined.window.unsaid(&dropped);
        joined.held = kept.iter().map(|s| s.file.clone()).collect();
        joined.saying = kept;
        let (unsaid, still): (Vec<Unsaid>, Vec<Unsaid>) = std::mem::take(&mut joined.unsaid)
            .into_iter()
            .partition(|u| dropped.iter().any(|s| u.files.contains(&s.file)));
        joined.unsaid = still;
        if words {
            joined.later.clear();
        }
        joined.over = Over::No;
        let pane = joined.pane.clone();
        self.remove_made(&dropped);
        self.post_unsaid(room, pane.as_deref(), unsaid, true);
        if let Some(pane) = cut {
            let agent = self.listed.iter().find(|a| a.pane_id == pane).cloned();
            let prompt = agent.and_then(|a| self.turn(&a).prompt);
            if let Some(joined) = self.rtc.joined.get_mut(room) {
                joined.muted = Some(Muted { pane, prompt });
            }
        }
    }

    /// Drops the jobs of the voice that makes `sayings`; the file of one
    /// that already runs goes when its result comes, or with its call.
    fn stop_making(&mut self, sayings: &[Saying]) {
        let making: Vec<u64> = sayings.iter().filter_map(|s| s.making).collect();
        for saying in sayings {
            if let Some(id) = saying.making
                && let Some(joined) = self
                    .rtc
                    .joined
                    .values_mut()
                    .find(|j| saying.file.starts_with(&j.dir))
            {
                joined.unmade.push((id, saying.file.clone()));
            }
        }
        if let Some(voice) = self.deps.voice.as_mut().filter(|_| !making.is_empty()) {
            voice.drop_jobs(&making);
        }
    }

    /// Removes the files of `sayings` that were made, and drops the jobs
    /// of the voice that makes the others.
    fn remove_made(&mut self, sayings: &[Saying]) {
        self.stop_making(sayings);
        for saying in sayings.iter().filter(|s| s.audio) {
            if let Err(err) = files::remove(&saying.file) {
                self.log(&format!("error: {}: {err}", saying.file.display()));
            }
        }
    }

    /// Writes `line` to the helper of the call in `room`; true when it took
    /// it. A sentence, a cue or a follow-up note that it took plays from
    /// now. A failure is logged once a call.
    fn tell_helper(&mut self, room: &str, command: &Command) -> bool {
        let now = self.now();
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        let Err(err) = joined.helper.send(command) else {
            match command {
                Command::Say(file) => {
                    joined.plays(now, now);
                    joined.sounds(file, now);
                    self.settle_turn(room);
                }
                Command::Cue(_) | Command::Follow => {
                    joined.plays(now, now + CUE_LONGEST.as_secs_f64());
                }
                _ => {}
            }
            return true;
        };
        if joined.logged.insert("input") {
            let at = place(joined.pane.as_deref(), room);
            self.log(&format!(
                "error: {at} call: the helper takes no input: {err}"
            ));
        }
        false
    }

    /// Logs `what` of the call in `room`, once a call.
    fn call_once(&mut self, room: &str, what: &'static str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if joined.logged.insert(what) {
            let at = place(joined.pane.as_deref(), room);
            self.log(&format!("{at} call: {what}"));
        }
    }

    /// True when the voice server is ready, as it said in the last
    /// `READY_EVERY`: a server that hangs costs its timeout once in that
    /// time.
    fn voice_ready(&mut self) -> bool {
        let now = self.now();
        if let Some((ready, at)) = self.voice_ready
            && !due(now, at, READY_EVERY)
        {
            return ready;
        }
        let ready = (self.deps.speak_ready)();
        self.voice_ready = Some((ready, now));
        ready
    }

    /// Says `line`, a line of the bot's own, in the call in the room of
    /// `chat`, if the bot is in one, after the tone of such a line. When the
    /// voice cannot say it, the helper plays the failure tone; without a
    /// voice, only for a `failure`.
    fn say_line(&mut self, chat: Option<&Chat>, line: &str, failure: bool) {
        let Some(room) = self.call_room(chat) else {
            return;
        };
        let voiced = self.deps.voice.is_some();
        if voiced && self.voice_ready() {
            self.tell_helper(&room, &Command::Cue(Tone::Notice));
            self.call_say(chat, line, &Of::Bot);
        } else if voiced || failure {
            self.tell_helper(&room, &Command::Cue(Tone::Failed));
        }
    }

    /// `say_line` for a line that tells what a step did.
    pub(super) fn call_line(&mut self, chat: Option<&Chat>, line: &str) {
        self.say_line(chat, line, false);
    }

    /// Says `line` for a failure or refusal of `cause` in the call in the
    /// room of `chat`, once a call for each cause. True the first time,
    /// and outside a call: the chat then says it too.
    pub(super) fn call_failed(
        &mut self,
        chat: Option<&Chat>,
        cause: &'static str,
        line: &str,
    ) -> bool {
        let Some(room) = self.call_room(chat) else {
            return true;
        };
        let first = self
            .rtc
            .joined
            .get_mut(&room)
            .is_some_and(|joined| joined.told.insert(cause));
        if first {
            self.say_line(chat, line, true);
        }
        first
    }

    /// The room of `chat` while the bot is in a call there.
    pub(super) fn call_room(&self, chat: Option<&Chat>) -> Option<String> {
        let (room, _) = self.room(chat).ok()?;
        self.rtc.joined.contains_key(&room).then_some(room)
    }

    /// Where the owner's words in the call in the room of `chat` cut an
    /// answer of the agent in `pane`, for his next prompt to it.
    pub(super) fn call_cut(&self, chat: Option<&Chat>, pane: &str) -> Option<String> {
        let room = self.call_room(chat)?;
        let (of, note) = self.rtc.joined.get(&room)?.cut.as_ref()?;
        (of == pane).then(|| note.clone())
    }

    /// The cut of the call in the room of `chat` reached the agent.
    pub(super) fn call_cut_told(&mut self, chat: Option<&Chat>) {
        if let Some(joined) = self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
        {
            joined.cut = None;
        }
    }

    /// A new turn of the agent in `pane` starts: the call says its answer.
    pub(super) fn call_unmute(&mut self, pane: &str) {
        for joined in self.rtc.joined.values_mut() {
            if joined.muted.as_ref().is_some_and(|m| m.pane == pane) {
                joined.muted = None;
            }
        }
    }

    /// The call says the answer of `a` again once its record shows a turn
    /// after the one whose answer the owner's words dropped, such as of a
    /// prompt typed at the desk.
    pub(super) fn call_turn_seen(&mut self, a: &Agent) {
        let muted = self
            .rtc
            .joined
            .values()
            .filter_map(|j| j.muted.as_ref())
            .find(|m| m.pane == a.pane_id)
            .map(|m| m.prompt.clone());
        let Some(before) = muted else {
            return;
        };
        let prompt = self.turn(a).prompt;
        if prompt.is_some() && prompt != before {
            self.call_unmute(&a.pane_id);
        }
    }

    /// Plays the soft note that a turn is done in the call in the room of
    /// `chat`, if the bot is in one: the step that the call announced
    /// ended with no answer to say.
    pub(super) fn call_done(&mut self, chat: Option<&Chat>) {
        if let Some(room) = self.call_room(chat) {
            self.tell_helper(&room, &Command::Cue(Tone::Done));
        }
    }

    /// Plays the cue that the agent works in the call in the room of
    /// `chat`, if the bot is in one.
    pub(super) fn call_cue(&mut self, chat: Option<&Chat>) {
        if let Some(room) = self.call_room(chat) {
            self.tell_helper(&room, &Command::Cue(Tone::Working));
        }
    }

    /// True when the answer to a prompt for `a`, whose turn posts in
    /// `chat`, is said in a call: the bot has a voice and is in a call
    /// there, and `a` is the agent of that chat.
    pub(super) fn aloud(&self, a: &Agent, chat: Option<&Chat>) -> bool {
        self.deps.voice.is_some()
            && self.call_room(chat).is_some()
            && (chat.is_some()
                || self
                    .attached(&self.listed)
                    .is_some_and(|x| x.pane_id == a.pane_id))
    }

    /// Keeps `text`, the answer to a prompt from the machine, to say in the
    /// call in the room of `chat` at a quiet moment. False when the bot is
    /// in no call there.
    pub(super) fn call_later(&mut self, chat: Option<&Chat>, text: &str) -> bool {
        let Some(joined) = self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
        else {
            return false;
        };
        joined.later.push(text.to_owned());
        true
    }

    /// Says the first answer to a prompt from the machine that waits in the
    /// call in `room`, while it is quiet there: the owner does not speak,
    /// the bot keeps nothing that he said, the helper has nothing to play,
    /// and no turn that the owner started in the call waits for its answer.
    /// While he cannot hear the call, the chat gets it too, to notify.
    fn say_later(&mut self, room: &str) {
        let owner = self.state.pending.iter().any(|(pane, waiting)| {
            let chat = self
                .state
                .own_chats
                .get(pane)
                .filter(|_| waiting.origin.own);
            !waiting.local
                && waiting.call != InCall::No
                && self.room(chat).is_ok_and(|(r, _)| r == room)
        });
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if owner
            || !joined.quiet()
            || joined.kept.is_some()
            || !joined.saying.is_empty()
            || joined.later.is_empty()
        {
            return;
        }
        let (later, pane) = (joined.later.remove(0), joined.pane.clone());
        let unheard = joined.unheard;
        let chat = self.call_chat(pane.as_deref());
        self.call_say(chat.as_ref(), &later, &Of::Later);
        if unheard {
            self.unheard_hint(room);
            self.notice(&later, To::chat(chat.as_ref()));
        }
    }

    /// Says `text`, the answer of the agent in `pane` to what the owner
    /// said in the call in the room of `chat`, or the first progress
    /// message of that turn, in that call; false when the bot is in no
    /// call there. The chat gets the text once when the call does not
    /// carry all of it: at once, to notify, when the voice leaves some of
    /// it out or fails, or while the owner cannot hear the call, after a
    /// hint once a call; quietly when a barge-in or the end of the call
    /// comes before the helper said it. With `ends`, the text ends the
    /// turn, whose times the journal gets. The rest of a turn whose answer
    /// the owner's words dropped goes to the chat quietly.
    pub(super) fn call_answer(
        &mut self,
        chat: Option<&Chat>,
        pane: &str,
        text: &str,
        ends: bool,
        of: &Of,
    ) -> bool {
        if self
            .call_room(chat)
            .is_some_and(|room| self.muted(&room, of))
        {
            self.notice(text, To::chat(chat).pane(pane).quiet());
            return true;
        }
        let Some(told) = self.call_speak(chat, text, ends, of) else {
            return false;
        };
        let unsaid = Unsaid {
            text: text.to_owned(),
            pane: pane.to_owned(),
            files: told.files,
        };
        let room = self.call_room(chat);
        let unheard = room
            .as_ref()
            .and_then(|room| self.rtc.joined.get(room))
            .is_some_and(|joined| joined.unheard);
        if let Some(room) = room.as_deref().filter(|_| unheard) {
            self.unheard_hint(room);
        }
        match room.and_then(|room| self.rtc.joined.get_mut(&room)) {
            Some(joined) if told.whole && !unheard => joined.unsaid.push(unsaid),
            _ => self.notice(text, To::chat(chat).pane(pane)),
        }
        self.save_calls();
        true
    }

    /// Says `text` in the call in the room of `chat`, as a spoken answer
    /// says it, whatever `!speak` says; none when the bot is in no call
    /// there. Each sentence goes to the helper as soon as it is spoken, so
    /// the first plays while the next are made; a barge-in drops the
    /// sentences not yet sent. Without a voice it says nothing, which the
    /// journal says once a call. A failure is logged, and drops the rest.
    /// `text` is `of` an agent or the bot.
    pub(super) fn call_say(&mut self, chat: Option<&Chat>, text: &str, of: &Of) -> Option<Told> {
        self.call_speak(chat, text, true, of)
    }

    /// `call_say`; the journal gets the times of the call turn only when
    /// `ends`. While the helper hushes, the sentences wait unmade. An
    /// answer of an agent whose turn the owner's words dropped is not said.
    pub(super) fn call_speak(
        &mut self,
        chat: Option<&Chat>,
        text: &str,
        ends: bool,
        of: &Of,
    ) -> Option<Told> {
        let room = self.call_room(chat)?;
        if self.muted(&room, of) {
            return Some(Told {
                files: Vec::new(),
                whole: false,
            });
        }
        let Speech { said, left_out } = speech(text);
        let number = self.rtc.joined.get_mut(&room).map_or(0, |joined| {
            joined.texts += 1;
            joined.texts
        });
        let mut told = Told {
            files: Vec::new(),
            whole: false,
        };
        if said.is_empty() {
            return Some(told);
        }
        if self.deps.voice.is_none() {
            self.call_once(&room, "no voice; answers come as text only");
            return Some(told);
        }
        if let Some(joined) = self.rtc.joined.get_mut(&room)
            && *of != Of::Bot
            && joined.saying.is_empty()
        {
            (joined.heard_to, joined.cut) = (None, None);
        }
        for sentence in sentences(&said) {
            told.whole = false;
            let goes = (!self.hush_waits(&room)).then_some(ends);
            let Some(file) = self.keep_saying(&room, sentence, of, number, (goes, ends)) else {
                break;
            };
            if goes.is_some() {
                self.voice_start(&room, &file);
                self.take_made();
                let kept = self
                    .rtc
                    .joined
                    .get(&room)
                    .is_some_and(|j| j.saying.iter().any(|s| s.file == file));
                if !kept {
                    break;
                }
            }
            told.files.push(file);
            told.whole = !left_out;
        }
        if ends {
            match self.rtc.joined.get_mut(&room) {
                Some(joined) => {
                    joined.ending = Some(number);
                    self.settle_turn(&room);
                }
                None => self.log_turn(&room),
            }
        }
        Some(told)
    }

    /// The voice could not make a sentence for the call in `room`: the
    /// journal and the call say so, and the chat of `chat` once a call.
    fn voice_failed(&mut self, room: &str, chat: Option<&Chat>, err: &Error) {
        let at = self.call_at(room);
        self.log(&format!("error: {at} call say: {err}"));
        self.tell_helper(room, &Command::Cue(Tone::Failed));
        let first = self
            .rtc
            .joined
            .get_mut(room)
            .is_some_and(|joined| joined.told.insert("voice"));
        if first {
            let said = failure("speak the answer", err);
            self.notice(&said, To::chat(chat).quiet());
        }
    }

    /// Where the call in `room` is, as the journal names it.
    fn call_at(&self, room: &str) -> String {
        let pane = self.rtc.joined.get(room).and_then(|j| j.pane.as_deref());
        place(pane, room)
    }

    /// Writes `wav` to a new file in the directory of the call in `room`,
    /// for its helper to say; the file.
    fn write_say(&mut self, room: &str, wav: &[u8]) -> Result<PathBuf> {
        let ended = || Error::Refused("the call ended".into());
        let joined = self.rtc.joined.get_mut(room).ok_or_else(ended)?;
        joined.written += 1;
        let file = joined.dir.join(format!("say-{}.wav", joined.written));
        write_new(&file, wav)?;
        Ok(file)
    }

    /// True when `of` is an answer of an agent whose turn the owner's words
    /// in the call in `room` dropped, until his next prompt reaches it.
    fn muted(&self, room: &str, of: &Of) -> bool {
        self.rtc.joined.get(room).is_some_and(
            |joined| matches!(of, Of::Answer(pane) if joined.muted.as_ref().is_some_and(|m| m.pane == *pane)),
        )
    }

    /// Keeps `sentence`, `of` an agent or the bot, to make and say in the
    /// call in `room`: with `ends`, as `made` says, once the voice made it;
    /// else held, once what the owner says over the helper decides. The
    /// file it is to be made in.
    fn keep_saying(
        &mut self,
        room: &str,
        sentence: String,
        of: &Of,
        text: u64,
        (ends, ending): (Option<bool>, bool),
    ) -> Option<PathBuf> {
        let joined = self.rtc.joined.get_mut(room)?;
        joined.written += 1;
        let file = joined.dir.join(format!("say-{}.wav", joined.written));
        if ends.is_none() {
            joined.held.push(file.clone());
        }
        joined.saying.push(Saying {
            file: file.clone(),
            sentence,
            made: false,
            audio: false,
            making: None,
            of: of.clone(),
            text,
            ends,
            ending,
        });
        Some(file)
    }

    /// True while the helper of the call in `room` hushed, or wrote that it
    /// did, and what the owner says decides what it says next.
    fn hush_waits(&mut self, room: &str) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        joined.pull();
        matches!(joined.over, Over::Hushed { .. })
            || joined
                .unread
                .iter()
                .any(|(_, e)| matches!(e, Some(Event::Hushed { .. })))
    }

    /// Reads the lines the helper of the call in `room` wrote since the
    /// last look, to act on later: true when one shows someone beside the
    /// owner, and the helper hushes; false when the owner speaks; none
    /// else.
    fn helper_unread(&mut self, room: &str) -> Option<bool> {
        let joined = self.rtc.joined.get_mut(room)?;
        joined.pull();
        let crowded = joined
            .unread
            .iter()
            .any(|(_, e)| e.as_ref().is_some_and(is_crowded));
        if crowded {
            self.tell_helper(room, &Command::Hush);
            return Some(true);
        }
        let joined = self.rtc.joined.get(room)?;
        (joined.wrote(&Event::Speaking) || joined.wrote(&Event::BargeIn)).then_some(false)
    }

    /// Why the call in `room` is over at `now`, `leave` being why the
    /// helper's lines say to leave it; none while it goes on.
    fn call_over(&mut self, room: &str, now: f64, leave: Option<Why>) -> Option<Why> {
        let joined = self.rtc.joined.get_mut(room)?;
        let running = joined.helper.running();
        let (pane, ends, alone) = (joined.pane.clone(), joined.owner_ends, joined.alone);
        let chat = match &pane {
            None => self.state.control.as_deref() == Some(room),
            Some(pane) => self
                .state
                .own_chats
                .get(pane)
                .is_some_and(|c| c.room == room),
        };
        if !chat {
            Some(CHAT_ENDED)
        } else if leave.is_some() {
            leave
        } else if !running {
            Some(HELPER_EXITED)
        } else if now >= ends {
            Some(OWNER_EXPIRED)
        } else if alone.is_some_and(|since| due(now, since, ALONE_MAX)) {
            Some(ALONE)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::pause_mark;

    #[test]
    fn cut_stops_only_what_played_by_then() {
        let echo = ECHO_AFTER.as_secs_f64();
        let (mut playing, mut played) = (Some((10.0, 12.0)), Vec::new());
        cut_off(&mut playing, &mut played, 11.0);
        assert_eq!((playing, played), (None, vec![(10.0, 11.0 + echo, false)]));
        // A sentence that began after the cut plays on
        let (mut playing, mut played) = (Some((10.5, 12.0)), Vec::new());
        cut_off(&mut playing, &mut played, 10.0);
        assert_eq!((playing, played), (Some((10.5, 12.0)), Vec::new()));
    }

    #[test]
    fn pause_mark_in_what_was_heard_is_no_word_of_it() {
        let said = ["First, the build is green.".to_owned()];
        let heard = format!("First, the build {} is green.", pause_mark(4000));
        assert!(echoes(&heard, &said));
        assert_eq!(words(&heard), words(&said[0]));
    }

    #[test]
    fn text_without_a_full_stop_is_unfinished() {
        for text in [
            "run the tests",
            "only like",
            "and then...",
            "and then\u{2026}",
            "a, b,",
            "",
        ] {
            assert!(unfinished(text), "{text}");
        }
        for text in [
            "Run the tests.",
            "Why? ",
            "Stop!",
            "He said \"go.\"",
            "(done.)",
            "Yes.\u{201d}",
        ] {
            assert!(!unfinished(text), "{text}");
        }
    }

    #[test]
    fn cut_note_quotes_one_flat_line_of_60_characters_at_most() {
        assert_eq!(
            cut_note(Some("Run \"ls\" [now]\nin (the) <dir>.")),
            "[cut: heard up to \"Run ls now in the dir.\"]"
        );
        assert_eq!(cut_note(Some("Done.")), "[cut: heard up to \"Done.\"]");
        assert_eq!(cut_note(None), "[cut: heard nothing]");
        let long = "The build is green on every target and the tests pass on both.";
        let quoted = flat(long);
        assert_eq!(quoted.chars().count(), CUT_QUOTE_MAX);
        assert_eq!(
            quoted,
            "The build is green on every target and the tests pass on bo…"
        );
        assert_eq!(flat("“Yes”\t\u{1b}ok"), "Yes ok");
    }

    #[test]
    fn speech_is_cut_into_sentences_of_some_length() {
        assert_eq!(
            sentences("Yes. The build is green! Is it?\nDone: all of it\nok"),
            ["Yes. The build is green!", "Is it? Done: all of it ok"]
        );
        assert_eq!(
            sentences("Version 1.2 is out: see v1.2.3, at 10:30. Short."),
            ["Version 1.2 is out: see v1.2.3, at 10:30. Short."]
        );
        assert_eq!(sentences(""), Vec::<String>::new());
    }

    #[test]
    fn first_piece_is_cut_at_a_clause_within_80_characters() {
        let long = "The build is green on every target, the tests pass on both machines, \
                    and the lints are clean too. Ship it.";
        assert_eq!(
            sentences(long),
            [
                "The build is green on every target, the tests pass on both machines,",
                "and the lints are clean too. Ship it."
            ]
        );
        let unbroken =
            "Theonewordthatgoesonandonwithoutanybreakatallforovereightycharactersintotal x.";
        assert_eq!(sentences(&format!("{unbroken}0")).len(), 1);
        let short = "Short first, then more. And another sentence follows it here.";
        assert_eq!(sentences(short).len(), 2);
    }
}
