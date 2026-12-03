//! Calls the owner starts in a chat: the bot joins as a member of the
//! call session, and the helper carries the audio.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::inbound::{failure, typed};
use super::{Bot, Here, RETRY_FIRST, To, due};
use crate::helper::{Command, Event, Helper, Join, Keepalive, Tone, UTTERANCE_END, UTTERANCE_MAX};
use crate::herdr::Agent;
use crate::matrix::{Api as _, As, CALL_EXPIRES, CallMember, Sync, unrecognized};
use crate::render::{Speech, speech};
use crate::state::{self, Chat, InCall, sha256_hex};
use crate::voice::{Audio, Runs, no_words};
use crate::{Error, Result, files};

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
    /// The files the helper is to say, each with the sentence it says
    saying: Vec<(PathBuf, String)>,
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
    /// What the owner said that waits for his silence, and when it goes
    kept: Option<(String, f64)>,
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
    /// True while the helper plays ducked, as the owner spoke over it,
    /// until what he said decides
    ducked: bool,
    /// The answers to prompts from the machine, and of turns that started
    /// outside the bot, that wait for a quiet moment
    later: Vec<Later>,
}

/// A text to say at a quiet moment, and the pane of its agent when the
/// chat did not show it.
struct Later {
    text: String,
    unshown: Option<String>,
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

/// When the stages of a call turn ended, in seconds on the bot's clock;
/// none for one that did not come. The journal says them in ms.
#[derive(Clone, Default)]
pub(super) struct Times {
    /// The end of the owner's last utterance, when the helper wrote it,
    /// and when the bot read that
    spoke: f64,
    wrote: Option<f64>,
    read: f64,
    /// The runs that heard the utterances, and the time they took
    runs: Runs,
    hear: f64,
    /// When the prompt went to herdr, and when it was there
    asked: f64,
    delivered: f64,
    /// When the bot read the first message of the turn, last saw the agent
    /// stop, and ended the turn
    pub(super) first: Option<f64>,
    /// When the first sentence of the progress message that the call said
    /// went to the helper
    progress: Option<f64>,
    pub(super) stopped: Option<f64>,
    pub(super) ended: Option<f64>,
    /// How long the voice took for the first sentence, and for all
    voice: Option<(f64, f64)>,
    /// When the first sentence went to the helper
    said: Option<f64>,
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
            format!("hear={}", span(Some(0.0), Some(self.hear))),
            format!("wait={}", span(Some(self.spoke), Some(self.asked))),
            format!("deliver={}", span(Some(self.asked), Some(self.delivered))),
            format!("first={}", span(Some(self.delivered), self.first)),
            format!("progress={}", span(Some(self.delivered), self.progress)),
            format!("end={}", span(Some(self.delivered), self.ended)),
            format!("sure={}", span(self.stopped, self.ended)),
            format!("voice={}/{}", span(Some(0.0), first), span(Some(0.0), all)),
            format!("play={}", span(self.ended, self.said)),
            format!("total={}", span(Some(self.spoke), self.said)),
        ]
        .join(" ")
    }
}

