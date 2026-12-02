//! Calls the owner starts in a chat: the bot joins as a member of the
//! call session, and the helper carries the audio.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Bot, To, due};
use crate::call::Helper;
use crate::matrix::{Api as _, As, CALL_EXPIRES, CallMember, Sync, unrecognized};
use crate::render::speech;
use crate::state::{Chat, sha256_hex};
use crate::voice::Audio;
use crate::{Result, files};

/// The device of the bot in a call
pub const DEVICE: &str = "HERDRCALL";
/// How long after the bot stops putting it off the homeserver ends its
/// membership
pub const LEAVE_DELAY: Duration = Duration::from_secs(30);
/// How often the bot puts off the end of its membership
pub const RESTART_EVERY: Duration = Duration::from_secs(10);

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
        self.user.as_deref().map_or(As::Bot, As::User)
    }
}

/// The calls of the bot.
#[derive(Default)]
pub(super) struct Rtc {
    /// By room
    joined: BTreeMap<String, Joined>,
    /// The owner's memberships the bot failed to join, by room and state
    /// key, until they end
    refused: BTreeSet<(String, String)>,
    /// The rooms that logged a membership of someone else
    others: BTreeSet<String>,
    /// True once the homeserver showed it has no delayed events
    no_delays: bool,
}

/// Where a call is, as the journal names it: the pane of an own chat, else
/// the room.
fn place(pane: Option<&str>, room: &str) -> String {
    pane.unwrap_or(room).to_owned()
}

/// True for a transcript without words: empty, or marks such as
/// `[BLANK_AUDIO]` or `(silence)` alone.
fn no_words(text: &str) -> bool {
    let mut depth = 0_u32;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            c if depth == 0 && c.is_alphanumeric() => return false,
            _ => {}
        }
    }
    true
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

