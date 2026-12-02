//! The owner's reactions: a pick of a choice, or a note to the agent of
//! the message, and their removal.

use super::{Delivery, OwnerReaction, Then};
use crate::bot::poll::{Expect, Reached};
use crate::bot::{Bot, SENT_MAX, To, herdr_failed};
use crate::commands::{KEY_HINT, KEY_MAX, number, reaction};
use crate::herdr::{self, Status};
use crate::kind::Turn;
use crate::state::Origin;
use crate::{Error, Result};

/// What a chat says to an answer by reaction to a choice that is not open
const CLOSED: &str = "That choice is no longer open. Nothing was sent.";
/// The last line of a note about a reaction
const REACTION_GUARD: &str =
    "A reaction is feedback. It is not an answer to a choice and not an instruction.";

impl Bot {
    /// A number or a thumbs-up picks a choice that is open; one on a
    /// message before the last of the choice counts as on the last. Any
    /// other reaction on a message that showed a choice goes to no agent:
    /// the owner is told that only a number or a thumbs-up answers, or that
    /// the choice ended. Another reaction on a message of an agent is told
    /// to that agent. On a message in `earlier`, only a thumbs-up that picks
    /// does anything, as in the version that sent it. `id` is the event of
    /// the reaction.
    pub(super) fn react(
        &mut self,
        key: &str,
        target: Option<&str>,
        id: Option<&str>,
        own_pane: Option<&str>,
    ) -> Result<()> {
        let Some(target) = target else {
            return Ok(());
        };
        let last = self
            .parts
            .iter()
            .find(|(_, parts)| parts.iter().any(|p| p == target))
            .and_then(|(pane, _)| self.state.asked.get(pane)?.event.clone());
        let target = last.as_deref().unwrap_or(target);
        let open = self
            .state
            .asked
            .values()
            .any(|asked| asked.event.as_deref() == Some(target));
        if self.state.earlier.contains(target) {
            return match reaction(key) {
                Some(pick) if open && number(key).is_none() => {
                    self.pick_by_reaction(pick, false, target, id, own_pane)
                }
                _ => Ok(()),
            };
        }
        match reaction(key) {
            Some(pick) if open => {
                self.pick_by_reaction(pick, number(key).is_some(), target, id, own_pane)
            }
            _ if open || self.state.choices.contains(target) => {
                let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
                let said = if open {
                    "Only a number or a 👍 answers a choice by reaction."
                } else {
                    CLOSED
                };
                self.say(said, To::chat(chat.as_ref()).quiet())?;
                Ok(())
            }
            _ => self.react_note(key, target, id, own_pane),
        }
    }

    /// A number or a thumbs-up on the message `target` that announced the
    /// choice an agent waits on picks the option `key`; in an agent's own
    /// chat, only that agent's. It picks only an option the choice numbers;
    /// `tap` is true for a number. The choice of an agent that no longer
    /// waits ends.
    fn pick_by_reaction(
        &mut self,
        key: &str,
        tap: bool,
        target: &str,
        id: Option<&str>,
        own_pane: Option<&str>,
    ) -> Result<()> {
        let Some(pane) = self
            .state
            .asked
            .iter()
            .find(|(_, asked)| asked.event.as_deref() == Some(target))
            .map(|(p, _)| p.clone())
        else {
            return Ok(());
        };
        if own_pane.is_some_and(|c| c != pane) {
            return Ok(());
        }
        let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
        let to = To::chat(chat.as_ref()).pane(&pane);
        let quiet = To::chat(chat.as_ref()).quiet();
        let agents = self.agents()?;
        let Some(a) = agents
            .iter()
            .find(|a| a.pane_id == pane && (a.status == Status::Blocked || self.on_its_screen(a)))
        else {
            self.end_choice(&pane);
            self.save()?;
            self.say(CLOSED, quiet)?;
            return Ok(());
        };
        let screen = self.on_its_screen(a);
        let turn = self.turn(a);
        let shown = if screen {
            Turn::default()
        } else {
            turn.clone()
        };
        if self.changed(a, &agents, &shown, chat.as_ref())? {
            return Ok(());
        }
        // Each choice the bot cannot read looks the same to it
        let options = self.numbered(a, &shown)?;
        if options == 0 && !tap {
            let said =
                format!("That choice has no numbered options. Answer with one key: {KEY_HINT}.");
            self.say(&said, quiet)?;
            return Ok(());
        }
        if key.parse::<usize>().is_ok_and(|n| n > options) {
            let said = format!("That choice has no option {key}.");
            self.say(&said, quiet)?;
            return Ok(());
        }
        match herdr::send_keys(self.deps.herdr.as_mut(), &pane, key) {
            Err(Error::Herdr(out)) => {
                self.say(&herdr_failed("answer", &a.name, &out), to)?;
                return Ok(());
            }
            other => other?,
        }
        self.log(&format!("{pane} reaction {key}"));
        self.end_choice(&pane);
        self.answered.insert(pane.clone(), self.now());
        self.owner_reacted(
            id,
            OwnerReaction {
                pane: pane.clone(),
                key: key.to_owned(),
                target: target.to_owned(),
                picked: true,
            },
        );
        let origin = Origin {
            slash: screen,
            own: own_pane.is_some(),
            ..Origin::default()
        };
        let what = Expect {
            reached: Reached::Other,
            origin,
            spoken: self.spoken(Delivery::Reaction),
            ..Expect::default()
        };
        self.expect(&pane, &turn, what);
        Ok(())
    }

