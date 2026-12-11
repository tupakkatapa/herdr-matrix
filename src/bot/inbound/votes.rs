//! The owner's votes in the polls of the agents.

use super::{Delivery, Then};
use crate::Result;
use crate::bot::polls::CLOSED;
use crate::bot::{Bot, To};

impl Bot {
    /// The owner's first vote in the open poll `poll` of this chat, from
    /// the own chat of the agent in `own_pane` or the main chat, ends it
    /// and goes to its agent as a note: `Poll "<question>": <option>`. A
    /// vote with no answer, or with an answer that is not an option, does
    /// nothing. When the agent is gone, the chat says so quietly. While
    /// herdr cannot list the agents, the poll stays open.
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
            .position(|p| p.event == poll && p.room == room)
        else {
            return Ok(());
        };
        let post = &self.state.polls[at];
        let Some(option) = answers
            .first()
            .and_then(|id| id.parse::<usize>().ok())
            .and_then(|n| post.options.get(n.checked_sub(1)?))
            .cloned()
        else {
            return Ok(());
        };
        let agents = self.agents()?;
        let post = self.state.polls.remove(at);
        self.save()?;
        let Some(a) = agents.iter().find(|a| self.status_owner(a) == post.owner) else {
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
        let given = self.give_note(a, Delivery::Vote, note, chat.as_ref(), Then::Nothing);
        self.end_poll(&post, &format!("{CLOSED} Answer: {option}"));
        given
    }
}
