//! The polls of the agents: a single choice in the agent's chat, which the
//! owner's first vote answers and ends.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::inbound::working_in;
use super::{Bot, MARK, STALE, due, same_dir};
use crate::herdr::Agent;
use crate::inbox::{self, PollEntry};
use crate::matrix::{Api as _, As};
use crate::state::{PollEnd, PollPost};
use crate::{Error, Result, wake};

/// Options of a poll, at least and at most
const OPTIONS_MIN: usize = 2;
const OPTIONS_MAX: usize = 6;
/// Characters of the question of a poll at most
const QUESTION_MAX: usize = 300;
/// Characters of an option of a poll at most
const OPTION_MAX: usize = 100;
/// Open polls of an agent at most
const OPEN_POLLS_MAX: usize = 5;
/// How long a poll stays open at most
const OPEN_MAX: Duration = Duration::from_hours(24 * 7);
/// The event types of the start and the end of a poll. Room versions
/// without extensible events permit only the unstable types of MSC3381,
/// which Element X sends and reads.
const START: &str = "org.matrix.msc3381.poll.start";
const END: &str = "org.matrix.msc3381.poll.end";
/// The text of the end of a poll that no vote answered
pub(super) const CLOSED: &str = "The poll is closed.";

/// The question and the options of a poll from an agent, each on one line,
/// its spaces as `wake::clean_text` and `split_whitespace` make them.
///
/// # Errors
/// When there are fewer than `OPTIONS_MIN` options or more than
/// `OPTIONS_MAX`, when the question or an option is empty, longer than
/// `QUESTION_MAX` or `OPTION_MAX`, or starts with the mark of the bot, or
/// when two options are the same but for case.
pub fn checked_poll(question: &str, options: &[String]) -> Result<(String, Vec<String>)> {
    let count = options.len();
    if !(OPTIONS_MIN..=OPTIONS_MAX).contains(&count) {
        return Err(Error::Refused(format!(
            "a poll has {OPTIONS_MIN} to {OPTIONS_MAX} options, not {count}"
        )));
    }
    let question = checked(question, "the question", QUESTION_MAX)?;
    let mut checked_options: Vec<String> = Vec::new();
    for (i, option) in options.iter().enumerate() {
        let what = format!("option {}", i + 1);
        let option = checked(option, &what, OPTION_MAX)?;
        if checked_options
            .iter()
            .any(|o| o.to_lowercase() == option.to_lowercase())
        {
            return Err(Error::Refused(format!("{what} is the same as one before")));
        }
        checked_options.push(option);
    }
    Ok((question, checked_options))
}

