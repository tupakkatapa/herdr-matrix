//! The agents' messages that wait while the owner types in their chat.

use std::collections::HashSet;
use std::time::Duration;

use super::inbound::failure;
use super::{Bot, STALE, To, UPLOAD_RETRY, UPLOAD_TRIES, due};
use crate::state::{Chat, Outgoing, Unsent};
use crate::{Error, Result};

/// The wait before a room tries again the first message of its outbox
/// after it failed; it doubles after each failure in a row
const RETRY: Duration = Duration::from_mins(1);

/// A room whose outbox failed to send its first message: the failures in
/// a row, when the first and the last were, and the last error.
pub(super) struct Stuck {
    failures: u32,
    first: f64,
    at: f64,
    err: Error,
}

impl Stuck {
    /// The last error.
    pub(super) fn said(&self) -> String {
        self.err.to_string()
    }

    /// The wait after the last failure: `UPLOAD_RETRY` for a file, else
    /// `RETRY`, twice as long after each failure in a row, up to `STALE`
    /// after the first.
    fn wait(&self, file: bool) -> Duration {
        if file {
            return UPLOAD_RETRY;
        }
        let doubled = RETRY.saturating_mul(1 << self.failures.saturating_sub(1).min(20));
        let left = self.first + STALE.as_secs_f64() - self.at;
        doubled.min(Duration::try_from_secs_f64(left).unwrap_or_default())
    }
}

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

    /// Sends what waits in each room that failed to send it, that holds no
    /// more, or whose first message waited `typing_hold`.
    pub(super) fn release_held(&mut self) {
        let now = self.now();
        let mut firsts = HashSet::new();
        let rooms: Vec<String> = self
            .state
            .outbox
            .iter()
            .filter(|out| firsts.insert(out.room.as_str()))
            .filter(|out| {
                self.stuck.contains_key(&out.room)
                    || !self.holds(&out.room)
                    || due(now, out.at, self.deps.typing_hold)
            })
            .map(|out| out.room.clone())
            .collect();
        for room in rooms {
            if let Err(err) = self.send_held(&room, false) {
                self.log(&format!("error: {err}"));
            }
        }
    }

    /// Sends what waits in `room`, in order; after a failure, the first
    /// message waits as `Stuck::wait` says, or goes at once `now`. False
    /// when a message failed: it stays, with those after it, and the
    /// journal says so when its error changed. One that waited longer
    /// than `STALE` and failed goes, as does a file that failed as a
    /// queued file gives up; the chat then says so, as of such a message
    /// sent at once.
    ///
    /// # Errors
    /// When the state cannot be saved.
    pub(super) fn send_held(&mut self, room: &str, now: bool) -> Result<bool> {
        let mut notices = Vec::new();
        let sent = self.send_queue(room, now, &mut notices);
        for (text, chat) in notices {
            self.notice(&text, To::chat(chat.as_ref()).quiet());
        }
        sent
    }

    /// `send_held`; what the chat says goes to `notices`.
    fn send_queue(
        &mut self,
        room: &str,
        mut now: bool,
        notices: &mut Vec<(String, Option<Chat>)>,
    ) -> Result<bool> {
        while let Some(i) = self.state.outbox.iter().position(|out| out.room == room) {
            let at = self.now();
            if let Some(stuck) = self.stuck.remove(room) {
                let out = &self.state.outbox[i];
                if at - out.at > STALE.as_secs_f64() {
                    let out = self.state.outbox.remove(i);
                    self.unsent(&out, &stuck.err, notices);
                    self.stuck.insert(room.to_owned(), stuck);
                    self.save()?;
                    continue;
                }
                let waits = !now
                    && !due(
                        at,
                        stuck.at,
                        stuck.wait(matches!(out.unsent, Unsent::File(_))),
                    );
                self.stuck.insert(room.to_owned(), stuck);
                if waits {
                    return Ok(false);
                }
            }
            now = false;
            let out = self.state.outbox[i].clone();
            let Err(err) = self.send_out(&out) else {
                self.state.outbox.remove(i);
                self.stuck.remove(room);
                self.save()?;
                continue;
            };
            let failures = self.held_failed(room, err, at);
            let stuck = &self.stuck[room];
            // A refusal of this message goes at once and blocks nothing; a
            // failure that would stop any message keeps the queue
            let passes =
                stuck.err.transient() || matches!(stuck.err, Error::Http { status: 401, .. });
            let gives_up =
                !passes || (matches!(out.unsent, Unsent::File(_)) && failures >= UPLOAD_TRIES);
            if !gives_up {
                return Ok(false);
            }
            self.state.outbox.remove(i);
            if let Some(stuck) = self.stuck.remove(room) {
                self.unsent(&out, &stuck.err, notices);
            }
            self.save()?;
        }
        self.stuck.remove(room);
        Ok(true)
    }

    /// Keeps that the first message of the outbox of `room` failed with
    /// `err` at `at`, and logs `err` when it differs from the one before.
    /// The failures in a row.
    fn held_failed(&mut self, room: &str, err: Error, at: f64) -> u32 {
        let said = err.to_string();
        if self.stuck.get(room).is_none_or(|s| s.said() != said) {
            self.log(&format!("error: held message: {said}"));
        }
        if let Some(stuck) = self.stuck.get_mut(room) {
            stuck.failures += 1;
            stuck.at = at;
            stuck.err = err;
            return stuck.failures;
        }
        let first = Stuck {
            failures: 1,
            first: at,
            at,
            err,
        };
        self.stuck.insert(room.to_owned(), first);
        1
    }

    /// Logs that `out` did not go, as `err` failed it, and keeps in
    /// `notices` what its chat says of that.
    fn unsent(&mut self, out: &Outgoing, err: &Error, notices: &mut Vec<(String, Option<Chat>)>) {
        self.log(&format!("held message dropped: {err}"));
        let chat = self
            .state
            .own_chats
            .values()
            .find(|chat| chat.room == out.room)
            .cloned();
        let text = match &out.unsent {
            Unsent::Message(name) => failure(&format!("send {name}'s message"), err),
            Unsent::File(name) => format!("Could not send {name}: {err}"),
            Unsent::Voice => {
                let pane = out.pane.as_deref().unwrap_or_default();
                self.log(&format!("error: {pane} voice reply: {err}"));
                if !self.told.insert("speak") {
                    return;
                }
                failure("speak the answer", err)
            }
            Unsent::Notice => return,
        };
        notices.push((text, chat));
    }

    /// Drops what waits in `room`, which someone else is in: it never goes
    /// there.
    pub(super) fn drop_outbox(&mut self, room: &str) {
        let before = self.state.outbox.len();
        self.state.outbox.retain(|out| out.room != room);
        self.stuck.remove(room);
        if self.state.outbox.len() < before {
            self.log(&format!(
                "held messages in {room} dropped: someone else is in it"
            ));
        }
    }
}
