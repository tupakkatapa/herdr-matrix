//! Notes the bot writes to an agent for the owner, held while the agent
//! waits on a choice.

use super::votes::vote_again;
use super::{Delivery, HeldNote, Then};
use crate::bot::poll::Expect;
use crate::bot::{Bot, STALE, To, herdr_failed};
use crate::herdr::{self, Agent, Status};
use crate::state::{Chat, InCall, Origin};
use crate::{Error, Result};

impl Bot {
    /// The agent in `pane` for a note of `kind`; none, logged, when it is
    /// not running.
    pub(super) fn note_taker<'a>(
        &self,
        pane: &str,
        agents: &'a [Agent],
        kind: Delivery,
    ) -> Option<&'a Agent> {
        let a = agents.iter().find(|a| a.pane_id == pane);
        if a.is_none() {
            self.log(&format!("{pane} {kind} dropped: it is not running"));
        }
        a
    }

    /// Sends a note of `kind` to `a`, then does what follows it. While `a`
    /// waits on a choice, typed text would answer the choice: the note is
    /// held, and so is one behind held notes. The chat says so quietly,
    /// except for a deletion.
    pub(super) fn give_note(
        &mut self,
        a: &Agent,
        kind: Delivery,
        text: String,
        chat: Option<&Chat>,
        then: Then,
    ) -> Result<()> {
        let note = HeldNote {
            pane: a.pane_id.clone(),
            name: a.name.clone(),
            kind,
            text,
            chat: chat.cloned(),
            at: self.now(),
            then,
        };
        let blocked = a.status == Status::Blocked;
        if !blocked && !self.held_notes.iter().any(|n| n.pane == a.pane_id) {
            return self.send_note(a, note);
        }
        let why = if blocked {
            "it waits on a choice"
        } else {
            "notes wait before it"
        };
        self.log(&format!("{} {kind} held: {why}", a.pane_id));
        self.held_notes.push(note);
        let Some(what) = kind.held() else {
            return Ok(());
        };
        let name = &a.name;
        let said = if blocked {
            format!("**{name}** waits on a choice; {what} goes to it after that.")
        } else {
            format!("**{name}** has notes waiting; {what} goes to it after them.")
        };
        let thread = self.turn_thread(&a.pane_id);
        self.say(&said, To::chat(chat).quiet().thread(thread.as_ref()))?;
        Ok(())
    }

    fn send_note(&mut self, a: &Agent, note: HeldNote) -> Result<()> {
        let chat = note.chat.as_ref();
        let sent = self.note(a, note.kind, &note.text, chat);
        let arrived = matches!(sent, Ok(true));
        match note.then {
            Then::EndPoll(event) => self.vote_sent(&event, arrived),
            _ if !arrived => {}
            Then::Nothing => {}
            Then::Remember(id, text) => self.remember(&id, &a.pane_id, &text, chat),
            Then::Reacted(id, reacted) => self.owner_reacted(id.as_deref(), reacted),
        }
        sent.map(|_| ())
    }

    /// Sends the held notes of the agents that no longer wait on a choice,
    /// in the order they came. One older than `STALE` is dropped, also
    /// when its agent is gone, and its chat is told, but for a deletion.
    pub(in crate::bot) fn release_notes(&mut self, agents: &[Agent]) {
        let now = self.now();
        let stale = |n: &HeldNote| now - n.at > STALE.as_secs_f64();
        let (go, wait): (Vec<HeldNote>, Vec<HeldNote>) = std::mem::take(&mut self.held_notes)
            .into_iter()
            .partition(|n| {
                stale(n)
                    || agents
                        .iter()
                        .any(|a| a.pane_id == n.pane && a.status != Status::Blocked)
            });
        self.held_notes = wait;
        for note in go {
            let pane = note.pane.clone();
            let minutes = STALE.as_secs_f64() / 60.0;
            let done = match agents.iter().find(|a| a.pane_id == pane) {
                Some(a) if !stale(&note) => self.send_note(a, note),
                Some(_) => self.drop_note(
                    &note,
                    &format!("it waited on a choice for {minutes:.0} minutes"),
                ),
                None => self.drop_note(&note, "it is not running"),
            };
            if let Err(err) = done {
                self.log(&format!("error: {pane}: {err}"));
            }
        }
    }

    fn drop_note(&mut self, note: &HeldNote, why: &str) -> Result<()> {
        self.log(&format!("{} {} dropped: {why}", note.pane, note.kind));
        let Some(what) = note.kind.held() else {
            return Ok(());
        };
        let thread = self.turn_thread(&note.pane);
        let to = To::chat(note.chat.as_ref()).thread(thread.as_ref());
        let said = format!("**{}** did not get {what}.", note.name);
        if let Then::EndPoll(event) = &note.then {
            self.unvote(event);
            self.say(&vote_again(&note.name), to.quiet())?;
            return Ok(());
        }
        // A correction is worth sending again
        if note.kind == Delivery::Correction {
            self.say(&format!("{said} Send it as a new message."), to)?;
        } else {
            self.say(&said, to.quiet())?;
        }
        Ok(())
    }

    /// Sends a note, a prompt the bot writes for the owner, to `a`, and
    /// waits for its answer; a turn under way keeps its held message and
    /// its chat. True when it reached the agent.
    fn note(&mut self, a: &Agent, kind: Delivery, text: &str, chat: Option<&Chat>) -> Result<bool> {
        let pane = a.pane_id.as_str();
        let turn = self.turn(a);
        // A note to a turn under way leaves that turn as it is
        let aloud = !self.state.pending.contains_key(pane) && self.aloud(a, chat);
        let (mark, cut) = self.cut_mark(self.mark(kind, aloud), chat, pane);
        let typed = format!("{mark}\n{text}");
        let asked = self.now();
        let herdr = self.deps.herdr.as_mut();
        match herdr::prompt(herdr, pane, &typed) {
            Err(Error::Herdr(out)) => {
                let said = herdr_failed("send to", &a.name, &out);
                self.say(&said, To::chat(chat).pane(pane))?;
                return Ok(false);
            }
            other => other?,
        }
        if cut {
            self.call_cut_told(chat);
        }
        self.log(&format!("{pane} {kind} {}", text.chars().count()));
        if !self.state.pending.contains_key(pane) {
            let origin = Origin {
                own: chat.is_some(),
                ..Origin::default()
            };
            let what = Expect {
                origin,
                spoken: self.spoken(kind),
                call: if aloud { InCall::Aloud } else { InCall::No },
                ..Expect::default()
            };
            self.expect(pane, &turn, what);
            self.hook_typed(a, &typed, asked);
        }
        Ok(true)
    }
}
