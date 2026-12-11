//! The owner's votes in the polls of the agents.

use super::{Delivery, Then};
use crate::Result;
use crate::bot::polls::CLOSED;
use crate::bot::{Bot, To};

impl Bot {
    /// The owner's first vote in the open poll `poll` of this chat, from
    /// the own chat of the agent in `own_pane` or the main chat, goes to
    /// its agent as a note: `Poll "<question>": <option>`. The poll ends
    /// once the note reached the agent; until then, it takes no other
    /// vote. A vote with no answer, or with an answer that is not an
    /// option, does nothing. When the agent is gone, the chat says so
    /// quietly. While herdr cannot list the agents, the poll stays open.
    pub(super) fn vote(
        &mut self,
        poll: &str,
        answers: &[String],
        own_pane: Option<&str>,
    ) -> Result<()> {
        let chat = own_pane.and_then(|p| self.state.own_chats.get(p)).cloned();
        let (room, _) = self.room(chat.as_ref())?;
        let Some(at) = self
            .state
            .polls
            .iter()
            .position(|p| p.event == poll && p.room == room && p.voted.is_none())
        else {
            return Ok(());
        };
        let post = self.state.polls[at].clone();
        let Some(option) = answers
            .first()
            .and_then(|id| id.parse::<usize>().ok())
            .and_then(|n| post.options.get(n.checked_sub(1)?))
            .cloned()
        else {
            return Ok(());
        };
        let agents = self.agents()?;
        let Some(a) = agents.iter().find(|a| self.status_owner(a) == post.owner) else {
            self.state.polls.remove(at);
            self.save()?;
            self.log(&format!(
                "poll of \"{}\" closed: its agent is not running",
                post.owner
            ));
            self.end_poll(&post, CLOSED);
            let said = format!("**{}** is gone; your vote was not sent.", post.name);
            self.say(&said, To::chat(chat.as_ref()).quiet())?;
            return Ok(());
        };
        let note = format!("Poll \"{}\": {option}", post.question);
        let event = post.event;
        self.state.polls[at].voted = Some(option);
        if let Err(err) = self.save() {
            self.state.polls[at].voted = None;
            return Err(err);
        }
        self.give_note(a, Delivery::Vote, note, chat.as_ref(), Then::EndPoll(event))
    }

    /// What follows the note of the owner's vote in the poll `event`: the
    /// poll ends when the note `reached` the agent, else it takes a vote
    /// again.
    pub(super) fn vote_sent(&mut self, event: &str, reached: bool) {
        let Some(post) = self.state.polls.iter().find(|p| p.event == event) else {
            return;
        };
        match post.voted.clone() {
            Some(option) if reached => {
                self.close_poll(event, &format!("{CLOSED} Answer: {option}"));
            }
            _ => self.unvote(event),
        }
    }

    /// Opens again each poll whose vote waits for no note, as after a
    /// restart, which loses the held notes; the chat of each says so
    /// quietly.
    pub(in crate::bot) fn reopen_lost_votes(&mut self) {
        let lost: Vec<(String, String, String)> = self
            .state
            .polls
            .iter()
            .filter(|p| p.voted.is_some())
            .filter(|p| {
                !self
                    .held_notes
                    .iter()
                    .any(|n| matches!(&n.then, Then::EndPoll(event) if *event == p.event))
            })
            .map(|p| (p.event.clone(), p.room.clone(), p.name.clone()))
            .collect();
        for (event, room, name) in lost {
            self.unvote(&event);
            let chat = self
                .state
                .own_chats
                .values()
                .find(|c| c.room == room)
                .cloned();
            self.notice(&vote_again(&name), To::chat(chat.as_ref()).quiet());
        }
    }
}

/// What the chat says when the vote in a poll of the agent `name` did not
/// reach it.
pub(super) fn vote_again(name: &str) -> String {
    format!("**{name}** did not get your vote. Vote again in the poll.")
}