/// `text` on one line; `what` names it in a refusal.
fn checked(text: &str, what: &str, max: usize) -> Result<String> {
    let text = wake::clean_text(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let refused = |why: &str| Err(Error::Refused(format!("{what} {why}")));
    if text.is_empty() {
        return refused("is empty");
    }
    if text.starts_with(MARK) {
        return refused(&format!("starts with {MARK}"));
    }
    if text.chars().count() > max {
        return refused(&format!("is longer than {max} characters"));
    }
    Ok(text)
}

impl Bot {
    /// The queue of polls of the agent working in `cwd`: its own for a
    /// confined agent, else the shared one; none when it may post no poll.
    fn poll_queue(&self, cwd: Option<&str>) -> Option<&PathBuf> {
        let settings = cwd.and_then(|cwd| self.deps.agents.iter().find(|s| same_dir(&s.cwd, cwd)));
        match settings {
            Some(s) => match &s.sandbox {
                Some(sandbox) => sandbox.poll.as_ref(),
                None if s.poll == Some(false) => None,
                None => self.deps.poll.as_ref(),
            },
            None => self.deps.poll.as_ref(),
        }
    }

    /// The queues of polls: the shared one, and those of the confined
    /// agents, each with the folder of its agent.
    fn poll_queues(&self) -> Vec<(PathBuf, Option<String>)> {
        let confined = self.deps.agents.iter().filter_map(|s| {
            let dir = s.sandbox.as_ref()?.poll.clone()?;
            Some((dir, Some(s.cwd.clone())))
        });
        self.deps
            .poll
            .clone()
            .map(|dir| (dir, None))
            .into_iter()
            .chain(confined)
            .collect()
    }

    /// True when a queue of polls holds an entry.
    pub(super) fn polls_queued(&self) -> bool {
        self.poll_queues().iter().any(|(dir, _)| inbox::queued(dir))
    }

    /// Posts the polls the agents queued, in order. An entry of the shared
    /// queue is of the agent in its pane, one of a confined agent's queue
    /// of that agent, whatever the entry names. A queue that cannot be
    /// read holds nothing. An entry that cannot be posted is logged. A poll
    /// that waits goes back to its queue, and so do those after it; so
    /// does one that Matrix fails to take for a while, until it is older
    /// than `STALE`.
    pub(super) fn take_polls(&mut self, agents: &[Agent]) {
        for (dir, cwd) in self.poll_queues() {
            let label = format!("polls in {}", dir.display());
            let mut taken = Vec::new();
            self.retry(&label, Duration::ZERO, |bot| {
                taken = inbox::take_polls(&dir, bot.now(), &*bot.deps.log)?;
                Ok(())
            });
            let mut waits = false;
            for entry in taken {
                let of = cwd.as_deref().unwrap_or(&entry.pane);
                let a = match self.poll_agent(&entry, &dir, cwd.as_deref(), agents) {
                    Ok(a) => a,
                    Err(why) => {
                        self.log(&format!("poll for \"{of}\" dropped: {why}"));
                        continue;
                    }
                };
                if !waits {
                    match self.post_poll(a, &entry) {
                        Ok(true) => continue,
                        Ok(false) => waits = true,
                        Err(err) if err.transient() && !due(self.now(), entry.at, STALE) => {
                            self.log(&format!("error: {} poll: {err}", a.pane_id));
                            waits = true;
                        }
                        Err(err) => {
                            self.log(&format!("error: {} poll: {err}", a.pane_id));
                            continue;
                        }
                    }
                }
                if let Err(err) = inbox::queue_poll(&dir, &entry) {
                    self.log(&format!("error: {} poll: {err}", a.pane_id));
                }
            }
        }
    }

    /// The agent of an entry from the queue `dir`: the one working in
    /// `cwd`, else the one in the pane it names. Why, when the entry is
    /// not of an agent that may post a poll by this queue.
    fn poll_agent<'a>(
        &self,
        entry: &PollEntry,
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
        if self.poll_queue(a.cwd.as_deref()) != Some(dir) {
            return Err("polls are off for this agent".into());
        }
        Ok(a)
    }

    /// Posts the poll `entry` of `a` in its own chat, else in the main
    /// chat, where the question names it. A poll waits while the owner
    /// types in the chat or messages wait there, so that it lets none of
    /// them go: false then.
    ///
    /// # Errors
    /// When the poll is not valid, when the agent has `OPEN_POLLS_MAX`
    /// open polls, or when Matrix fails.
    fn post_poll(&mut self, a: &Agent, entry: &PollEntry) -> Result<bool> {
        let (question, options) = checked_poll(&entry.question, &entry.options)?;
        let owner = self.status_owner(a);
        let open = |p: &&PollPost| p.owner == owner && p.ending.is_none();
        if self.state.polls.iter().filter(open).count() >= OPEN_POLLS_MAX {
            return Err(Error::Refused(format!(
                "the agent has {OPEN_POLLS_MAX} open polls"
            )));
        }
        let chat = self.state.own_chats.get(&a.pane_id).cloned();
        let (room, by) = self.room(chat.as_ref())?;
        if self.holds(&room) || self.state.outbox.iter().any(|out| out.room == room) {
            return Ok(false);
        }
        let shown = match chat {
            Some(_) => question.clone(),
            None => format!("{}: {question}", a.name),
        };
        let content = start_content(&shown, &options);
        let key = format!("poll {room} {content}");
        let event = self
            .send_once(&key, |bot, txn| {
                bot.matrix.send_event(&room, by, START, txn, &content)
            })?
            .ok_or_else(|| Error::Malformed("a sent poll without an event id".into()))?;
        self.state.polls.push(PollPost {
            room,
            event,
            user: match by {
                As::Bot => None,
                As::User(user) => Some(user.to_owned()),
            },
            owner,
            pane: a.pane_id.clone(),
            name: a.name.clone(),
            question,
            options,
            at: self.now(),
            voted: None,
            ending: None,
        });
        self.save()?;
        self.log(&format!("{} poll posted", a.pane_id));
        Ok(true)
    }

    /// Ends the poll of the event `event` with `text`, then forgets it. An
    /// end that Matrix fails for a while is tried again at each poll, as
    /// `end_old_polls` does, until it is older than `STALE`.
    pub(super) fn close_poll(&mut self, event: &str, text: &str) {
        let now = self.now();
        let Some(post) = self.state.polls.iter_mut().find(|p| p.event == event) else {
            return;
        };
        if post.ending.is_none() {
            post.ending = Some(PollEnd {
                text: text.to_owned(),
                since: now,
            });
        }
        self.end_closing(event);
    }

    /// Sends the end of the closed poll of the event `event`, and forgets
    /// the poll; one that fails for a while and is not older than `STALE`
    /// stays for the next try.
    fn end_closing(&mut self, event: &str) {
        let Some(post) = self.state.polls.iter().find(|p| p.event == event).cloned() else {
            return;
        };
        let Some(ending) = &post.ending else {
            return;
        };
        if let Err(err) = self.send_end(&post, &ending.text) {
            self.log(&format!("error: end of poll {event}: {err}"));
            if err.transient() && !due(self.now(), ending.since, STALE) {
                if let Err(err) = self.save() {
                    self.log(&format!("error: {err}"));
                }
                return;
            }
        }
        self.forget_polls(|p| p.event == event);
    }

    /// Forgets the polls that `gone` picks; while the state cannot be
    /// saved, it keeps them.
    fn forget_polls(&mut self, gone: impl Fn(&PollPost) -> bool) {
        let before = self.state.polls.clone();
        self.state.polls.retain(|p| !gone(p));
        if let Err(err) = self.save() {
            self.log(&format!("error: {err}"));
            self.state.polls = before;
        }
    }

    /// Lets the poll of the event `event` take a vote again.
    pub(super) fn unvote(&mut self, event: &str) {
        let Some(post) = self.state.polls.iter_mut().find(|p| p.event == event) else {
            return;
        };
        post.voted = None;
        if let Err(err) = self.save() {
            self.log(&format!("error: {err}"));
        }
    }

    /// Sends the end of the poll `post`, with `text` as what clients
    /// without polls show.
    ///
    /// # Errors
    /// When Matrix fails.
    fn send_end(&mut self, post: &PollPost, text: &str) -> Result<()> {
        let by = post.user.as_deref().map_or(As::Bot, As::User);
        let content = json!({
            "m.relates_to": {"rel_type": "m.reference", "event_id": post.event},
            END: {},
            "org.matrix.msc1767.text": text,
            "m.text": [{"body": text}],
            "body": text,
        });
        let key = format!("poll end {}", post.event);
        let room = &post.room;
        self.send_once(&key, |bot, txn| {
            bot.matrix.send_event(room, by, END, txn, &content)
        })?;
        Ok(())
    }

    /// Ends each poll in `room`, as of a chat that ends, and forgets it,
    /// also when the end fails.
    pub(super) fn end_room_polls(&mut self, room: &str) {
        let gone: Vec<PollPost> = self
            .state
            .polls
            .iter()
            .filter(|p| p.room == room)
            .cloned()
            .collect();
        for post in &gone {
            if let Err(err) = self.send_end(post, CLOSED) {
                self.log(&format!("error: end of poll {}: {err}", post.event));
            }
            self.log(&format!(
                "poll of \"{}\" closed: its chat ended",
                post.owner
            ));
        }
        if !gone.is_empty() {
            self.forget_polls(|p| p.room == room);
        }
    }

    /// Closes each poll open longer than `OPEN_MAX` at `now`, and tries
    /// again each end that failed.
    pub(super) fn end_old_polls(&mut self, now: f64) {
        let due_now: Vec<(String, bool)> = self
            .state
            .polls
            .iter()
            .filter(|p| p.ending.is_some() || now - p.at > OPEN_MAX.as_secs_f64())
            .map(|p| (p.event.clone(), p.ending.is_some()))
            .collect();
        for (event, closing) in due_now {
            if closing {
                self.end_closing(&event);
                continue;
            }
            if let Some(post) = self.state.polls.iter().find(|p| p.event == event) {
                self.log(&format!("poll of \"{}\" closed: it is old", post.owner));
            }
            self.close_poll(&event, CLOSED);
        }
    }
}