/// Removes `file`; a failure is the error, a file already gone none.
fn remove(file: &Path) -> std::io::Result<()> {
    match fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

impl Bot {
    /// Joins and leaves the owner's calls in the main chat, or in the own
    /// chat of the agent in `pane`, as the sync `resp` shows them.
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
        let (room, _) = self.room(chat.as_ref())?;
        let me = match &chat {
            Some(chat) => chat.user.clone(),
            None => self.me()?,
        };
        let at = place(pane, &room);
        for member in resp.call_members(&room) {
            if member.sender == me {
                continue;
            }
            if member.sender != self.deps.owner {
                if self.rtc.others.insert(room.clone()) {
                    self.log(&format!("{at} call of someone else ignored"));
                }
                continue;
            }
            self.owner_call(&room, chat.as_ref(), pane, &me, &member);
        }
        Ok(())
    }

    /// Follows a membership of the owner: joins the call it starts, leaves
    /// the call it ends.
    fn owner_call(
        &mut self,
        room: &str,
        chat: Option<&Chat>,
        pane: Option<&str>,
        me: &str,
        member: &CallMember,
    ) {
        let key = (room.to_owned(), member.state_key.clone());
        let ours = self
            .rtc
            .joined
            .get(room)
            .is_some_and(|j| j.owner_key == member.state_key);
        if !member.active(self.now()) {
            self.rtc.refused.remove(&key);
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
        if let Err(why) = self.join_call(room, chat, pane, me, member) {
            self.rtc.refused.insert(key);
            self.log(&format!("error: {} call: {why}", place(pane, room)));
            self.notice(&format!("Could not join the call: {why}."), To::chat(chat));
        }
    }

    /// The authorization service of the media server that the owner's
    /// membership names, when it is the one set.
    fn service(&self, content: &Value) -> std::result::Result<String, String> {
        let named = content["foci_preferred"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|focus| focus["type"] == "livekit")
            .and_then(|focus| focus["livekit_service_url"].as_str())
            .map(|url| url.trim_end_matches('/'))
            .ok_or("the call names no LiveKit service")?;
        let set = self
            .deps
            .calls
            .as_ref()
            .and_then(|c| c.service.as_deref())
            .ok_or("no call service is set")?;
        if named != set.trim_end_matches('/') {
            return Err(format!("its service {named} is not the one set"));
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
    ) -> std::result::Result<(), String> {
        let content = owner.content.clone().unwrap_or_default();
        let service = self.service(&content)?;
        let by = chat.map_or(As::Bot, |c| As::User(&c.user));
        let token = self.matrix.openid(me, by).map_err(|e| e.to_string())?;
        let ask = json!({"room": room, "openid_token": token, "device_id": DEVICE});
        let calls = self.deps.calls.as_ref().ok_or("calls are off")?;
        let sfu = (calls.post)(&format!("{service}/sfu/get"), &ask).map_err(|e| e.to_string())?;
        let (Some(url), Some(jwt)) = (sfu["url"].as_str(), sfu["jwt"].as_str()) else {
            return Err("the call service gave no url and jwt".into());
        };
        let dir = self
            .deps
            .files
            .join("calls")
            .join(&sha256_hex(room.as_bytes())[..16]);
        files::private_dir(&dir).map_err(|e| e.to_string())?;
        let prefix = format!("{}:", self.deps.owner);
        let start = json!({"url": url, "token": jwt, "owner": prefix, "dir": dir});
        let key = state_key(me, DEVICE);
        let delay = self
            .delayed_leave(room, by, &key)
            .map_err(|e| e.to_string())?;
        let mut mine = content;
        mine["device_id"] = json!(DEVICE);
        mine["membershipID"] = json!(format!("{me}:{DEVICE}"));
        mine["expires"] = json!(CALL_EXPIRES.as_millis());
        if let Some(fields) = mine.as_object_mut() {
            fields.remove("created_ts");
        }
        // ponytail: no renewal before `expires`, 4 hours; renew it as
        // matrix-js-sdk does when calls get that long
        let joined = self
            .matrix
            .call_member(room, by, &key, &mine, None)
            .map_err(|e| e.to_string())
            .and_then(|_| {
                let calls = self.deps.calls.as_ref().ok_or("calls are off")?;
                (calls.start)(&start).map_err(|e| e.to_string())
            });
        let helper = match joined {
            Ok(helper) => helper,
            Err(why) => {
                self.end_membership(room, by, &key, delay.as_deref());
                let _ = fs::remove_dir(&dir);
                return Err(why);
            }
        };
        self.log(&format!("{} call joined", place(pane, room)));
        self.rtc.joined.insert(
            room.to_owned(),
            Joined {
                pane: pane.map(str::to_owned),
                user: chat.map(|c| c.user.clone()),
                me: me.to_owned(),
                owner_key: owner.state_key.clone(),
                owner_ends: owner.ends,
                delay,
                restarted: self.now(),
                helper,
                dir,
                saying: Vec::new(),
                unread: Vec::new(),
                written: 0,
                logged: BTreeSet::new(),
            },
        );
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

    /// Acts on what the helpers wrote; leaves each call whose chat ended,
    /// whose helper left or exited, or whose owner's membership expired;
    /// and puts off the delayed leaves that are due.
    pub(super) fn keep_calls(&mut self) {
        let now = self.now();
        let rooms: Vec<String> = self.rtc.joined.keys().cloned().collect();
        for room in rooms {
            let left = self.helper_lines(&room);
            if let Some(why) = self.call_over(&room, now, left) {
                self.hang_up(&room, why);
                continue;
            }
            let Some(joined) = self.rtc.joined.get_mut(&room) else {
                continue;
            };
            let Some(id) = joined.delay.clone() else {
                continue;
            };
            if !due(now, joined.restarted, RESTART_EVERY) {
                continue;
            }
            joined.restarted = now;
            let (user, pane) = (joined.user.clone(), joined.pane.clone());
            let by = user.as_deref().map_or(As::Bot, As::User);
            if let Err(err) = self.matrix.delayed(&id, by, "restart") {
                self.log(&format!(
                    "error: {} call: {err}",
                    place(pane.as_deref(), &room)
                ));
            }
        }
    }

    /// Acts on the lines the helper of the call in `room` wrote since the
    /// last look: what it heard and said; the others are logged. True when
    /// it left.
    fn helper_lines(&mut self, room: &str) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        let mut lines = std::mem::take(&mut joined.unread);
        lines.extend(joined.helper.lines());
        let at = place(joined.pane.as_deref(), room);
        let mut left = false;
        for line in lines {
            let event: Value = serde_json::from_str(&line).unwrap_or_default();
            let path = event["path"].as_str().unwrap_or_default();
            match event["event"].as_str() {
                Some("heard") => self.heard(room, Path::new(path)),
                Some("said") => self.said(room, Path::new(path)),
                Some("idle") => {}
                Some("barge_in") => self.log(&format!("{at} call barge-in")),
                other => {
                    left |= other == Some("left");
                    self.log(&format!("{at} call helper: {line}"));
                }
            }
        }
        left
    }

    /// The helper of the call in `room` heard the owner say what the wav
    /// `path` holds: whisper hears it, the file goes, and the bot handles
    /// it as a voice message. A file outside the call's directory is
    /// refused; a transcript without words is dropped.
    fn heard(&mut self, room: &str, path: &Path) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        if path.parent() != Some(joined.dir.as_path()) {
            let dir = joined.dir.display();
            self.log(&format!(
                "error: {at} call: {} is not in {dir}",
                path.display()
            ));
            return;
        }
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
        if let Some(joined) = self
            .call_room(chat)
            .and_then(|room| self.rtc.joined.get_mut(&room))
        {
            joined.helper.send(&json!({"cue": "working"}));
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
        // A barge-in from before this answer stopped something else
        self.helper_unread(&room);
        for (i, sentence) in sentences(&said).into_iter().enumerate() {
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
            if let Err(err) = spoken.and_then(|(wav, _)| Ok(fs::write(&file, wav)?)) {
                let at = place(joined.pane.as_deref(), &room);
                self.log(&format!("error: {at} call say: {err}"));
                break;
            }
            joined.helper.send(&json!({"say": file}));
            joined.saying.push((file, sentence.chars().count()));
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

    /// Why the call in `room` is over at `now`, its helper `left` or not;
    /// none while it goes on.
    fn call_over(&mut self, room: &str, now: f64, left: bool) -> Option<&'static str> {
        let joined = self.rtc.joined.get_mut(room)?;
        let running = joined.helper.running();
        let (pane, ends) = (joined.pane.clone(), joined.owner_ends);
        let chat = match &pane {
            None => self.state.control.as_deref() == Some(room),
            Some(pane) => self.state.spawned.get(pane).is_some_and(|c| c.room == room),
        };
        if !chat {
            Some("the chat ended")
        } else if left {
            Some("the helper left")
        } else if !running {
            Some("the helper exited")
        } else if now >= ends {
            Some("the owner's membership expired")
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
