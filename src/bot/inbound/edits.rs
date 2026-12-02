//! Edits and deletions of the owner's messages.

use std::fs;

use super::{Delivery, HeldNote, Part, Then, Unsent};
use crate::Result;
use crate::bot::{Bot, FOLLOW_UP, To, due, not_running};

impl Bot {
    /// An edit of the owner's message `target`: a kept text changes in
    /// place; else the agent that got the message gets a correction. In an
    /// agent's own chat, only that agent. An edited command does not run,
    /// and an answer to a choice stays as sent.
    pub(super) fn edit(&mut self, target: &str, text: &str, contact: Option<&str>) -> Result<()> {
        let chat = contact.and_then(|c| self.state.spawned.get(c)).cloned();
        let to = To::chat(chat.as_ref());
        if self.answers.contains(target) {
            let said = "That answer to a choice is sent. The edit does not change it.";
            self.say(said, to.quiet())?;
            return Ok(());
        }
        if text.starts_with('!') {
            let said = "An edited command does not run. Send it as a new message.";
            self.say(said, to)?;
            return Ok(());
        }
        let now = self.now();
        if contact.is_none()
            && let Some(kept) = self.kept.as_mut().filter(|k| !due(now, k.at, FOLLOW_UP))
            && let Some(old) = kept.items.iter_mut().find_map(|(id, item)| match item {
                Unsent::Text(old, _) if id.as_deref() == Some(target) => Some(old),
                _ => None,
            })
        {
            text.clone_into(old);
            return Ok(());
        }
        let Some(pane) = self.got(target, contact) else {
            let said = "That message did not reach an agent, so the correction was not sent. \
                        Send it as a new message.";
            self.say(said, to)?;
            return Ok(());
        };
        let name = self.known_name(&pane);
        let agents = self.agents()?;
        if !agents.iter().any(|a| a.pane_id == pane) {
            self.log(&format!("{pane} correction dropped: it is not running"));
            let said = name.map_or_else(
                || not_running(None),
                |name| format!("**{name}** is not running; your correction was not sent."),
            );
            self.say(&said, to)?;
            return Ok(());
        }
        let Some(a) = self.note_taker(&pane, &agents, Delivery::Correction) else {
            return Ok(());
        };
        let old = match self.excerpts.get(target).cloned() {
            Some(old) => Some(old),
            None => self.fetch(target, chat.as_ref()),
        };
        let note = match old {
            Some(old) => format!(
                "Correction of my earlier message. It replaces this text:\n{old}\nNew text:\n{text}"
            ),
            None => format!("Correction of an earlier message of mine. New text:\n{text}"),
        };
        let then = Then::Remember(target.to_owned(), text.to_owned());
        self.give_note(a, Delivery::Correction, note, chat.as_ref(), then)
    }

    /// The pane of the agent that got the owner's message `id`; in an
    /// agent's own chat, only that agent.
    fn got(&self, id: &str, contact: Option<&str>) -> Option<String> {
        self.state
            .delivered
            .get(id)
            .filter(|p| contact.is_none_or(|c| c == *p))
            .cloned()
    }

    /// A deletion of the owner's message `target`: a held or kept one is
    /// dropped; the agent that got it is told. A deletion of the owner's
    /// reaction that reached an agent is an `unreact`; one whose note is
    /// still held drops that note.
    pub(super) fn redact(&mut self, target: &str, contact: Option<&str>) -> Result<()> {
        let held = |n: &HeldNote| matches!(&n.then, Then::Reacted(Some(id), _) if id == target);
        if let Some(at) = self.held_notes.iter().position(held) {
            let note = self.held_notes.remove(at);
            self.log(&format!(
                "{} {} dropped: it was removed",
                note.pane, note.kind
            ));
            return Ok(());
        }
        if let Some(reacted) = self.reacted_by_owner.shift_remove(target) {
            return self.unreact(reacted, contact);
        }
        let chat = contact.and_then(|c| self.state.spawned.get(c)).cloned();
        if self.drop_held(target, contact) || (contact.is_none() && self.drop_kept(target)) {
            let said = "Dropped the deleted message; it was not sent.";
            self.say(said, To::chat(chat.as_ref()).quiet())?;
            return Ok(());
        }
        let Some(pane) = self.got(target, contact) else {
            return Ok(());
        };
        self.state.delivered.shift_remove(target);
        self.state.delivered_rooms.shift_remove(target);
        self.state.reactions.shift_remove(target);
        self.words.shift_remove(target);
        let excerpt = self.excerpts.shift_remove(target);
        let agents = self.agents()?;
        let Some(a) = self.note_taker(&pane, &agents, Delivery::Deletion) else {
            return Ok(());
        };
        let note = match excerpt {
            Some(quote) => format!("I deleted this earlier message of mine:\n{quote}"),
            None => "I deleted an earlier message of mine. Its text is no longer at hand.".into(),
        };
        self.give_note(a, Delivery::Deletion, note, chat.as_ref(), Then::Nothing)
    }

    /// Drops the held file of event `target` from the chat of `contact`,
    /// and its batch when no file is left; true when it was held.
    fn drop_held(&mut self, target: &str, contact: Option<&str>) -> bool {
        let Some(i) = self.held_files.iter().position(|h| {
            h.to.contact() == contact && h.parts.iter().any(|p| p.id.as_deref() == Some(target))
        }) else {
            return false;
        };
        let held = &mut self.held_files[i];
        let (dropped, parts): (Vec<Part>, Vec<Part>) = std::mem::take(&mut held.parts)
            .into_iter()
            .partition(|p| p.id.as_deref() == Some(target));
        held.parts = parts;
        if held.parts.iter().all(|p| p.paths.is_empty()) {
            self.held_files.remove(i);
        }
        for path in dropped.into_iter().flat_map(|p| p.paths) {
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                self.log(&format!("error: {}: {err}", path.display()));
            }
        }
        true
    }

    /// Drops the kept file or text of event `target`, and the bundle when
    /// nothing is left; true when it was kept.
    fn drop_kept(&mut self, target: &str) -> bool {
        let Some(kept) = self.kept.as_mut() else {
            return false;
        };
        let before = kept.items.len();
        kept.items.retain(|(id, _)| id.as_deref() != Some(target));
        let dropped = kept.items.len() < before;
        if kept.items.is_empty() {
            self.kept = None;
        }
        dropped
    }
}
