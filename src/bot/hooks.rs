//! What the hooks of Claude Code report of a turn of the chat: its begin,
//! with the prompt the bot typed, and its end, with its last message. A
//! turn without these events ends from the record and herdr's status.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use super::Bot;
use crate::Result;
use crate::herdr::{Agent, Status};
use crate::inbox::{self, HookEvent};
use crate::state::{After, Chat};

/// Events kept for a turn at most; an older one goes first
const EVENTS_KEPT: usize = 16;

/// What the hooks reported of the turn of the chat under way in a pane.
#[derive(Debug, Default)]
pub(super) struct Hooked {
    /// The prompt the bot typed, which the `UserPromptSubmit` of the turn
    /// holds
    typed: String,
    /// When the prompt went, in seconds since the epoch: an event before it
    /// is of no turn of it
    since: f64,
    /// The agent worked or waited when the prompt went: its prompt may
    /// wait for the turn under way
    busy: bool,
    /// The id of the prompt of the turn, once its `UserPromptSubmit` came
    prompt: Option<String>,
    /// The last message of the newest end of that prompt, once one came,
    /// and whether the turn holds it as its answer
    end: Option<String>,
    applied: bool,
    /// The events of the pane taken since, oldest first
    events: VecDeque<HookEvent>,
}

impl Bot {
    /// The turn of the prompt `text` that went to `a` at `since`, in
    /// seconds since the epoch, takes the events of its hooks from then.
    /// An agent whose settings have no hooks, an agent of another kind than
    /// Claude Code, and a slash command, report none.
    pub(super) fn hook_typed(&mut self, a: &Agent, text: &str, since: f64) {
        let hooks = self.agent_settings(a).is_some_and(|s| s.hooks.is_some());
        if !hooks || a.kind.label() != "claude" || text.starts_with('/') {
            return;
        }
        let Some(waiting) = self.state.pending.get_mut(&a.pane_id) else {
            return;
        };
        let busy = !matches!(a.status, Status::Idle | Status::Done);
        // A busy agent whose record holds no prompt works on a turn the
        // record does not name
        if busy && waiting.before.as_deref() == Some("") && waiting.after == After::Other {
            waiting.after = After::Unnamed;
            if let Err(err) = self.save() {
                self.log(&format!("error: {err}"));
            }
        }
        let hooked = Hooked {
            typed: text.to_owned(),
            since,
            busy,
            ..Hooked::default()
        };
        self.hooked.insert(a.pane_id.clone(), hooked);
    }

    /// Takes the events the hooks queued, for the turns that take them; the
    /// others are dropped, and so is an event older than the prompt of its
    /// turn. An event of a confined agent's own queue is of the one pane
    /// that the bot started for that agent in this run and herdr lists, at
    /// the time the bot reads it; while there is no such pane, its queue is
    /// emptied unread. A queue that cannot be read holds nothing.
    pub(super) fn take_hooks(&mut self) {
        let now = self.now();
        let shared = self
            .deps
            .events
            .clone()
            .map(|dir| ("events".to_owned(), dir, None));
        let confined = self.deps.agents.iter().filter_map(|s| {
            let sandbox = s.sandbox.as_ref()?;
            let dir = sandbox.events.clone()?;
            let mut started = self.started_for.iter().filter(|(_, started)| {
                started.missing.is_none() && started.sandbox.as_ref() == Some(&sandbox.id)
            });
            let pane = started
                .next()
                .filter(|_| started.next().is_none())
                .map(|(pane, _)| pane.clone());
            Some((format!("events of {}", sandbox.id), dir, Some(pane)))
        });
        // The pane of each queue: none for the shared one, whose entries
        // name it
        let queues: Vec<(String, PathBuf, Option<Option<String>>)> =
            shared.into_iter().chain(confined).collect();
        let mut taken = Vec::new();
        for (label, dir, pane) in queues {
            if !inbox::queued(&dir) {
                continue;
            }
            self.retry(&label, Duration::ZERO, |bot| {
                let pane = match pane {
                    Some(None) => return inbox::clear(&dir),
                    Some(Some(pane)) => Some(pane),
                    None => None,
                };
                let events = inbox::take_events(&dir, bot.now(), &*bot.deps.log)?;
                taken.extend(events.into_iter().map(|e| (e, pane.clone())));
                Ok(())
            });
        }
        for (mut event, pane) in taken {
            if let Some(pane) = pane {
                event.pane = pane;
                event.at = now;
            }
            let Some(hooked) = self
                .hooked
                .get_mut(&event.pane)
                .filter(|h| event.at >= h.since)
            else {
                continue;
            };
            if hooked.events.len() == EVENTS_KEPT {
                hooked.events.pop_front();
            }
            hooked.events.push_back(event);
        }
    }

