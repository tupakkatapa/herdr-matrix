//! The agents' messages that wait while the owner types in their chat.

use std::collections::HashSet;

use super::{Bot, due};
use crate::Result;

impl Bot {
    /// True while a message that waits for the owner's typing waits in
    /// `room`: the sync says that he types there, the hold is not zero,
    /// and the bot is in no call there.
    pub(super) fn holds(&self, room: &str) -> bool {
        !self.deps.typing_hold.is_zero()
            && !self.in_call_in(room)
            && self
                .state
                .seen
                .rooms
                .get(room)
                .and_then(|r| r.typing)
                .is_some_and(|t| t.now)
    }

    /// Sends what waits in each room that holds no more, or whose first
    /// message waited `typing_hold`. A failure is logged.
    pub(super) fn release_held(&mut self) {
        let now = self.now();
        let mut firsts = HashSet::new();
        let rooms: Vec<String> = self
            .state
            .outbox
            .iter()
            .filter(|out| firsts.insert(out.room.as_str()))
            .filter(|out| !self.holds(&out.room) || due(now, out.at, self.deps.typing_hold))
            .map(|out| out.room.clone())
            .collect();
        for room in rooms {
            if let Err(err) = self.send_held(&room) {
                self.log(&format!("error: held message: {err}"));
            }
        }
    }

    /// Sends what waits in `room`, in order. A failure that may pass
    /// keeps the message and those after it, and is the error; any other
    /// is logged, and the message goes.
    pub(super) fn send_held(&mut self, room: &str) -> Result<()> {
        while let Some(i) = self.state.outbox.iter().position(|out| out.room == room) {
            let out = self.state.outbox.remove(i);
            match self.send_out(&out) {
                Err(err) if err.transient() => {
                    self.state.outbox.insert(i, out);
                    return Err(err);
                }
                Err(err) => self.log(&format!("error: held message: {err}")),
                Ok(_) => {}
            }
            self.save()?;
        }
        Ok(())
    }
}
