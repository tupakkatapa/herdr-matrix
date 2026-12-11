//! What the bot sees of the owner in the chats of the agents, from its
//! syncs, and the file it writes for each agent.

use std::collections::HashSet;
use std::path::PathBuf;

use super::{Bot, RETRY_MAX};
use crate::herdr::Agent;
use crate::inbox;
use crate::matrix::Sync;
use crate::seen::{self, AFTER_MAX, DIR, FILE, File, Presence, Receipt, Room, Typing};

impl Bot {
    /// Keeps what `resp` shows of the owner in `room`: his newest message
    /// or reaction, his read receipt, the bot's newest message and the
    /// events after it, and whether he types; with `presence`, his presence too. True when what the
    /// state saves changed.
    pub(super) fn note_seen(&mut self, resp: &Sync, room: &str, presence: bool) -> bool {
        let now = self.now();
        let owner = self.deps.owner.clone();
        let seen = &mut self.state.seen;
        let mut changed = false;
        if presence && let Some(p) = resp.presence(&owner) {
            seen.presence = Some(Presence {
                presence: p.presence,
                last_active: p.last_active_ago.map(|ago| now - ago),
                currently_active: p.currently_active,
                got: now,
            });
            changed = true;
        }
        let was = seen.rooms.get(room).cloned().unwrap_or_default();
        let mut now_room = was.clone();
        if let Some(said) = resp.owner_said(room, &owner) {
            now_room.message = Some(was.message.map_or(said, |m| m.max(said)));
        }
        if let Some((event, ts)) = resp.read_receipt(room, &owner)
            && was.receipt.as_ref().is_none_or(|r| r.ts <= ts)
        {
            now_room.receipt = Some(Receipt { event, ts });
        }
        for (id, message) in resp.timeline_ids(room, &owner) {
            if message {
                now_room.after = vec![id.to_owned()];
            } else if !now_room.after.is_empty() && now_room.after.len() < AFTER_MAX {
                now_room.after.push(id.to_owned());
            }
        }
        if let Some(typing) = resp.typing(room, &owner)
            && was.typing.is_none_or(|t| t.now != typing)
        {
            now_room.typing = Some(Typing {
                now: typing,
                since: now,
            });
        }
        let saved = |r: &Room| Room {
            typing: None,
            ..r.clone()
        };
        changed |= saved(&now_room) != saved(&was);
        if now_room != was {
            seen.rooms.insert(room.to_owned(), now_room);
        }
        changed
    }

    /// Writes the file of each agent in `agents` whose content changed
    /// since the bot wrote it in this run, or that is gone, each path once,
    /// where `seen_place` says. Rooms that are no chat of an agent go from
    /// the state.
    pub(super) fn write_seen(&mut self, agents: &[Agent]) {
        let rooms: Vec<&String> = self
            .state
            .control
            .iter()
            .chain(self.state.own_chats.values().map(|chat| &chat.room))
            .collect();
        let before = self.state.seen.rooms.len();
        let mut kept = std::mem::take(&mut self.state.seen.rooms);
        kept.retain(|room, _| rooms.contains(&room));
        self.state.seen.rooms = kept;
        if self.state.seen.rooms.len() != before
            && let Err(err) = self.save()
        {
            self.log(&format!("error: {err}"));
        }
        let mut done = HashSet::new();
        for a in agents {
            let own = self.state.own_chats.get(&a.pane_id);
            let room = own.map(|chat| &chat.room).or(self.state.control.as_ref());
            let file = File::of(
                &self.state.seen,
                room.and_then(|room| self.state.seen.rooms.get(room)),
                own.is_some(),
            );
            let Some((dir, name)) = self.seen_place(a, agents) else {
                continue;
            };
            let path = dir.join(&name);
            if !done.insert(path.clone()) {
                continue;
            }
            // Another write of the chat's files may have purged it
            if self.seen_written.get(&path) == Some(&file) && path.exists() {
                continue;
            }
            let label = format!("seen {}", path.display());
            if self.retry(&label, RETRY_MAX, |_| inbox::write(&dir, &name, &file)) {
                self.seen_written.insert(path, file);
            }
        }
    }

    /// The folder and the name of the file of `a`: the folder of files of
    /// a confined agent when `a` is the one pane of `agents` that the bot
    /// started for it, as the hooks take it, else the bot's, by pane; none
    /// for a pane id that cannot be a file name.
    fn seen_place(&self, a: &Agent, agents: &[Agent]) -> Option<(PathBuf, String)> {
        let sandbox_of = |pane: &str| self.started_for.get(pane)?.sandbox.as_ref();
        let confined = sandbox_of(&a.pane_id).and_then(|id| {
            let mut started = agents.iter().filter(|b| sandbox_of(&b.pane_id) == Some(id));
            started.next().filter(|_| started.next().is_none())?;
            self.deps
                .agents
                .iter()
                .filter_map(|s| s.sandbox.as_ref())
                .find(|sandbox| &sandbox.id == id)
        });
        match confined {
            Some(sandbox) => Some((sandbox.files.clone(), FILE.to_owned())),
            None => Some((self.deps.files.join(DIR), seen::pane_file(&a.pane_id)?)),
        }
    }
}
