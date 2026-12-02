//! Calls the owner starts in a chat: the bot joins as a member of the
//! call session, and the helper carries the audio.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Bot, To, due};
use crate::call::Helper;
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
/// Why the bot leaves a call when it cannot put back its membership
const LOST: &str = "the membership was lost";
/// The longest wait before the bot tries again to join a call
const JOIN_MAX: Duration = Duration::from_mins(1);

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
    /// The bot's membership, and when it was last put
    membership: Value,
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
    /// The owner's memberships the bot failed to join, by room and state
    /// key, until they end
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

/// True for a failure that may pass: the homeserver cannot be reached or
/// fails, or the call service fails in any way.
fn passing(err: &Error) -> bool {
    match err {
        Error::Transport(_) | Error::Tool(_) => true,
        Error::Http { status, .. } => *status >= 500 || *status == 429,
        _ => false,
    }
}

/// True for a failure that says the homeserver has no such delayed event:
/// it was sent, and the bot's membership ended.
fn lost(err: &Error) -> bool {
    matches!(err, Error::Http { status: 404, .. })
        || err.errcode().as_deref() == Some("M_NOT_FOUND")
}

/// Removes `file`; a failure is the error, a file already gone none.
fn remove(file: &Path) -> std::io::Result<()> {
    match fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

impl Bot {
    /// Removes the files of the calls of an earlier run, once a run.
    pub(super) fn start_calls(&mut self) {
        if std::mem::replace(&mut self.rtc.started, true) {
            return;
        }
        let dir = self.deps.files.join("calls");
        if let Err(err) = fs::remove_dir_all(&dir)
            && err.kind() != std::io::ErrorKind::NotFound
        {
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
            Some(pane) => match self.state.spawned.get(pane) {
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
                    "the owner's membership expired"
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

    /// Joins the call in `room` that waits, unless it failed lately: after
    /// a passing failure it waits as `retry` waits, `JOIN_MAX` at most;
    /// another failure refuses the owner's membership.
    fn try_join(&mut self, room: &str) {
        let Some(Waiting { pane, me, member }) = self.rtc.waiting.get(room).cloned() else {
            return;
        };
        let label = format!("{} call", place(pane.as_deref(), room));
        let chat = pane
            .as_ref()
            .and_then(|p| self.state.spawned.get(p))
            .cloned();
        if !member.active(self.now()) || pane.is_some() && chat.is_none() {
            self.stop_waiting(room);
            return;
        }
        if self.waits(&label, JOIN_MAX) {
            return;
        }
        match self.join_call(room, chat.as_ref(), pane.as_deref(), &me, &member) {
            // `retry` keeps the failure, logs it and sets the wait
            Err(err) if passing(&err) => {
                self.retry(&label, JOIN_MAX, |_| Err(err));
                return;
            }
            Err(err) => {
                self.rtc.refused.insert((room.to_owned(), member.state_key));
                self.failed("join the call", &err, chat.as_ref());
            }
            Ok(()) => {
                self.retry(&label, JOIN_MAX, |_| Ok(()));
            }
        }
        self.stop_waiting(room);
    }

    /// Joins the call in `room` no more, until the owner's membership shows
    /// again.
    fn stop_waiting(&mut self, room: &str) {
        if let Some(w) = self.rtc.waiting.remove(room) {
            self.retries
                .shift_remove(&format!("{} call", place(w.pane.as_deref(), room)));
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
        let set = self
            .deps
            .calls
            .as_ref()
            .and_then(|c| c.service.as_deref())
            .ok_or_else(|| Error::Setting("no call service is set: set call.serviceUrl".into()))?;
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
                renewed: now,
                helper,
                dir,
                saying: Vec::new(),
                unread: Vec::new(),
                written: 0,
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
        if let Err(err) = fs::remove_dir_all(&joined.dir)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            self.log(&format!(
                "error: {at} call: {}: {err}",
                joined.dir.display()
            ));
        }
        self.log(&format!("{at} call left: {why}"));
    }

    /// Leaves the call in `room` as `hang_up` does, and says why in its
    /// chat.
    fn leave_call(&mut self, room: &str, why: &str) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let pane = joined.pane.clone();
        let chat = pane
            .as_ref()
            .and_then(|p| self.state.spawned.get(p))
            .cloned();
        self.hang_up(room, why);
        if pane.is_none() || chat.is_some() {
            let said = format!("Left the call: {why}.");
            self.notice(&said, To::chat(chat.as_ref()).quiet());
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
            let leave = self.helper_lines(&room);
            let now = self.now();
            match self.call_over(&room, now, leave) {
                Some((why, true)) => self.leave_call(&room, why),
                Some((why, false)) => self.hang_up(&room, why),
                None => {}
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
                && let Err(err) = self.put_membership(&room, false)
            {
                self.log(&format!("error: {at} call: {err}"));
            }
        }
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
        match self.put_membership(room, true) {
            Ok(()) => self.log(&format!("{at} call: {LOST}; put back")),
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
    /// last look: what it heard and said; the others are logged. Why the
    /// bot is to leave: the helper left, or someone beside the owner is in
    /// the call.
    fn helper_lines(&mut self, room: &str) -> Option<&'static str> {
        let joined = self.rtc.joined.get_mut(room)?;
        let mut lines = std::mem::take(&mut joined.unread);
        lines.extend(joined.helper.lines());
        let at = place(joined.pane.as_deref(), room);
        let mut leave = None;
        for line in lines {
            let event: Value = serde_json::from_str(&line).unwrap_or_default();
            let path = event["path"].as_str().unwrap_or_default();
            match event["event"].as_str() {
                Some("heard") => self.heard(room, Path::new(path)),
                Some("said") => self.said(room, Path::new(path)),
                Some("idle") => {}
                Some("barge_in") => self.barged_in(room),
                // The owner is the one participant the bot expects
                Some("participants") if event["count"].as_u64().is_some_and(|n| n > 1) => {
                    leave = Some("someone else is in the call");
                }
                other => {
                    if other == Some("left") {
                        leave = Some("the helper left");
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
        if let Err(err) = remove(path) {
            self.log(&format!("error: {}: {err}", path.display()));
        }
        let Some(heard) = heard else {
            self.call_once(room, "no transcriber; nothing said in it is heard");
            return;
        };
        let chat = pane
            .as_ref()
            .and_then(|p| self.state.spawned.get(p))
            .cloned();
        if pane.is_some() && chat.is_none() {
            return;
        }
        match heard {
            Err(err) => self.failed("hear what you said", &err, chat.as_ref()),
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
        if let Err(err) = remove(&file) {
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
            if let Err(err) = remove(&file) {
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
    /// the first plays while the next are made; a barge-in after the first
    /// drops the rest. Without a voice it says nothing, which the journal
    /// says once a call. A failure is logged, and drops the rest.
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
        for (i, sentence) in sentences(&said).into_iter().enumerate() {
            self.put_off(&room);
            let Some(speak) = self.deps.speak.as_ref() else {
                break;
            };
            let spoken = speak(&sentence, Audio::Wav);
            if self.helper_unread(&room) && i > 0 {
                break;
            }
            let Some(joined) = self.rtc.joined.get_mut(&room) else {
                break;
            };
            joined.written += 1;
            let file = joined.dir.join(format!("say-{}.wav", joined.written));
            // A new file: the helper can write in the directory, and a
            // symlink it left there may point anywhere
            let written = spoken.and_then(|(wav, _)| {
                let mut out = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&file)?;
                Ok(out.write_all(&wav)?)
            });
            if let Err(err) = written {
                let at = place(joined.pane.as_deref(), &room);
                self.log(&format!("error: {at} call say: {err}"));
                self.speak_failed(&err, To::chat(chat));
                break;
            }
            let say = json!({"say": file});
            joined.saying.push((file, sentence.chars().count()));
            if !self.tell_helper(&room, &say) {
                break;
            }
        }
        true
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
    /// helper's lines say to leave it, and true when the owner is to be
    /// told; none while it goes on.
    fn call_over(
        &mut self,
        room: &str,
        now: f64,
        leave: Option<&'static str>,
    ) -> Option<(&'static str, bool)> {
        let joined = self.rtc.joined.get_mut(room)?;
        let running = joined.helper.running();
        let (pane, ends) = (joined.pane.clone(), joined.owner_ends);
        let chat = match &pane {
            None => self.state.control.as_deref() == Some(room),
            Some(pane) => self.state.spawned.get(pane).is_some_and(|c| c.room == room),
        };
        if !chat {
            Some(("the chat ended", false))
        } else if let Some(why) = leave {
            Some((why, true))
        } else if !running {
            Some(("the helper exited", true))
        } else if now >= ends {
            Some(("the owner's membership expired", false))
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
