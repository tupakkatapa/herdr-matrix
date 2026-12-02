//! Calls the owner starts in a chat: the bot joins as a member of the
//! call session, and the helper carries the audio.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Bot, To, due};
use crate::helper::Helper;
use crate::matrix::{Api as _, As, CALL_EXPIRES, CallMember, Sync, unrecognized};
use crate::render::speech;
use crate::state::{Chat, sha256_hex};
use crate::voice::{Audio, no_words};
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
/// How long past its length the bot waits for its last line in a call
const LAST_LINE_MARGIN: Duration = Duration::from_secs(1);

/// Why the bot leaves a call: as the journal says it, and as the chat
/// says it after "I left the call: "; none when the owner need not know.
#[derive(Clone, Copy)]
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
    said: None,
};
const OWNER_EXPIRED: Why = Why {
    log: "the owner's membership expired",
    said: None,
};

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
    /// The delayed leave, and when it was last put off
    delay: Option<String>,
    restarted: f64,
    /// The bot's membership, when it was first put, and when last
    membership: Value,
    since: f64,
    renewed: f64,
    helper: Box<dyn Helper>,
    /// Where the helper writes what it hears, and the bot what it says
    dir: PathBuf,
    /// The files the helper is to say, each with the characters it says
    saying: Vec<(PathBuf, usize)>,
    /// The lines of the helper that the bot took while it spoke, to act on
    /// at the next look
    unread: Vec<String>,
    /// How many files the bot wrote to be said
    written: u64,
    /// Since when no one else is in the call, as the helper last said
    alone: Option<f64>,
    /// What the journal said once for this call
    logged: BTreeSet<&'static str>,
}