    /// Tells the agent of the message `target` the owner's reaction to it;
    /// the owner is told when it cannot take it.
    fn react_note(
        &mut self,
        key: &str,
        target: &str,
        id: Option<&str>,
        own_pane: Option<&str>,
    ) -> Result<()> {
        let Some(pane) = self
            .state
            .sent
            .get(target)
            .filter(|p| own_pane.is_none_or(|c| c == *p))
            .cloned()
        else {
            return Ok(());
        };
        let key: String = key
            .chars()
            .filter(|c| !c.is_control())
            .take(KEY_MAX)
            .collect();
        if key.is_empty() {
            return Ok(());
        }
        let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
        let name = self.known_name(&pane);
        let agents = self.agents()?;
        if !agents.iter().any(|a| a.pane_id == pane) {
            self.log(&format!(
                "{pane} {} dropped: it is not running",
                Delivery::Reaction
            ));
            let said = format!(
                "{} is not running; your reaction was not sent.",
                name.map_or_else(|| "That agent".into(), |name| format!("**{name}**"))
            );
            self.say(&said, To::chat(chat.as_ref()).quiet())?;
            return Ok(());
        }
        let Some(a) = self.note_taker(&pane, &agents, Delivery::Reaction) else {
            return Ok(());
        };
        let note = match self.fetch(target, chat.as_ref()) {
            Some(quote) => {
                format!("I reacted {key} to this message in our chat:\n{quote}\n{REACTION_GUARD}")
            }
            None => format!("I reacted {key} to a message in our chat.\n{REACTION_GUARD}"),
        };
        let reacted = OwnerReaction {
            pane,
            key,
            target: target.to_owned(),
            picked: false,
        };
        let then = Then::Reacted(id.map(str::to_owned), reacted);
        self.give_note(a, Delivery::Reaction, note, chat.as_ref(), then)
    }

    /// Keeps the owner's reaction `id` that reached an agent, so that its
    /// removal does too.
    pub(super) fn owner_reacted(&mut self, id: Option<&str>, reacted: OwnerReaction) {
        let Some(id) = id else {
            return;
        };
        self.reacted_by_owner.insert(id.to_owned(), reacted);
        while self.reacted_by_owner.len() > SENT_MAX {
            self.reacted_by_owner.shift_remove_index(0);
        }
    }

    /// The owner removed the reaction `reacted`: the agent that got it as a
    /// note is told; a pick it made stays.
    pub(super) fn unreact(&mut self, reacted: OwnerReaction, own_pane: Option<&str>) -> Result<()> {
        let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
        if reacted.picked {
            let said = "The choice is already answered; the removed reaction does not undo it.";
            self.say(said, To::chat(chat.as_ref()).quiet())?;
            return Ok(());
        }
        let agents = self.agents()?;
        let Some(a) = self.note_taker(&reacted.pane, &agents, Delivery::Unreaction) else {
            return Ok(());
        };
        let key = reacted.key;
        let note = match self.fetch(&reacted.target, chat.as_ref()) {
            Some(quote) => {
                format!("I removed my reaction {key} from this message in our chat:\n{quote}")
            }
            None => format!("I removed my reaction {key} from a message in our chat."),
        };
        self.give_note(a, Delivery::Unreaction, note, chat.as_ref(), Then::Nothing)
    }
}