    /// The last message of the turn under way in `pane`, once its hooks
    /// report its end: the `Stop` or `StopFailure` of the prompt whose
    /// `UserPromptSubmit` holds the prompt the bot typed. An end that names
    /// no message is not sure: the record ends that turn. That
    /// `UserPromptSubmit` begins the turn of a
    /// prompt that went to an idle agent, before the record shows it.
    ///
    /// # Errors
    /// When the state cannot be saved.
    pub(super) fn hook_end(&mut self, pane: &str) -> Result<Option<String>> {
        if let Some(idle) = self.hook_begun(pane) {
            self.log(&format!("{pane} hook begin"));
            if let Some(waiting) = self.state.pending.get_mut(pane)
                && idle
                && waiting.before.take().is_some()
            {
                self.save()?;
            }
        }
        let Some(hooked) = self.hooked.get_mut(pane) else {
            return Ok(None);
        };
        let Some(prompt) = hooked.prompt.clone() else {
            return Ok(None);
        };
        // A stop hook can make the turn go on: the newest end counts
        let mut newest = None;
        hooked.events.retain(|e| {
            let end = e.event != "UserPromptSubmit" && e.prompt.as_deref() == Some(&prompt);
            if end {
                newest = Some(e.text.clone().unwrap_or_default());
            }
            !end
        });
        if let Some(text) = newest {
            hooked.end = Some(text);
            hooked.applied = false;
        }
        Ok(hooked.end.clone().filter(|text| !text.is_empty()))
    }

    /// Takes the `UserPromptSubmit` of the prompt the bot typed in `pane`
    /// once it comes: its prompt id is the turn's. Whether the agent was
    /// idle when the prompt went, when it came just now.
    fn hook_begun(&mut self, pane: &str) -> Option<bool> {
        let hooked = self.hooked.get_mut(pane).filter(|h| h.prompt.is_none())?;
        let begun = hooked.events.iter().position(|e| {
            e.event == "UserPromptSubmit"
                && e.prompt.is_some()
                && e.text.as_deref().is_some_and(|t| same(t, &hooked.typed))
        })?;
        hooked.prompt = hooked.events.remove(begun).and_then(|e| e.prompt);
        Some(!hooked.busy)
    }

    /// Holds the last message of the turn of `a` that its hooks reported
    /// as its answer, once for each end. A held message that is not it goes
    /// first, as progress. When `ours`, the messages of the turn in the
    /// record, show that message, the record decides: what it holds is as
    /// new or newer.
    pub(super) fn hook_answer(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        chat: Option<&Chat>,
        ours: &[(Option<String>, String)],
    ) -> Result<()> {
        let pane = a.pane_id.as_str();
        let Some(hooked) = self.hooked.get_mut(pane).filter(|h| !h.applied) else {
            return Ok(());
        };
        hooked.applied = true;
        let text = hooked.end.clone().unwrap_or_default();
        let waiting = self.waiting(pane);
        waiting.progress.worked = true;
        let held = waiting.held.as_ref().map(|(held, _)| held.as_str());
        let shown = held.is_some_and(|held| same(held, &text))
            || waiting
                .last
                .as_deref()
                .is_some_and(|last| same(last, &text))
            || ours.iter().any(|(_, t)| same(t, &text));
        if shown {
            return self.save();
        }
        self.flush(a, agents, chat)?;
        let now = self.now();
        let waiting = self.waiting(pane);
        waiting.held = Some((text.clone(), now));
        waiting.progress.said = true;
        self.hook_said.insert(pane.to_owned(), text);
        self.save()
    }

    /// True when the record's message `text` in `pane` is the last message
    /// of a turn that its hooks gave before the record had it: it was
    /// posted already. It is so once.
    pub(super) fn hook_said(&mut self, pane: &str, text: &str) -> bool {
        let said = self
            .hook_said
            .get(pane)
            .is_some_and(|said| same(said, text));
        if said {
            self.hook_said.remove(pane);
        }
        said
    }

    /// Forgets what the hooks reported of the turn in `pane`.
    pub(super) fn hook_over(&mut self, pane: &str) {
        self.hooked.remove(pane);
    }

    /// Keeps what the hooks reported of the turn in `pane` over `step`,
    /// which ends the turn for a choice: the answer goes on with it.
    pub(super) fn hook_kept(
        &mut self,
        pane: &str,
        step: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let kept = self.hooked.remove(pane);
        let stepped = step(self);
        if let Some(kept) = kept {
            self.hooked.insert(pane.to_owned(), kept);
        }
        stepped
    }
}

/// True when two texts are the same but for whitespace and the lines that
/// mark pasted text, which Claude Code may add to a prompt.
fn same(a: &str, b: &str) -> bool {
    words(a).eq(words(b))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| {
            let line = line.trim();
            !(line.starts_with("<pasted_content id=") || line.starts_with("</pasted_content id="))
        })
        .flat_map(str::split_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_texts_differ_only_in_whitespace_and_paste_marks() {
        assert!(same("[Matrix]\nHi  there\n", "[Matrix] Hi there"));
        assert!(same(
            "[Matrix]\n<pasted_content id=\"1\">\nlong\n</pasted_content id=\"1\">",
            "[Matrix]\nlong"
        ));
        assert!(!same("[Matrix]\nHi", "[Matrix]\nHi!"));
        assert!(!same("[Matrix]\nHi", "Hi"));
        assert!(same("", " \n"));
    }
}
