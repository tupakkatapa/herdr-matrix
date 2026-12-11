//! The status of each agent: one notice in its chat, pinned, that each
//! next status edits in place, and that a clear unpins and redacts.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::inbound::working_in;
use super::poll::{GONE_AFTER, GONE_POLLS};
use super::{Bot, To, due, same_dir};
use crate::herdr::Agent;
use crate::inbox::{self, StatusEntry};
use crate::matrix::{Api as _, As};
use crate::render::{md, plain};
use crate::state::{Chat, StatusPost};
use crate::{Error, Result, wake};

/// The state event of the pinned events of a room
const PINS: &str = "m.room.pinned_events";

/// What a pin of a status notice came to
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pin {
    Done,
    /// The power level or the homeserver refused it
    Refused,
    /// It failed otherwise, as for a while
    Failed,
}

impl Bot {
    /// The queue of statuses of the agent working in `cwd`: its own for a
    /// confined agent, else the shared one; none when it may set no
    /// status.
    fn status_queue(&self, cwd: Option<&str>) -> Option<&PathBuf> {
        let settings = cwd.and_then(|cwd| self.deps.agents.iter().find(|s| same_dir(&s.cwd, cwd)));
        match settings {
            Some(s) => match &s.sandbox {
                Some(sandbox) => sandbox.status.as_ref(),
                None if s.status == Some(false) => None,
                None => self.deps.status.as_ref(),
            },
            None => self.deps.status.as_ref(),
        }
    }

    /// The queues of statuses: the shared one, and those of the confined
    /// agents, each with the folder of its agent.
    fn status_queues(&self) -> Vec<(PathBuf, Option<String>)> {
        let confined = self.deps.agents.iter().filter_map(|s| {
            let dir = s.sandbox.as_ref()?.status.clone()?;
            Some((dir, Some(s.cwd.clone())))
        });
        self.deps
            .status
            .clone()
            .map(|dir| (dir, None))
            .into_iter()
            .chain(confined)
            .collect()
    }

    /// True when a queue of statuses holds an entry.
    pub(super) fn statuses_queued(&self) -> bool {
        self.status_queues()
            .iter()
            .any(|(dir, _)| inbox::queued(dir))
    }

    /// Sets and clears the statuses the agents queued, in order. An entry
    /// of the shared queue is of the agent in its pane, one of a confined
    /// agent's queue of that agent, whatever the entry names. A queue that
    /// cannot be read holds nothing. An entry that cannot be set is
    /// logged. Of the entries of one agent in a take, only the newest is
    /// set. A new notice that waits goes back to its queue.
    pub(super) fn take_statuses(&mut self, agents: &[Agent]) {
        for (dir, cwd) in self.status_queues() {
            let label = format!("statuses in {}", dir.display());
            let mut taken = Vec::new();
            self.retry(&label, Duration::ZERO, |bot| {
                taken = inbox::take_statuses(&dir, bot.now(), &*bot.deps.log)?;
                Ok(())
            });
            let mut newest: IndexMap<String, (StatusEntry, &Agent)> = IndexMap::new();
            for entry in taken {
                let of = cwd.as_deref().unwrap_or(&entry.pane);
                match self.status_agent(&entry, &dir, cwd.as_deref(), agents) {
                    Ok(a) => {
                        let owner = self.status_owner(a);
                        newest.shift_remove(&owner);
                        newest.insert(owner, (entry, a));
                    }
                    Err(why) => self.log(&format!("status for \"{of}\" dropped: {why}")),
                }
            }
            for (entry, a) in newest.into_values() {
                match self.set_status(a, entry.text.as_deref()) {
                    Ok(true) => {}
                    Ok(false) => {
                        if let Err(err) = inbox::queue_status(&dir, &entry) {
                            self.log(&format!("error: {} status: {err}", a.pane_id));
                        }
                    }
                    Err(err) => self.log(&format!("error: {} status: {err}", a.pane_id)),
                }
            }
        }
    }