impl Joined {
    fn by(&self) -> As<'_> {
        by(self.user.as_deref())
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
    /// The owner's memberships the bot failed to join or left, by room and
    /// state key, until they end
    refused: BTreeSet<(String, String)>,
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

/// The fewest characters of a piece of speech that the voice makes alone
const SENTENCE_MIN: usize = 20;

/// `said` in sentences, to speak one by one: cut after `.`, `!`, `?` or `:`
/// before whitespace, and at each line end; a piece shorter than
/// [`SENTENCE_MIN`] goes with the next, the last with the one before.
fn sentences(said: &str) -> Vec<String> {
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

fn calls_off() -> Error {
    Error::Setting("calls are off: set call.enable".into())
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
        let key = (room.to_owned(), member.state_key.clone());
        let ours = self
            .rtc
            .joined
            .get(room)
            .is_some_and(|j| j.owner_key == member.state_key);
        if !member.active(self.now()) {
            self.rtc.refused.remove(&key);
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
                self.hang_up(room, why);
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
        if self.waits(&label, JOIN_MAX) {
            return;
        }
        match self.join_call(room, chat.as_ref(), pane.as_deref(), &me, &member) {
            // `record` keeps the failure, logs it and sets the wait
            Err(err) if passing(&err) => {
                let said = format!(
                    "Could not join the call yet: {err}. I try again while you are in the call."
                );
                let first = !self.retries.contains_key(&label);
                self.record(&label, self.now(), Err(err));
                if first {
                    self.notice(&said, To::chat(chat.as_ref()));
                }
                return;
            }
            Err(err) => {
                self.rtc.refused.insert((room.to_owned(), member.state_key));
                self.failed("join the call", &err, To::chat(chat.as_ref()));
            }
            Ok(()) => {
                self.record(&label, self.now(), Ok(()));
            }
        }
        self.stop_waiting(room);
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
                "its service {named} is not call.serviceUrl"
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
        let service = self.service(&content)?;
        let by = by(chat.map(|c| c.user.as_str()));
        let token = self.matrix.openid(me, by)?;
        let ask = json!({"room": room, "openid_token": token, "device_id": DEVICE});
        let calls = self.deps.calls.as_ref().ok_or_else(calls_off)?;
        let sfu = (calls.post)(&format!("{service}/sfu/get"), &ask)?;
        let (Some(url), Some(jwt)) = (sfu["url"].as_str(), sfu["jwt"].as_str()) else {
            return Err(Error::Tool("the call service gave no url and jwt".into()));
        };
        let dir = self
            .deps
            .files
            .join("calls")
            .join(&sha256_hex(room.as_bytes())[..16]);
        files::private_dir(&dir)?;
        let prefix = format!("{}:", self.deps.owner);
        let start = json!({"url": url, "token": jwt, "owner": prefix, "dir": dir});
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
        self.log(&format!("{} call joined", place(pane, room)));
        let now = self.now();
        self.rtc.joined.insert(
            room.to_owned(),
            Joined {
                pane: pane.map(str::to_owned),
                user: chat.map(|c| c.user.clone()),
                me: me.to_owned(),
                owner_key: owner.state_key.clone(),
                owner_ends: owner.ends,
                delay,
                restarted: now,
                membership: mine,
                since: now,
                renewed: now,
                helper,
                dir,
                saying: Vec::new(),
                unread: Vec::new(),
                written: 0,
                alone: None,
                logged: BTreeSet::new(),
            },
        );
        let said = match (self.deps.transcribe.is_some(), self.deps.speak.is_some()) {
            (true, true) => "Joined the call: I hear you and say each answer.",
            (true, false) => "Joined the call: I hear you; answers come as text only.",
            (false, _) => "Joined the call, but I cannot hear you: set transcribe.model.",
        };
        self.notice(said, To::chat(chat).quiet());
        Ok(())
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
    /// and ends the membership.
    pub(super) fn hang_up(&mut self, room: &str, why: &str) {
        let Some(mut joined) = self.rtc.joined.remove(room) else {
            return;
        };
        joined.helper.stop();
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
        let chat = self.call_chat(pane.as_deref());
        let said = format!("I left the call: {told}");
        self.say_last(room, &said);
        self.rtc.refused.insert((room.to_owned(), owner_key));
        self.hang_up(room, why.log);
        if pane.is_none() || chat.is_some() {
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
        let spoken = speak(&speech(text), Audio::Wav);
        let (file, ms) = match spoken.and_then(|(wav, ms)| Ok((self.write_say(room, &wav)?, ms))) {
            Ok(written) => written,
            Err(err) => {
                let at = self.call_at(room);
                self.log(&format!("error: {at} call say: {err}"));
                return;
            }
        };
        if !self.tell_helper(room, &json!({"say": file})) {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(ms) + LAST_LINE_MARGIN;
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        while Instant::now() < deadline && joined.helper.running() {
            let said = joined.helper.lines().iter().any(|line| {
                serde_json::from_str::<Value>(line)
                    .is_ok_and(|e| e["event"] == "said" && e["path"] == json!(file))
            });
            if said {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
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
            let now = self.now();
            let leave = self.helper_lines(&room, now);
            if let Some(why) = self.call_over(&room, now, leave) {
                self.leave_call(&room, why);
            }
            if !self
                .rtc
                .joined
                .get(&room)
                .is_some_and(|j| due(now, j.restarted, RESTART_EVERY))
            {
                continue;
            }
            self.put_off(&room);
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

    /// Puts off the delayed leave of the call in `room`. When the
    /// homeserver already sent it, the bot puts its membership back, else
    /// leaves the call.
    fn put_off(&mut self, room: &str) {
        let now = self.now();
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        joined.restarted = now;
        let Some(id) = joined.delay.clone() else {
            return;
        };
        let (user, at) = (joined.user.clone(), place(joined.pane.as_deref(), room));
        let Err(err) = self.matrix.delayed(&id, by(user.as_deref()), "restart") else {
            return;
        };
        if !lost(&err) {
            self.log(&format!("error: {at} call: {err}"));
            return;
        }
        self.put_back(room, true);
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
            if let Some(joined) = self.rtc.joined.get_mut(room) {
                joined.delay = delay;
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
        let mut lines = std::mem::take(&mut joined.unread);
        lines.extend(joined.helper.lines());
        let at = place(joined.pane.as_deref(), room);
        let events: Vec<Value> = lines
            .iter()
            .map(|line| serde_json::from_str(line).unwrap_or_default())
            .collect();
        let mut counts = events
            .iter()
            .filter(|e| e["event"] == "participants")
            .filter_map(|e| e["count"].as_u64());
        // The owner is the one participant the bot expects
        let crowded = counts.clone().any(|n| n > 1);
        if let Some(n) = counts.next_back() {
            joined.alone = (n == 0).then(|| joined.alone.unwrap_or(now));
        }
        let mut leave = crowded.then_some(CROWDED);
        for (line, event) in lines.iter().zip(&events) {
            let path = event["path"].as_str().unwrap_or_default();
            match event["event"].as_str() {
                Some("heard") if crowded => {}
                Some("heard") => self.heard(room, Path::new(path)),
                Some("said") => self.said(room, Path::new(path)),
                Some("barge_in") => self.barged_in(room),
                Some("participants") if event["count"].as_u64().is_some_and(|n| n > 1) => {}
                other => {
                    if other == Some("left") {
                        leave = leave.or(Some(HELPER_LEFT));
                    }
                    self.log(&format!("{at} call helper: {line}"));
                }
            }
        }
        leave
    }

    /// The helper of the call in `room` heard the owner say what the wav
    /// `path` holds: whisper hears it, the file goes, and the bot handles
    /// it as a voice message. A path that is not a regular file in the
    /// call's directory, such as a symlink, is refused; a transcript
    /// without words is dropped.
    fn heard(&mut self, room: &str, path: &Path) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        if path.parent() != Some(joined.dir.as_path())
            || !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
        {
            let dir = joined.dir.display();
            self.log(&format!(
                "error: {at} call: {} is not a file in {dir}",
                path.display()
            ));
            return;
        }
        self.put_off(room);
        let heard = self.deps.transcribe.as_ref().map(|hear| hear(path));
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
        match heard {
            Err(err) => self.failed("hear what you said", &err, To::chat(chat.as_ref())),
            Ok(text) if no_words(&text) => {}
            Ok(text) => {
                self.log(&format!("{at} call heard {}", text.chars().count()));
                self.said_in_call(&text, chat.as_ref(), pane.as_deref());
            }
        }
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
        let (file, chars) = joined.saying.remove(i);
        let at = place(joined.pane.as_deref(), room);
        if let Err(err) = files::remove(&file) {
            self.log(&format!("error: {}: {err}", file.display()));
        }
        self.log(&format!("{at} call said {chars}"));
    }

    /// The owner spoke over the helper of the call in `room`, which
    /// dropped what it was to say: the files of it go.
    fn barged_in(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let hushed = std::mem::take(&mut joined.saying);
        let at = place(joined.pane.as_deref(), room);
        for (file, _) in hushed {
            if let Err(err) = files::remove(&file) {
                self.log(&format!("error: {}: {err}", file.display()));
            }
        }
        self.log(&format!("{at} call barge-in"));
    }

    /// Writes `line` to the helper of the call in `room`; true when it took
    /// it. A failure is logged once a call.
    fn tell_helper(&mut self, room: &str, line: &Value) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        let Err(err) = joined.helper.send(line) else {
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

    /// The room of `chat` while the bot is in a call there.
    fn call_room(&self, chat: Option<&Chat>) -> Option<String> {
        let (room, _) = self.room(chat).ok()?;
        self.rtc.joined.contains_key(&room).then_some(room)
    }

    /// Plays the cue that the agent works in the call in the room of
    /// `chat`, if the bot is in one.
    pub(super) fn call_cue(&mut self, chat: Option<&Chat>) {
        if let Some(room) = self.call_room(chat) {
            self.tell_helper(&room, &json!({"cue": "working"}));
        }
    }

    /// Says `text` in the call in the room of `chat`, as a spoken answer
    /// says it, whatever `!speak` says; true when the bot is in a call
    /// there. Each sentence goes to the helper as soon as it is spoken, so
    /// the first plays while the next are made; a barge-in drops the
    /// sentences not yet sent. Without a voice it says nothing, which the
    /// journal says once a call. A failure is logged, and drops the rest.
    pub(super) fn call_say(&mut self, chat: Option<&Chat>, text: &str) -> bool {
        let Some(room) = self.call_room(chat) else {
            return false;
        };
        let said = speech(text);
        if said.is_empty() {
            return true;
        }
        if self.deps.speak.is_none() {
            self.call_once(&room, "no voice; answers come as text only");
            return true;
        }
        for sentence in sentences(&said) {
            self.put_off(&room);
            let Some(speak) = self.deps.speak.as_ref() else {
                break;
            };
            let spoken = speak(&sentence, Audio::Wav);
            if self.helper_unread(&room) {
                break;
            }
            let file = match spoken.and_then(|(wav, _)| self.write_say(&room, &wav)) {
                Ok(file) => file,
                Err(err) => {
                    let at = self.call_at(&room);
                    self.log(&format!("error: {at} call say: {err}"));
                    self.speak_failed(&err, To::chat(chat));
                    break;
                }
            };
            let say = json!({"say": file});
            if let Some(joined) = self.rtc.joined.get_mut(&room) {
                joined.saying.push((file, sentence.chars().count()));
            }
            if !self.tell_helper(&room, &say) {
                break;
            }
        }
        true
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

    /// Keeps the lines the helper of the call in `room` wrote since the last
    /// look for the next; true when one is a barge-in.
    fn helper_unread(&mut self, room: &str) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        let lines = joined.helper.lines();
        let barged = lines.iter().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|event| event["event"] == "barge_in")
        });
        joined.unread.extend(lines);
        barged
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
}