/// The content of the start of a poll of `question` with `options`, single
/// choice, in the unstable form of MSC3381 and the stable one, and as text
/// with numbered options for clients without polls. The id of each option
/// is its number.
fn start_content(question: &str, options: &[String]) -> Value {
    let mut text = question.to_owned();
    for (i, option) in options.iter().enumerate() {
        let _ = write!(text, "\n{}. {option}", i + 1);
    }
    let unstable: Vec<Value> = options
        .iter()
        .enumerate()
        .map(|(i, o)| json!({"id": (i + 1).to_string(), "org.matrix.msc1767.text": o}))
        .collect();
    let stable: Vec<Value> = options
        .iter()
        .enumerate()
        .map(|(i, o)| json!({"m.id": (i + 1).to_string(), "m.text": [{"body": o}]}))
        .collect();
    json!({
        START: {
            "kind": "org.matrix.msc3381.poll.disclosed",
            "max_selections": 1,
            "question": {"org.matrix.msc1767.text": question},
            "answers": unstable,
        },
        "m.poll": {
            "kind": "m.disclosed",
            "max_selections": 1,
            "question": {"m.text": [{"body": question}]},
            "answers": stable,
        },
        "org.matrix.msc1767.text": text,
        "m.text": [{"mimetype": "text/plain", "body": text}],
        "body": text,
    })
}