    /// The agent of an entry from the queue `dir`: the one working in
    /// `cwd`, else the one in the pane it names. Why, when the entry is
    /// not of an agent that may set a status by this queue.
    fn status_agent<'a>(
        &self,
        entry: &StatusEntry,
        dir: &PathBuf,
        cwd: Option<&str>,
        agents: &'a [Agent],
    ) -> std::result::Result<&'a Agent, String> {
        let a = match cwd {
            Some(cwd) => working_in(agents, cwd).map_err(|n| format!("it matches {n} agents"))?,
            None => agents
                .iter()
                .find(|a| a.pane_id == entry.pane)
                .ok_or("no agent works there")?,
        };
        if self.status_queue(a.cwd.as_deref()) != Some(dir) {
            return Err("status is off for this agent".into());
        }
        Ok(a)
    }

    /// Who the status of `a` is of, as names do not last: the id of the
    /// sandbox of a confined agent, else the folder of the agent, else its
    /// pane.
    pub(super) fn status_owner(&self, a: &Agent) -> String {
        if let Some(sandbox) = self.agent_settings(a).and_then(|s| s.sandbox.as_ref()) {
            return sandbox.id.clone();
        }
        match a.cwd.as_deref() {
            Some(cwd) => cwd
                .strip_suffix('/')
                .filter(|c| !c.is_empty())
                .unwrap_or(cwd)
                .to_owned(),
            None => a.pane_id.clone(),
        }
    }

    /// Sets the status of `a` to `text`, or with none clears it, in its
    /// own chat, else in the main chat. The first status posts a notice
    /// and pins it; each next one edits that notice, and posts a new one
    /// when the notice is gone. A new notice waits while the owner types
    /// in the chat or messages wait there, so that it lets none of them
    /// go: false then.
    ///
    /// # Errors
    /// When the text cannot be a status, or Matrix fails.
    fn set_status(&mut self, a: &Agent, text: Option<&str>) -> Result<bool> {
        let chat = self.state.own_chats.get(&a.pane_id).cloned();
        let (room, by) = self.room(chat.as_ref())?;
        let pane = a.pane_id.as_str();
        let owner = self.status_owner(a);
        let mut at = self.state.status.iter().position(|p| p.owner == owner);
        let Some(text) = text else {
            let Some(at) = at else {
                self.log(&format!("{pane} status: none to clear"));
                return Ok(true);
            };
            let post = self.state.status[at].clone();
            let by = post.user.as_deref().map_or(As::Bot, As::User);
            self.clear_status(&post.room, by, &post.event)?;
            self.state.status.remove(at);
            self.save()?;
            self.log(&format!("{pane} status cleared"));
            return Ok(true);
        };
        let text = format!("**{} status:** {}", a.name, wake::checked_text(text)?);
        let (body, html) = (plain(&text), md(&text));
        if let Some(i) = at
            && self.state.status[i].room != room
        {
            self.drop_notice(i, "its chat moved")?;
            at = None;
        }
        let mut gone = None;
        if let Some(at) = at {
            let event = self.state.status[at].event.clone();
            if self.edit_status(&room, by, &event, &body, &html)? {
                self.log(&format!("{pane} status edited"));
                if self.state.status[at].pin_again {
                    let pin = self.pin_status(&room, by, &event, None, chat.as_ref());
                    self.keep_pin(at, pin)?;
                }
                return Ok(true);
            }
            gone = Some(event);
        }
        if self.holds(&room) || self.state.outbox.iter().any(|out| out.room == room) {
            return Ok(false);
        }
        if let Some(event) = &gone {
            self.state.status.retain(|p| p.event != *event);
            self.log(&format!("{pane} status: its message is gone"));
        }
        let event = self
            .say_html(&body, &html, To::chat(chat.as_ref()).quiet())?
            .ok_or_else(|| Error::Malformed("a sent status without an event id".into()))?;
        self.state.status.push(StatusPost {
            room: room.clone(),
            owner,
            event: event.clone(),
            user: match by {
                As::Bot => None,
                As::User(user) => Some(user.to_owned()),
            },
            pinned: false,
            pin_again: false,
        });
        self.save()?;
        self.log(&format!("{pane} status posted"));
        let pin = self.pin_status(&room, by, &event, gone.as_deref(), chat.as_ref());
        self.keep_pin(self.state.status.len() - 1, pin)?;
        Ok(true)
    }

    /// Keeps what the pin of the notice of the status at `at` came to.
    ///
    /// # Errors
    /// When the state cannot be saved.
    fn keep_pin(&mut self, at: usize, pin: Pin) -> Result<()> {
        let post = &mut self.state.status[at];
        post.pinned = pin == Pin::Done;
        post.pin_again = pin == Pin::Failed;
        self.save()
    }

    /// Clears the notice of the status at `at` in its room, and forgets it;
    /// `why` is for the journal. A notice that cannot be cleared for good,
    /// as in a chat that the bot left, is forgotten all the same.
    ///
    /// # Errors
    /// When Matrix fails for a while: the notice is kept.
    fn drop_notice(&mut self, at: usize, why: &str) -> Result<()> {
        let post = self.state.status[at].clone();
        let by = post.user.as_deref().map_or(As::Bot, As::User);
        match self.clear_status(&post.room, by, &post.event) {
            Err(err) if err.transient() => return Err(err),
            Err(err) => self.log(&format!("error: status of \"{}\": {err}", post.owner)),
            Ok(()) => {}
        }
        self.state.status.remove(at);
        self.save()?;
        self.log(&format!("status of \"{}\" cleared: {why}", post.owner));
        Ok(())
    }

    /// Clears each status notice in `room`, as of a chat that ends, and
    /// forgets it, also when the clear fails.
    pub(super) fn clear_room_statuses(&mut self, room: &str) {
        while let Some(at) = self.state.status.iter().position(|p| p.room == room) {
            if let Err(err) = self.drop_notice(at, "its chat ended") {
                let post = self.state.status.remove(at);
                self.log(&format!("error: status of \"{}\": {err}", post.owner));
                if let Err(err) = self.save() {
                    self.log(&format!("error: {err}"));
                }
            }
        }
    }

    /// Clears the notice of each status whose owner no agent of `agents`
    /// is for `GONE_POLLS` polls and `GONE_AFTER`, as `end_gone_chats`
    /// ends an own chat. One that fails for a while is tried again at the
    /// next poll.
    pub(super) fn clear_gone_statuses(&mut self, agents: &[Agent], now: f64) {
        let here: HashSet<String> = agents.iter().map(|a| self.status_owner(a)).collect();
        let gone: Vec<String> = self
            .state
            .status
            .iter()
            .map(|p| p.owner.clone())
            .filter(|owner| !here.contains(owner))
            .collect();
        self.status_missing.retain(|owner, _| gone.contains(owner));
        for owner in gone {
            let (polls, since) = self.status_missing.entry(owner.clone()).or_insert((0, now));
            *polls += 1;
            if *polls < GONE_POLLS || !due(now, *since, GONE_AFTER) {
                continue;
            }
            let Some(at) = self.state.status.iter().position(|p| p.owner == owner) else {
                continue;
            };
            match self.drop_notice(at, "its agent is gone") {
                Ok(()) => {
                    self.status_missing.remove(&owner);
                }
                Err(err) => self.log(&format!("error: status of \"{owner}\": {err}")),
            }
        }
    }

    /// Edits the status notice `event` in place to `body`, with `html` as
    /// its formatted body. False when the notice is gone: the owner
    /// deleted it, or the homeserver no longer gives it.
    ///
    /// # Errors
    /// When Matrix fails otherwise.
    fn edit_status(
        &mut self,
        room: &str,
        by: As,
        event: &str,
        body: &str,
        html: &str,
    ) -> Result<bool> {
        match self.matrix.event(room, by, event) {
            Ok(ev) if !redacted(&ev) => {}
            Ok(_)
            | Err(Error::Http {
                status: 403 | 404, ..
            }) => return Ok(false),
            Err(err) => return Err(err),
        }
        let new = json!({"msgtype": "m.notice", "body": body,
            "format": "org.matrix.custom.html", "formatted_body": html});
        let edit = json!({"msgtype": "m.notice", "body": format!("* {body}"),
            "format": "org.matrix.custom.html", "formatted_body": format!("* {html}"),
            "m.new_content": new,
            "m.relates_to": {"rel_type": "m.replace", "event_id": event}});
        let key = format!("status {room} {edit}");
        match self.send_once(&key, |bot, txn| bot.matrix.send(room, by, txn, &edit)) {
            Ok(_) => Ok(true),
            Err(Error::Http {
                status: 403 | 404, ..
            }) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Unpins the status notice `event`, then redacts it. One that is gone
    /// already is fine.
    ///
    /// # Errors
    /// When Matrix fails: a notice that the bot failed to unpin is not
    /// redacted.
    fn clear_status(&mut self, room: &str, by: As, event: &str) -> Result<()> {
        let mut pins = self.pins(room, by)?;
        let before = pins.len();
        pins.retain(|pin| pin != event);
        if pins.len() < before {
            let content = json!({"pinned": pins});
            self.matrix.put_state(room, by, PINS, "", &content)?;
        }
        let label = format!("redact {event}");
        match self.send_once(&label, |bot, txn| bot.matrix.redact(room, by, txn, event)) {
            Err(Error::Http { status: 404, .. }) | Ok(()) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Pins the status notice `event`, beside the pins of the room, in
    /// place of the notice `gone`. When the user who speaks in the room
    /// lacks the power level to pin, or
    /// the homeserver refuses the pin, the notice stays unpinned, and the
    /// journal and the chat say why, once in a run for each room. What the
    /// pin came to.
    fn pin_status(
        &mut self,
        room: &str,
        by: As,
        event: &str,
        gone: Option<&str>,
        chat: Option<&Chat>,
    ) -> Pin {
        let why = match self.pin(room, by, event, gone) {
            Ok(None) => return Pin::Done,
            Ok(Some(why)) => why,
            Err(Error::Http { status: 403, .. }) => "the homeserver refused it".to_owned(),
            Err(err) => {
                self.log(&format!("error: status pin: {err}"));
                return Pin::Failed;
            }
        };
        if !self.pins_refused.insert(room.to_owned()) {
            return Pin::Refused;
        }
        self.log(&format!("status not pinned in {room}: {why}"));
        let text = format!("Could not pin the status: {why}. It shows unpinned.");
        self.notice(&text, To::chat(chat).quiet());
        Pin::Refused
    }

    /// The pinned events of a room, in order, as the homeserver holds them
    /// now.
    ///
    /// # Errors
    /// When Matrix fails.
    fn pins(&mut self, room: &str, by: As) -> Result<Vec<String>> {
        let content = self.matrix.state_event(room, by, PINS, "")?;
        Ok(content
            .as_ref()
            .and_then(|c| c["pinned"].as_array())
            .map(|pins| {
                pins.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Adds `event` to the pinned events of a room, keeping the pins there
    /// but `gone`. Why, when the user who speaks there lacks the power
    /// level for it.
    ///
    /// # Errors
    /// When Matrix fails.
    fn pin(
        &mut self,
        room: &str,
        by: As,
        event: &str,
        gone: Option<&str>,
    ) -> Result<Option<String>> {
        let me = match by {
            As::Bot => self.me()?,
            As::User(user) => user.to_owned(),
        };
        let state = self.matrix.room_state(room, by)?;
        if let Some(why) = pin_refused(&state, &me) {
            return Ok(Some(why));
        }
        let before = self.pins(room, by)?;
        let mut pins = before.clone();
        pins.retain(|pin| pin != event && Some(pin.as_str()) != gone);
        pins.push(event.to_owned());
        if pins != before {
            let content = json!({"pinned": pins});
            self.matrix.put_state(room, by, PINS, "", &content)?;
        }
        Ok(None)
    }
}

/// The content of the state event of the type `kind` and an empty key.
fn content<'a>(state: &'a [Value], kind: &str) -> Option<&'a Value> {
    state
        .iter()
        .find(|ev| ev["type"] == kind && ev["state_key"] == "")
        .map(|ev| &ev["content"])
}

/// Why `user` may not pin in a room with the state `state`, as its power
/// levels say; none when it may. From room version 12, a creator that
/// the levels do not list may: a creator has no level there.
fn pin_refused(state: &[Value], user: &str) -> Option<String> {
    let levels = content(state, "m.room.power_levels")?;
    let create = state.iter().find(|ev| ev["type"] == "m.room.create");
    let created = create.is_some_and(|ev| {
        let version = ev["content"]["room_version"].as_str();
        let more = ev["content"]["additional_creators"].as_array();
        version
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v >= 12)
            && (ev["sender"] == user || more.is_some_and(|more| more.iter().any(|u| u == user)))
    });
    let mine = match levels["users"].get(user).and_then(Value::as_i64) {
        Some(level) => level,
        None if created => return None,
        None => levels["users_default"].as_i64().unwrap_or(0),
    };
    let needed = levels["events"]
        .get(PINS)
        .and_then(Value::as_i64)
        .or_else(|| levels["state_default"].as_i64())
        .unwrap_or(50);
    (mine < needed).then(|| format!("pins need power level {needed}, and {user} has {mine}"))
}

/// True for an event that was redacted: the homeserver gives it without
/// its content.
fn redacted(ev: &Value) -> bool {
    ev["unsigned"].get("redacted_because").is_some()
        || ev["content"].as_object().is_none_or(Map::is_empty)
}