impl Joined {
    fn by(&self) -> As<'_> {
        by(self.user.as_deref())
    }

    /// Drops the texts that wait for a quiet moment: those that the chat
    /// did not show, to post there.
    fn drop_later(&mut self) -> Vec<Unsaid> {
        std::mem::take(&mut self.later)
            .into_iter()
            .filter_map(|later| {
                later.unshown.map(|pane| Unsaid {
                    text: later.text,
                    pane,
                    files: Vec::new(),
                })
            })
            .collect()
    }

    /// True while the owner neither speaks nor makes a sound that may
    /// become speech.
    fn quiet(&self) -> bool {
        self.speaking.is_none() && self.rising.is_none()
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

/// True for one word that only shows that the owner listens, the bot
/// `playing` or not.
fn filler(text: &str, playing: bool) -> bool {
    let word = text
        .trim()
        .trim_matches(|c: char| c.is_ascii_punctuation() && c != '-')
        .to_lowercase();
    FILLERS.contains(&word.as_str()) || playing && NODS.contains(&word.as_str())
}

/// The words of `text`, in lower case, without punctuation.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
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

    /// Removes the files of the calls of an earlier run, once a run.
    pub(super) fn start_calls(&mut self) {
        if std::mem::replace(&mut self.rtc.started, true) {
            return;
        }
        let dir = self.deps.files.join("calls");
        if let Err(err) = files::remove_dir(&dir) {
            self.log(&format!("error: {}: {err}", dir.display()));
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
        let hears = self.deps.transcribe.is_some();
        let voiced = self.deps.speak.is_some();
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
        let ready = hear_ready && (!voiced || voice_ready);
        let chat = self.call_chat(pane.as_deref());
        let to = To::chat(chat.as_ref());
        self.notice(&said, if ready || !hears { to.quiet() } else { to });
        let name = match &pane {
            Some(pane) => self.known_name(pane),
            None => self.attached(&self.listed).map(|a| a.name.clone()),
        };
        let greeting = match name {
            Some(name) => format!("Hello. You talk to {name}."),
            None => self.no_agent_line().to_owned(),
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
        if !self.state.asked.contains_key(&a.pane_id) {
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
        let start = self.helper_join(room, by, me, &content)?;
        let dir = start.dir.clone();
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
                ducked: false,
                later: Vec::new(),
            },
        );
        Ok(())
    }

    /// The join line of a helper for the call in `room` that `content`, a
    /// membership, names, for `me` as `by`: a token of the call's service
    /// for the media server.
    fn helper_join(&mut self, room: &str, by: As, me: &str, content: &Value) -> Result<Join> {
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
            dir: self
                .deps
                .files
                .join("calls")
                .join(&sha256_hex(room.as_bytes())[..16]),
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
            self.log(&format!("{at} call: {}; it starts again", why.log));
            return true;
        };
        if !due(now, down, RESPAWN_AFTER) {
            return true;
        }
        let (user, me, content) = (
            joined.user.clone(),
            joined.me.clone(),
            joined.membership.clone(),
        );
        let started = self
            .helper_join(room, by(user.as_deref()), &me, &content)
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
        (joined.down, joined.respawned) = (None, true);
        joined.unread.clear();
        true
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
        let Some(mut joined) = self.rtc.joined.remove(room) else {
            return;
        };
        joined.keeper = None;
        joined.helper.stop();
        joined.pull();
        for (_, event) in std::mem::take(&mut joined.unread) {
            if let Some(Event::Said { path }) = event {
                joined.played(&path);
            }
        }
        let mut unsaid = std::mem::take(&mut joined.unsaid);
        unsaid.extend(joined.drop_later());
        let kept = joined.kept.take();
        let key = state_key(&joined.me, DEVICE);
        self.end_membership(room, joined.by(), &key, joined.delay.as_deref());
        let at = place(joined.pane.as_deref(), room);
        if let Err(err) = files::remove_dir(&joined.dir) {
            self.log(&format!(
                "error: {at} call: {}: {err}",
                joined.dir.display()
            ));
        }
        self.log(&format!("{at} call left: {why}"));
        self.post_unsaid(room, joined.pane.as_deref(), unsaid, true);
        if let Some((text, _)) = kept {
            self.post_unheard(room, joined.pane.as_deref(), &text);
        }
        self.save_calls();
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
    /// ended, while the chat of the call is in `room`.
    fn post_unheard(&mut self, room: &str, pane: Option<&str>, text: &str) {
        let chat = self.call_chat(pane);
        if !self.room(chat.as_ref()).is_ok_and(|(r, _)| r == room) {
            return;
        }
        let here = std::mem::replace(&mut self.here, Here::Main);
        let posted = self
            .echo(text, None, chat.as_ref(), true)
            .and_then(|_| self.say("Not sent: the call ended.", To::chat(chat.as_ref()).quiet()));
        if let Err(err) = posted {
            self.log(&format!("error: notice: {err}"));
        }
        self.here = here;
    }

    /// Leaves the call in `room` that the owner ended, as `hang_up` does.
    /// What the bot kept of what he said goes to the agent: he finished
    /// speaking.
    fn owner_ended(&mut self, room: &str, why: &str) {
        let kept = self
            .rtc
            .joined
            .get_mut(room)
            .and_then(|j| Some((j.pane.clone(), j.kept.take()?.0)));
        self.hang_up(room, why);
        if let Some((pane, text)) = kept {
            self.deliver_heard(&text, pane.as_deref());
        }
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

    /// Tries again the joins that wait; acts on what the helpers wrote;
    /// leaves each call whose chat ended, whose helper left or exited, or
    /// whose owner's membership expired; puts off the delayed leaves that
    /// are due, and renews the memberships that are.
    pub(super) fn keep_calls(&mut self) {
        let waiting: Vec<String> = self.rtc.waiting.keys().cloned().collect();
        for room in waiting {
            self.try_join(&room);
        }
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
                Some(Event::Heard { path, end, at }) => self.heard(room, &path, end, at, now),
                Some(Event::Speaking) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        (joined.speaking, joined.rising) = (Some(now), None);
                    }
                }
                Some(Event::Rising) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.rising = Some(now);
                    }
                }
                Some(Event::Fizzled) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.rising = None;
                    }
                }
                Some(Event::Said { path }) => self.said(room, &path),
                Some(Event::Failed { path }) => {
                    self.log(&format!("{at} call helper: {line}"));
                    self.not_said(room, &path);
                }
                Some(Event::BargeIn) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.ducked = true;
                    }
                    self.log(&format!("{at} call barge-in"));
                }
                Some(event) if is_crowded(&event) => {}
                Some(Event::Error { message }) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.speaking = None;
                        joined.last_error = Some(message.clone());
                        if !joined.ready {
                            joined.error = Some(message);
                        }
                    }
                    self.barge_in_decided(room, false);
                    self.log(&format!("{at} call helper: {line}"));
                }
                Some(Event::Lost) => {
                    if let Some(joined) = self.rtc.joined.get_mut(room) {
                        joined.speaking = None;
                    }
                    self.barge_in_decided(room, false);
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
    /// `path` holds, as its `heard` line, which the bot read at `read`,
    /// says: the utterance ended at `end`, and the helper wrote the line at
    /// `wrote`, in ms. whisper hears it, the file goes, and the bot keeps
    /// the text. The utterance ended when the helper stamped, else the
    /// silence that ends an utterance before `read`. A path that is not a
    /// regular file in the call's directory, such as a symlink, is refused;
    /// a transcript without words is dropped.
    fn heard(&mut self, room: &str, path: &Path, end: Option<f64>, wrote: Option<f64>, read: f64) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let end = stamp(end, read).unwrap_or(read - joined.end_lag);
        joined.speaking = None;
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        if path.parent() != Some(joined.dir.as_path())
            || !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
        {
            let dir = joined.dir.clone();
            self.log(&format!(
                "error: {at} call: {} is not a file in {}",
                path.display(),
                dir.display()
            ));
            return;
        }
        let started = self.now();
        let heard = self.deps.transcribe.as_ref().map(|hear| hear(path, true));
        let took = self.now() - started;
        if let Err(err) = files::remove(path) {
            self.log(&format!("error: {}: {err}", path.display()));
        }
        let Some(heard) = heard else {
            self.call_once(room, "no transcriber; nothing said in it is heard");
            return;
        };
        let chat = pane
            .as_ref()
            .and_then(|p| self.state.own_chats.get(p))
            .cloned();
        if pane.is_some() && chat.is_none() {
            return;
        }
        let drop = heard
            .as_ref()
            .is_ok_and(|(text, _)| text.split_whitespace().count() > 2 || typed(text).1);
        let playing = self
            .rtc
            .joined
            .get(room)
            .is_some_and(|j| j.ducked || !j.saying.is_empty());
        self.barge_in_decided(room, drop);
        match heard {
            Err(err) => {
                if self.call_failed(chat.as_ref(), "hear", "I could not hear that.") {
                    self.failed("hear what you said", &err, To::chat(chat.as_ref()));
                } else {
                    self.log(&format!("error: {err}"));
                }
            }
            Ok((text, _)) if no_words(&text) => {}
            Ok((text, _)) if filler(&text, playing) && !self.call_asks(room) => {
                self.log(&format!("{at} call heard a filler"));
            }
            Ok((text, _)) if self.own_voice(room, &text, end) => {
                self.log(&format!("{at} call heard its own voice"));
            }
            Ok((text, runs)) => {
                self.log(&format!("{at} call heard {}", text.chars().count()));
                if let Some(joined) = self.rtc.joined.get_mut(room) {
                    let times = &mut joined.hearing;
                    (times.spoke, times.read) = (end, read);
                    times.wrote = stamp(wrote, read);
                    times.runs.add(&runs);
                    times.hear += took;
                }
                self.keep_heard(room, &text, end);
            }
        }
    }

    /// Keeps `text`, which the owner said in the call in `room` until
    /// `end`, after what it keeps, with a space: it goes to the agent once
    /// he was silent for the silence of `Calls` from `end`, the longer one
    /// when it ends with no full stop. The helper says at once that a sound
    /// rises, which holds the text until it fizzles or is heard, so a pause
    /// as long as the silence holds the text. A key alone goes at once
    /// while the agent of the call waits on a choice.
    fn keep_heard(&mut self, room: &str, text: &str, end: f64) {
        let pane = match self.rtc.joined.get(room).map(|j| j.pane.clone()) {
            Some(Some(pane)) => Some(pane),
            Some(None) => self.attached(&self.listed).map(|a| a.pane_id.clone()),
            None => return,
        };
        let asked = pane.is_some_and(|p| self.state.asked.contains_key(&p));
        let Some(calls) = self.deps.calls.as_ref() else {
            return;
        };
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let (typed, became) = typed(text);
        let text = match joined.kept.take() {
            None if asked && became && !typed.starts_with('!') => {
                let pane = joined.pane.clone();
                self.deliver_heard(text, pane.as_deref());
                return;
            }
            None => text.to_owned(),
            Some((kept, _)) => format!("{} {}", kept.trim_end(), text.trim_start()),
        };
        let silence = if unfinished(&text) {
            calls.unfinished_silence
        } else {
            calls.silence
        };
        joined.kept = Some((text, end + silence.as_secs_f64()));
    }

    /// True when `text`, which the owner's microphone in the call in `room`
    /// heard until `end`, is what the bot says there, or said up to
    /// `ECHO_AFTER` before.
    fn own_voice(&self, room: &str, text: &str, end: f64) -> bool {
        let Some(joined) = self.rtc.joined.get(room) else {
            return false;
        };
        let mut said: Vec<String> = joined.saying.iter().map(|(_, s)| s.clone()).collect();
        if end <= joined.echo.0 {
            said.extend(joined.echo.1.iter().cloned());
        }
        echoes(text, &said)
    }

    /// True while the helper of the call in the room of `chat` has
    /// something of the bot to play.
    pub(super) fn call_plays(&self, chat: Option<&Chat>) -> bool {
        self.call_room(chat)
            .and_then(|room| self.rtc.joined.get(&room))
            .is_some_and(|joined| !joined.saying.is_empty())
    }

    /// True while the agent of the call in `room` waits on a choice.
    fn call_asks(&self, room: &str) -> bool {
        let pane = match self.rtc.joined.get(room).map(|j| j.pane.clone()) {
            Some(Some(pane)) => Some(pane),
            Some(None) => self.attached(&self.listed).map(|a| a.pane_id.clone()),
            None => None,
        };
        pane.is_some_and(|p| self.state.asked.contains_key(&p))
    }

    /// The owner spoke over the helper of the call in `room`, which plays
    /// ducked: what he said decides. When it `drop`s the answer, the helper
    /// hushes, else it plays on at full volume.
    fn barge_in_decided(&mut self, room: &str, drop: bool) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if !std::mem::replace(&mut joined.ducked, false) {
            return;
        }
        if drop {
            self.tell_helper(room, &Command::Hush);
            self.barged_in(room);
        } else {
            self.tell_helper(room, &Command::Resume);
        }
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
        if joined.speaking.is_some_and(|since| due(now, since, margin)) {
            joined.speaking = None;
            let at = place(joined.pane.as_deref(), room);
            self.log(&format!("{at} call: the helper heard no end of the speech"));
            self.barge_in_decided(room, false);
        }
    }

    /// Gives the helper of the call in `room` the files to say that waited
    /// for the owner to stop speaking, once he did and what he said did not
    /// drop them. One it does not take goes to the chat with its answer.
    fn say_held(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if joined.speaking.is_some() || joined.ducked {
            return;
        }
        for file in std::mem::take(&mut joined.held) {
            if !self.tell_helper(room, &Command::Say(file.clone())) {
                self.not_said(room, &file);
            }
        }
    }

    /// Gives the agent what the bot keeps of what the owner said in the
    /// call in `room`, when he was silent long enough at `now`, the time
    /// the bot read the helper's lines.
    fn deliver_kept(&mut self, room: &str, now: f64) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if !joined.quiet() || !joined.kept.as_ref().is_some_and(|(_, at)| now >= *at) {
            return;
        }
        let pane = joined.pane.clone();
        if let Some((text, _)) = joined.kept.take() {
            self.deliver_heard(&text, pane.as_deref());
        }
    }

    /// Gives the agent `text`, which the owner said in a call in the own
    /// chat of the agent in `pane`, or in the main chat; dropped when that
    /// own chat ended.
    fn deliver_heard(&mut self, text: &str, pane: Option<&str>) {
        let chat = self.call_chat(pane);
        if pane.is_some() && chat.is_none() {
            return;
        }
        self.said_in_call(text, chat.as_ref(), pane);
    }

    /// How long until what the owner said in a call goes to the agent;
    /// none while the bot keeps nothing, or he speaks or makes a sound.
    #[must_use]
    pub fn heard_due(&self) -> Option<Duration> {
        let now = self.now();
        self.rtc
            .joined
            .values()
            .filter(|j| j.quiet())
            .filter_map(|j| j.kept.as_ref())
            .map(|(_, at)| Duration::try_from_secs_f64(at - now).unwrap_or_default())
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
        (times.asked, times.delivered) = (asked, now);
        joined.turn = Some(times);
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
    /// ended, if the bot did not yet.
    pub(super) fn call_turn_over(&mut self, chat: Option<&Chat>) {
        if let Some(room) = self.call_room(chat) {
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
        let Some(i) = joined.saying.iter().position(|(file, _)| file == path) else {
            return;
        };
        let (file, _) = joined.saying.remove(i);
        let (unsaid, kept): (Vec<Unsaid>, Vec<Unsaid>) = std::mem::take(&mut joined.unsaid)
            .into_iter()
            .partition(|unsaid| unsaid.files.contains(&file));
        joined.unsaid = kept;
        let pane = joined.pane.clone();
        if let Err(err) = files::remove(&file) {
            self.log(&format!("error: {}: {err}", file.display()));
        }
        self.post_unsaid(room, pane.as_deref(), unsaid, false);
    }

    /// The helper of the call in `room` said the file `path` the bot gave
    /// it: the file goes.
    fn said(&mut self, room: &str, path: &Path) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(i) = joined.saying.iter().position(|(file, _)| file == path) else {
            return;
        };
        let (file, sentence) = joined.saying.remove(i);
        let chars = sentence.chars().count();
        let until = self.now() + ECHO_AFTER.as_secs_f64();
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        if joined.echo.0 < until - ECHO_AFTER.as_secs_f64() {
            joined.echo.1.clear();
        }
        joined.echo = (until, std::mem::take(&mut joined.echo.1));
        joined.echo.1.push(sentence);
        joined.played(&file);
        let at = place(joined.pane.as_deref(), room);
        if let Err(err) = files::remove(&file) {
            self.log(&format!("error: {}: {err}", file.display()));
        }
        self.log(&format!("{at} call said {chars}"));
    }

    /// What the owner said over the helper of the call in `room` dropped
    /// what it was to say: the files of it go, and the answers it did not
    /// say whole go to the chat.
    fn barged_in(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let hushed = std::mem::take(&mut joined.saying);
        let mut unsaid = std::mem::take(&mut joined.unsaid);
        unsaid.extend(joined.drop_later());
        joined.held.clear();
        let pane = joined.pane.clone();
        for (file, _) in hushed {
            if let Err(err) = files::remove(&file) {
                self.log(&format!("error: {}: {err}", file.display()));
            }
        }
        self.post_unsaid(room, pane.as_deref(), unsaid, true);
    }

    /// Writes `line` to the helper of the call in `room`; true when it took
    /// it. A failure is logged once a call.
    fn tell_helper(&mut self, room: &str, command: &Command) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        let Err(err) = joined.helper.send(command) else {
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
        let voiced = self.deps.speak.is_some();
        if voiced && self.voice_ready() {
            self.tell_helper(&room, &Command::Cue(Tone::Notice));
            self.call_say(chat, line);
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
        self.deps.speak.is_some()
            && self.call_room(chat).is_some()
            && (chat.is_some()
                || self
                    .attached(&self.listed)
                    .is_some_and(|x| x.pane_id == a.pane_id))
    }

    /// Keeps `text`, the answer to a prompt from the machine or of a turn
    /// that started outside the bot, to say in the call in the room of
    /// `chat` at a quiet moment; `unshown` names the pane of its agent when
    /// the chat did not show it. False when the bot is in no call there.
    pub(super) fn call_later(
        &mut self,
        chat: Option<&Chat>,
        text: &str,
        unshown: Option<String>,
    ) -> bool {
        let Some(joined) = self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
        else {
            return false;
        };
        joined.later.push(Later {
            text: text.to_owned(),
            unshown,
        });
        true
    }

    /// Says the first answer to a prompt from the machine that waits in the
    /// call in `room`, while it is quiet there: the owner does not speak,
    /// the bot keeps nothing that he said, the helper has nothing to play,
    /// and no turn that the owner started in the call waits for its answer.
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
        let chat = self.call_chat(pane.as_deref());
        match later.unshown {
            Some(of) => {
                self.call_answer(chat.as_ref(), &of, &later.text, true);
            }
            None => {
                self.call_say(chat.as_ref(), &later.text);
            }
        }
    }

    /// Says `text`, the answer of the agent in `pane` to what the owner
    /// said in the call in the room of `chat`, or the first progress
    /// message of that turn, in that call; false when the bot is in no
    /// call there. The chat gets the text once when the call does not
    /// carry all of it: at once, to notify, when the voice leaves some of
    /// it out or fails; quietly when a barge-in or the end of the call
    /// comes before the helper said it. With `ends`, the text ends the
    /// turn, whose times the journal gets.
    pub(super) fn call_answer(
        &mut self,
        chat: Option<&Chat>,
        pane: &str,
        text: &str,
        ends: bool,
    ) -> bool {
        let Some(told) = self.call_speak(chat, text, ends) else {
            return false;
        };
        let unsaid = Unsaid {
            text: text.to_owned(),
            pane: pane.to_owned(),
            files: told.files,
        };
        match self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
        {
            Some(joined) if told.whole => joined.unsaid.push(unsaid),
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
    pub(super) fn call_say(&mut self, chat: Option<&Chat>, text: &str) -> Option<Told> {
        self.call_speak(chat, text, true)
    }

    /// `call_say`; the journal gets the times of the call turn only when
    /// `ends`.
    pub(super) fn call_speak(
        &mut self,
        chat: Option<&Chat>,
        text: &str,
        ends: bool,
    ) -> Option<Told> {
        let room = self.call_room(chat)?;
        let Speech { said, left_out } = speech(text);
        let mut told = Told {
            files: Vec::new(),
            whole: false,
        };
        if said.is_empty() {
            return Some(told);
        }
        if self.deps.speak.is_none() {
            self.call_once(&room, "no voice; answers come as text only");
            return Some(told);
        }
        for sentence in sentences(&said) {
            told.whole = false;
            let Some(speak) = self.deps.speak.as_ref() else {
                break;
            };
            let started = self.now();
            let spoken = speak(&sentence, Audio::Wav);
            let took = self.now() - started;
            let over = self.helper_unread(&room);
            if over == Some(true) {
                break;
            }
            let file = match spoken.and_then(|(wav, _)| self.write_say(&room, &wav)) {
                Ok(file) => file,
                Err(err) => {
                    let at = self.call_at(&room);
                    self.log(&format!("error: {at} call say: {err}"));
                    self.tell_helper(&room, &Command::Cue(Tone::Failed));
                    let first = self
                        .rtc
                        .joined
                        .get_mut(&room)
                        .is_some_and(|joined| joined.told.insert("voice"));
                    if first {
                        let said = failure("speak the answer", &err);
                        self.notice(&said, To::chat(chat).quiet());
                    }
                    break;
                }
            };
            let speaking = over == Some(false)
                || self
                    .rtc
                    .joined
                    .get(&room)
                    .is_some_and(|j| j.speaking.is_some() || j.ducked);
            if !speaking && !self.tell_helper(&room, &Command::Say(file.clone())) {
                if let Err(err) = files::remove(&file) {
                    self.log(&format!("error: {}: {err}", file.display()));
                }
                break;
            }
            if let Some(joined) = self.rtc.joined.get_mut(&room) {
                if speaking {
                    joined.held.push(file.clone());
                }
                joined.saying.push((file.clone(), sentence.clone()));
            }
            told.files.push(file);
            told.whole = !left_out;
            let now = self.now();
            match self.rtc.joined.get_mut(&room).and_then(|j| j.turn.as_mut()) {
                Some(times) if ends => {
                    let (first, all) = times.voice.unwrap_or((took, 0.0));
                    times.voice = Some((first, all + took));
                    times.said.get_or_insert(now);
                }
                Some(times) => {
                    times.progress.get_or_insert(now);
                }
                None => {}
            }
        }
        if ends {
            self.log_turn(&room);
        }
        Some(told)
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
        // A new file: the helper can write in the directory, and a symlink
        // it left there may point anywhere
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)?;
        out.write_all(wav)?;
        Ok(file)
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
