//! What the agents did since the last poll: answers to prompts from the
//! chat, and notices while the owner is away.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Cursor;

use indexmap::IndexMap;
use serde_json::json;

use std::time::Duration;

use super::call::Of;
use super::inbound::failure;
use super::own_chats::Why;
use super::route::{By, Call, Facts, Part, Show, route};
use super::{Bot, FOLLOW_UP, Here, PENDING_TTL, POLL_MAX, Post, TURN_POLL, To, due, silent};
use crate::Result;
use crate::herdr::{Agent, Status};
use crate::kind::{Kind, Turn};
use crate::matrix::{Api as _, TYPING_TIMEOUT};
use crate::render::speech;
use crate::state::{After, Chat, InCall, Origin, Pending, Speaking, Unsent};
use crate::voice::Audio;

/// Polls and time a pane is missing before its own chat ends
pub(super) const GONE_POLLS: u32 = 3;
pub(super) const GONE_AFTER: std::time::Duration = std::time::Duration::from_mins(1);
/// How long after an answer to a choice an agent that still waits is taken
/// to wait on that same choice
const ANSWERED: Duration = Duration::from_secs(2);
/// How long after a look at the record of a call turn that ended the bot
/// looks again, to be sure of the end
const SURE_AGAIN: Duration = Duration::from_millis(150);

/// What reached an agent, whose answer the bot waits for, from `origin`.
/// The answer is spoken when `spoken`, and said in the call `call`; it
/// came from the machine when `local`.
#[derive(Default)]
pub(super) struct Expect {
    pub reached: Reached,
    pub origin: Origin,
    pub spoken: bool,
    pub call: InCall,
    pub local: bool,
    /// The turn in the record, and how the owner started it
    pub record: Option<(String, &'static str)>,
    /// What the owner said in the call that the chat did not show
    pub heard: Option<String>,
}

/// What reached an agent.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Reached {
    /// A prompt, whose turn begins after the one under way
    #[default]
    Prompt,
    /// A key or an answer to a choice, or the start of the agent: the turn
    /// under way goes on
    Other,
}

/// What the record of a turn under way said this poll: something new when
/// `fresh`, and `begun` once the turn of the prompt began.
#[derive(Clone, Copy)]
struct Said {
    fresh: bool,
    begun: bool,
}

/// How a poll leaves a turn under way that neither works nor waits on a
/// choice.
#[derive(Debug, PartialEq)]
enum End {
    /// The turn goes on
    Wait,
    /// The turn ends with no post
    Drop,
    /// The turn ends with its last message
    Answer(String),
    /// The turn ends with the screen
    Screen,
    /// The turn ends with "Done.": it worked and said nothing
    Done,
}

/// How a poll leaves the turn `waiting`, which holds the message `held`,
/// when the agent `ended` or not, with `record` read of the turn, or none,
/// `hooked` when the hooks of the agent reported the end of the turn, and
/// `expired` when it waited too long for its answer.
fn verdict(
    waiting: &Pending,
    held: Option<&str>,
    record: Option<Said>,
    ended: bool,
    hooked: bool,
    expired: bool,
) -> End {
    // herdr may tell the end before the last message is written: an end
    // without a new message holds for one more poll. An end before the turn
    // began is of the turn before. The hooks tell the end with the message.
    let sure = hooked || record.is_none_or(|r| r.fresh || (r.begun && waiting.polls >= 2));
    if ended && waiting.progress.said && sure {
        // The last message went to the chat as progress, as a tool call came
        // after it: the turn said no answer after its work
        let shown =
            waiting.progress.hidden.is_none() && !waiting.last.as_deref().is_some_and(silent);
        if held.is_none() && !waiting.local && shown {
            return End::Done;
        }
        let text = held
            .map(str::to_owned)
            .or_else(|| waiting.last.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Done.".into());
        return End::Answer(text);
    }
    // A new agent's turn ends once it is ready; one that never answers must
    // not claim a turn started later at the desk
    if (waiting.origin.started && ended) || expired {
        return End::Drop;
    }
    if !ended {
        return End::Wait;
    }
    // A slash command answers on the screen, not in the record
    let (worked, slash) = (waiting.progress.worked, waiting.origin.slash);
    if (slash && waiting.polls >= 2) || (worked && record.is_none()) {
        End::Screen
    } else if worked && !slash && sure {
        End::Done
    } else {
        End::Wait
    }
}

/// True when the last message of the turn `waiting` is the progress
/// message that the call said.
fn call_said_last(waiting: &Pending) -> bool {
    waiting.progress.said_first.is_some()
        && waiting.progress.said_first
            == waiting.seen.last().map(|id| id.clone().unwrap_or_default())
}

/// What the record keeps as the answer of the turn `waiting` that ended
/// with "Done.": its last message, which went out as progress.
fn done_answer(waiting: &Pending) -> String {
    waiting
        .last
        .clone()
        .filter(|_| waiting.progress.said)
        .unwrap_or_else(|| "Done.".to_owned())
}

/// Where a poll stands: away is on, and it began with this poll.
#[derive(Clone, Copy)]
struct Sweep {
    away: bool,
    began: bool,
}

impl Bot {
    /// What the agents did since the last poll.
    ///
    /// # Errors
    /// When Matrix or herdr fails.
    pub fn poll(&mut self) -> Result<()> {
        self.begin();
        let agents = self.agents()?;
        self.poll_listed(&agents)
    }

    /// Polls herdr while a call says the answer of a turn under way, so
    /// the end of that turn does not wait for the tick; the other turns,
    /// and all else a poll does, wait for it. Steps come `CALL_STEP` apart
    /// at most, and sooner on a wake: the polls come `TURN_POLL` apart at
    /// least. After one that failed, only a tick polls, until its poll
    /// works.
    pub(super) fn poll_call_turn(&mut self) -> Result<()> {
        let now = self.now();
        let panes: Vec<String> = self
            .state
            .pending
            .iter()
            .filter(|(_, w)| w.call != InCall::No)
            .map(|(pane, _)| pane.clone())
            .collect();
        if !self.in_call()
            || panes.is_empty()
            || self.step_polls.failed
            || self.last_poll.is_some_and(|at| !due(now, at, TURN_POLL))
        {
            return Ok(());
        }
        let mut listed = Vec::new();
        if !self.retry("poll", POLL_MAX, |bot| {
            listed = bot.agents_labelled(true)?;
            Ok(())
        }) {
            return Ok(());
        }
        self.last_poll = Some(now);
        self.take_hooks();
        for a in listed.iter().filter(|a| panes.contains(&a.pane_id)) {
            if !self.reply(a, &listed)? {
                continue;
            }
            self.step_polls.ended = true;
            // The tick takes the status of a turn that ended here as seen,
            // not as a stop of a turn outside the bot
            if let Some(statuses) = self.statuses.as_mut() {
                statuses.insert(a.pane_id.clone(), a.status.clone());
            }
        }
        Ok(())
    }

    /// What the agents herdr listed did since the last poll. The main chat
    /// takes the name the attached agent has in this list; the first
    /// poll ends the chats of agents no longer configured. An own chat
    /// without the `cwd` of its agent's settings learns it. The second
    /// poll in a row that herdr lists for starts the agents set to start.
    pub(super) fn poll_listed(&mut self, agents: &[Agent]) -> Result<()> {
        self.good_polls = self.good_polls.saturating_add(1);
        let current: IndexMap<String, Status> = agents
            .iter()
            .map(|a| (a.pane_id.clone(), a.status.clone()))
            .collect();
        let now = self.now();
        if let Some(a) = self
            .state
            .attached
            .as_ref()
            .and_then(|p| agents.iter().find(|a| &a.pane_id == p))
        {
            self.attached_name = Some((a.pane_id.clone(), a.name.clone()));
        }
        self.nick();
        let mut marked = false;
        for a in agents {
            let cwd = self.agent_settings(a).map(|s| s.cwd.clone());
            if let Some(chat) = self.state.own_chats.get_mut(&a.pane_id)
                && chat.agent.is_none()
                && cwd.is_some()
            {
                chat.agent = cwd;
                marked = true;
            }
        }
        if marked {
            self.save()?;
        }
        self.take_hooks();
        self.write_seen(agents);
        self.reopen_lost_votes();
        let Some(statuses) = self.statuses.clone() else {
            self.end_unconfigured_chats()?;
            self.statuses = Some(current);
            return Ok(());
        };
        self.rename_own_chats(agents);
        self.forget_started(agents, now);
        self.post_held_of_gone(agents, now);
        self.clear_gone_statuses(agents, now);
        self.end_old_polls(now);
        self.end_gone_chats(agents, now)?;
        self.open_configured_chats(agents);
        self.watch_starting(agents, now)?;
        if self.good_polls == 2 {
            self.autostart(agents);
        }
        self.let_go(agents, now)?;
        let away = self.away();
        let began = away && !self.was_away;
        self.forget(&current, now)?;
        self.release_notes(agents);
        let mut seen = current.clone();
        for a in agents {
            let pane = &a.pane_id;
            let prev = statuses.get(pane);
            let sweep = Sweep {
                away,
                began: began || self.unswept.remove(pane),
            };
            // One agent's failure leaves the others alone; it is tried again,
            // as is a step that waits for its record
            let stepped = self.step(a, agents, prev, sweep);
            if let Err(err) = &stepped {
                self.log(&format!("error: {pane}: {err}"));
            }
            if !stepped.unwrap_or(false) {
                match prev {
                    Some(prev) => seen.insert(pane.clone(), prev.clone()),
                    None => seen.shift_remove(pane),
                };
                if sweep.began {
                    self.unswept.insert(pane.clone());
                }
            }
        }
        self.statuses = Some(seen);
        self.was_away = away;
        if let Err(err) = self.update_typing(&current) {
            self.log(&format!("error: typing: {err}"));
        }
        Ok(())
    }

    /// What one agent did: its answer to a prompt from the chat, or a
    /// notice while the owner is away. False when the notice waits for a
    /// record not read this time.
    fn step(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        prev: Option<&Status>,
        sweep: Sweep,
    ) -> Result<bool> {
        let Sweep { away, began } = sweep;
        self.call_turn_seen(a);
        let (pane, status) = (&a.pane_id, &a.status);
        let changed = prev != Some(status)
            && status.notifies()
            && (prev == Some(&Status::Working) || *status == Status::Blocked);
        if matches!(status, Status::Working | Status::Blocked) && self.leave_screen(pane) {
            self.save()?;
        }
        if *status != Status::Blocked && !self.on_screen.contains(pane) && self.end_choice(pane) {
            self.save()?;
        }
        // A turn that stopped on a choice answered at the desk goes on there
        if *status != Status::Blocked && !self.state.pending.contains_key(pane) {
            self.choice_turns.remove(pane);
            self.hook_over(pane);
        }
        // An agent that waits when away begins still waits on the owner
        let missed = began && *status == Status::Blocked;
        // A new agent that waits on a choice, such as trusting its folder,
        // is not ready yet
        if self.reply(a, agents)? {
            if *status != Status::Blocked {
                self.starting.shift_remove(pane);
            }
            return Ok(true);
        }
        if matches!(status, Status::Idle | Status::Done)
            && self.starting.shift_remove(pane).is_some()
        {
            self.ready(a, agents)?;
            return Ok(true);
        }
        if away && (changed || missed) {
            return self.report(a, agents);
        }
        if *status == Status::Blocked
            && prev == Some(&Status::Blocked)
            && self.state.asked.contains_key(pane)
            && !self.answered_now(pane)
            // A record not read this time cannot tell what the agent asks
            && let Ok(read) = self.read_turn(a)
        {
            let shown = self.shown(a, &read.unwrap_or_default())?;
            if self.state.asked[pane].shown.as_deref() != Some(shown.as_str()) {
                return self.report(a, agents);
            }
        }
        Ok(true)
    }

    /// True for a moment after the owner's answer to a choice went to the
    /// agent in `pane`: herdr may not have seen the answer yet.
    fn answered_now(&self, pane: &str) -> bool {
        let now = self.now();
        self.answered
            .get(pane)
            .is_some_and(|at| !due(now, *at, ANSWERED))
    }

    /// Forgets the panes the bot started that are missing from the list for
    /// a while, as `end_gone_chats` ends an own chat.
    fn forget_started(&mut self, agents: &[Agent], now: f64) {
        self.started_for.retain(|pane, started| {
            let missing = &mut started.missing;
            if agents.iter().any(|a| &a.pane_id == pane) {
                *missing = None;
                return true;
            }
            let (polls, since) = missing.get_or_insert((0, now));
            *polls += 1;
            *polls < GONE_POLLS || !due(now, *since, GONE_AFTER)
        });
    }

    /// Ends the own chats of agents missing from the list for a while; a
    /// pane is missing for a moment while its agent restarts or herdr
    /// restores its session. The chat of a configured agent stays, and
    /// moves to the one pane the bot started for that agent: herdr takes
    /// the folder of a pane from what its terminal reports, and any agent
    /// can report any folder.
    fn end_gone_chats(&mut self, agents: &[Agent], now: f64) -> Result<()> {
        let here = |p: &str| agents.iter().any(|a| a.pane_id == p);
        let gone: Vec<(String, Option<String>)> = self
            .state
            .own_chats
            .iter()
            .filter(|(p, _)| !here(p))
            .map(|(p, chat)| (p.clone(), chat.agent.clone().filter(|c| self.configured(c))))
            .collect();
        self.missing
            .retain(|p, _| gone.iter().any(|(g, cwd)| g == p && cwd.is_none()));
        let mut ended = Vec::new();
        for (pane, cwd) in gone {
            if let Some(cwd) = cwd {
                let started: Vec<&Agent> = agents
                    .iter()
                    .filter(|a| self.started_in(&a.pane_id, &cwd))
                    .filter(|a| !self.state.own_chats.contains_key(&a.pane_id))
                    .collect();
                if let [a] = started.as_slice() {
                    self.move_chat(&pane, a)?;
                }
                continue;
            }
            let (polls, since) = self.missing.entry(pane.clone()).or_insert((0, now));
            *polls += 1;
            if *polls >= GONE_POLLS && due(now, *since, GONE_AFTER) {
                ended.push(pane);
            }
        }
        for pane in ended {
            self.missing.shift_remove(&pane);
            self.end_chat(&pane, Why::Ended)?;
        }
        Ok(())
    }

    /// Lets go of the attached agent once its pane is missing for a while,
    /// as `end_gone_chats` ends an own chat, and says so.
    fn let_go(&mut self, agents: &[Agent], now: f64) -> Result<()> {
        let Some(pane) =
            self.state.attached.clone().filter(|p| {
                !self.starting.contains_key(p) && !agents.iter().any(|a| &a.pane_id == p)
            })
        else {
            self.attached_missing = None;
            return Ok(());
        };
        let (polls, since) = self.attached_missing.get_or_insert((0, now));
        *polls += 1;
        if *polls < GONE_POLLS || !due(now, *since, GONE_AFTER) {
            return Ok(());
        }
        self.attached_missing = None;
        let name = self
            .attached_name()
            .map_or_else(|| "The attached agent".to_owned(), |n| format!("**{n}**"));
        let mut said = String::new();
        if self.state.pending.contains_key(&pane) {
            let _ = writeln!(said, "{name} ended before it answered.");
        }
        let _ = write!(
            said,
            "{name} ended. Nothing is attached now: !attach another agent, or !new to start one."
        );
        self.log(&format!("{pane} detached: gone"));
        self.state.attached = None;
        self.save()?;
        self.done(&pane)?;
        self.nick();
        self.say(&said, To::default())?;
        Ok(())
    }

    /// Follows the panes `!new` started until they are ready: one that is
    /// gone for a while, after herdr listed it or from the start, stopped;
    /// one that is not ready `FOLLOW_UP` after its start or its last choice
    /// is no longer followed. The message kept for an attached one that
    /// waits on a choice runs out as any other, and the chat says so.
    fn watch_starting(&mut self, agents: &[Agent], now: f64) -> Result<()> {
        let mut stopped = Vec::new();
        let mut waiting = Vec::new();
        self.starting.retain(|pane, s| {
            if let Some(a) = agents.iter().find(|a| &a.pane_id == pane) {
                s.seen = true;
                s.missing = None;
                if a.status == Status::Blocked {
                    s.at = now;
                    waiting.push(a.clone());
                    return true;
                }
                return !due(now, s.at, FOLLOW_UP);
            }
            let gone = if s.seen {
                let (polls, since) = s.missing.get_or_insert((0, now));
                *polls += 1;
                *polls >= GONE_POLLS && due(now, *since, GONE_AFTER)
            } else {
                due(now, s.at, GONE_AFTER)
            };
            if gone {
                stopped.push((pane.clone(), s.folder.clone()));
            }
            !gone
        });
        for a in waiting {
            if self.state.attached.as_deref() == Some(a.pane_id.as_str())
                && self
                    .kept
                    .as_ref()
                    .is_some_and(|k| due(now, k.at, FOLLOW_UP))
            {
                self.kept = None;
                let said = format!(
                    "**{}** still waits on a choice; your message was not sent.",
                    a.name
                );
                self.say(&said, To::default())?;
            }
        }
        for (pane, folder) in stopped {
            self.log(&format!("{pane} stopped while it started"));
            if self.state.attached.as_deref() == Some(pane.as_str()) {
                self.state.attached = None;
                self.save()?;
                self.nick();
            }
            self.done(&pane)?;
            self.say(
                &format!(
                    "**{folder}** stopped while it started. Run its command in a pane to see why."
                ),
                To::default(),
            )?;
        }
        Ok(())
    }

    /// An agent `!new` started is ready, and the message that waits for it
    /// goes to it. Said quietly when such a message goes: its answer will
    /// notify.
    fn ready(&mut self, a: &Agent, agents: &[Agent]) -> Result<()> {
        let attached = self.state.attached.as_deref() == Some(a.pane_id.as_str());
        let now = self.now();
        let kept = attached
            && self
                .kept
                .as_ref()
                .is_some_and(|kept| !due(now, kept.at, FOLLOW_UP));
        let to = To::default();
        let said = format!("**{}** is ready.", a.name);
        self.say(&said, if kept { to.quiet() } else { to })?;
        if attached {
            self.send_kept(a, agents)?;
        }
        Ok(())
    }

    /// Ends the own chats of configured agents whose settings are gone.
    fn end_unconfigured_chats(&mut self) -> Result<()> {
        let ended: Vec<String> = self
            .state
            .own_chats
            .iter()
            .filter(|(_, chat)| chat.agent.as_ref().is_some_and(|c| !self.configured(c)))
            .map(|(p, _)| p.clone())
            .collect();
        for pane in ended {
            self.end_chat(&pane, Why::Unconfigured)?;
        }
        Ok(())
    }

    /// The chat a working agent's turn came from shows it typing; the
    /// notice is sent again once half its time is out.
    fn update_typing(&mut self, current: &IndexMap<String, Status>) -> Result<()> {
        let busy: BTreeSet<Option<String>> = self
            .state
            .pending
            .iter()
            .filter(|(pane, waiting)| {
                current.get(*pane) == Some(&Status::Working) && !waiting.local
            })
            .map(|(pane, waiting)| waiting.origin.own.then(|| pane.clone()))
            .collect();
        let now = self.now();
        let keys: BTreeSet<Option<String>> = self.typing.keys().cloned().collect();
        for key in busy.union(&keys) {
            let on = busy.contains(key);
            let chat = key.as_ref().and_then(|k| self.state.own_chats.get(k));
            if key.is_some() && chat.is_none() {
                self.typing.remove(key);
                continue;
            }
            if on
                && self
                    .typing
                    .get(key)
                    .is_some_and(|at| !due(now, *at, TYPING_TIMEOUT / 2))
            {
                continue;
            }
            let chat = chat.cloned();
            let user = match &chat {
                Some(chat) => chat.user.clone(),
                None => self.me()?,
            };
            let (room, by) = self.room(chat.as_ref())?;
            self.matrix.typing(&room, by, &user, on)?;
            if on {
                self.typing.insert(key.clone(), now);
            } else {
                self.typing.remove(key);
            }
        }
        Ok(())
    }

    /// Drops what the bot keeps for panes that are gone; a prompt's turn
    /// waits a while for its agent to appear.
    fn forget(&mut self, current: &IndexMap<String, Status>, now: f64) -> Result<()> {
        let mut gone: Vec<String> = self
            .state
            .asked
            .keys()
            .filter(|p| !current.contains_key(*p))
            .cloned()
            .collect();
        gone.extend(
            self.state
                .pending
                .iter()
                .filter(|(p, w)| {
                    !current.contains_key(*p) && now - w.at >= PENDING_TTL.as_secs_f64()
                })
                .map(|(p, _)| p.clone()),
        );
        for pane in &gone {
            self.end_choice(pane);
            self.state.pending.shift_remove(pane);
            self.hook_over(pane);
            self.window_turn_over(pane);
        }
        self.reported.retain(|p, _| current.contains_key(p));
        self.hook_said.retain(|p, _| current.contains_key(p));
        self.last_read.retain(|p, _| current.contains_key(p));
        self.on_screen.retain(|p| current.contains_key(p));
        if gone.is_empty() { Ok(()) } else { self.save() }
    }

    /// Posts the message held back of each agent missing from the list for
    /// a while, as `end_gone_chats` ends an own chat: no later message or end
    /// comes for it. A failed post is tried again at the next poll.
    fn post_held_of_gone(&mut self, agents: &[Agent], now: f64) {
        let here = |p: &str| agents.iter().any(|a| a.pane_id == p);
        let pending = &self.state.pending;
        self.polled.retain(|p, _| pending.contains_key(p));
        for a in agents.iter().filter(|a| pending.contains_key(&a.pane_id)) {
            self.polled.insert(a.pane_id.clone(), a.clone());
        }
        let held: Vec<String> = pending
            .iter()
            .filter(|(p, w)| w.held.is_some() && !here(p))
            .map(|(p, _)| p.clone())
            .collect();
        self.held_missing.retain(|p, _| held.contains(p));
        for pane in held {
            let (polls, since) = self.held_missing.entry(pane.clone()).or_insert((0, now));
            *polls += 1;
            if *polls < GONE_POLLS || !due(now, *since, GONE_AFTER) {
                continue;
            }
            // A pane that went while the bot was down goes by its id
            let a = self.polled.get(&pane).cloned().unwrap_or_else(|| Agent {
                pane_id: pane.clone(),
                status: Status::Done,
                name: pane.clone(),
                kind: Kind::parse(""),
                cwd: None,
                session: None,
            });
            let own = self.state.pending[&pane].origin.own;
            let chat = self.state.own_chats.get(&pane).filter(|_| own).cloned();
            if let Err(err) = self.flush(&a, agents, chat.as_ref()) {
                self.log(&format!("error: {pane}: {err}"));
            }
        }
    }

    pub(super) fn waiting(&mut self, pane: &str) -> &mut Pending {
        self.state.pending.get_mut(pane).expect("a turn under way")
    }

    /// Posts what an agent says to a prompt from the chat until it stops.
    /// Progress goes out quietly; the newest message is held back a moment
    /// so that the last one of a turn can notify. A turn from an agent's own
    /// chat goes there. True when the turn is over.
    fn reply(&mut self, a: &Agent, agents: &[Agent]) -> Result<bool> {
        self.reply_look(a, agents, true)
    }

    /// `reply`. A call turn that the agent ended without a new message is
    /// sure of its end only at the second look at its record: with
    /// `again`, that look comes `SURE_AGAIN` later in the same poll.
    fn reply_look(&mut self, a: &Agent, agents: &[Agent], again: bool) -> Result<bool> {
        let pane = a.pane_id.as_str();
        let Some(own) = self.state.pending.get(pane).map(|w| w.origin.own) else {
            return Ok(false);
        };
        let chat = self.state.own_chats.get(pane).filter(|_| own).cloned();
        if own && chat.is_none() {
            self.done(pane)?;
            return Ok(false);
        }
        let chat = chat.as_ref();
        let now = self.now();
        let read = self.read_turn(a);
        let unread = read.is_err();
        let read = read.unwrap_or_default();
        let reader = read.is_some();
        let turn = read.unwrap_or_default();
        let hooked = self.hook_end(pane)?;
        let begun = self.begun(pane, &turn)?;
        let fresh = self.take_new(a, agents, chat, &turn, begun)?;
        let call = self.waiting(pane).call == InCall::Heard;
        // herdr may show the agent idle for a moment after the prompt: a stop
        // counts once the record shows that the agent took the prompt, or
        // the hooks report the end of its turn. A record not read this time
        // cannot tell.
        let ended = a.status.notifies() && (hooked.is_some() || (!unread && (begun || !reader)));
        if call {
            self.time_call_turn(chat, fresh, &a.status, ended);
        }
        match a.status {
            Status::Working => {
                let waiting = self.waiting(pane);
                waiting.progress.worked = true;
                waiting.polls = 0;
                waiting.at = now;
                // A message with a tool call after it is not the answer
                let first = waiting.progress.said && waiting.progress.said_first.is_none();
                let waiting = waiting.clone();
                let said_now = turn.tool_waits
                    && first
                    && route(self.facts(Part::Progress { first }, &waiting, chat)).call
                        == Call::Now;
                if turn.tool_waits {
                    self.flush(a, agents, chat)?;
                }
                if said_now && self.waiting(pane).progress.said_first.is_some() {
                    self.waiting(pane).progress.announced = true;
                }
                return Ok(false);
            }
            // A record not read this time cannot tell what the agent asks
            Status::Blocked if unread => return Ok(false),
            Status::Blocked => return self.blocked(a, agents, chat, &turn),
            _ => {}
        }
        if hooked.is_some() {
            self.log(&format!("{pane} hook end"));
            let ours = if begun { turn.messages.as_slice() } else { &[] };
            self.hook_answer(a, agents, chat, ours)?;
        }
        if ended {
            self.waiting(pane).polls += 1;
        }
        let waiting = self.waiting(pane).clone();
        let record = reader.then_some(Said { fresh, begun });
        let expired = now - waiting.at >= PENDING_TTL.as_secs_f64();
        let held = waiting.held.clone().map(|(text, _)| text);
        let sure = hooked.is_some();
        let end = verdict(&waiting, held.as_deref(), record, ended, sure, expired);
        let answered = matches!(end, End::Answer(_));
        match end {
            End::Wait if again && ended && waiting.polls == 1 && waiting.call != InCall::No => {
                (self.deps.sleep)(SURE_AGAIN);
                self.turns.read.remove(pane);
                return self.reply_look(a, agents, false);
            }
            End::Wait => return Ok(false),
            End::Drop => {
                self.flush(a, agents, chat)?;
                self.done(pane)?;
                return Ok(false);
            }
            _ => {}
        }
        if call {
            self.call_turn(chat, |times, now| times.ended = Some(now));
        }
        let answer = match &end {
            End::Answer(text) if !silent(text) => Some(text.clone()),
            End::Done => Some(done_answer(&waiting)),
            _ => None,
        };
        self.post_end(a, agents, chat, &waiting, end)?;
        if call {
            self.call_turn_over(chat);
        }
        if let Some((turn, text)) = waiting.record.as_deref().zip(answer) {
            let medium = waiting.medium.as_deref().unwrap_or("text");
            self.record_answer(turn, medium, pane, &text, chat);
        }
        if answered && let Some((uuid, _)) = turn.messages.last() {
            self.reported.insert(pane.to_owned(), uuid.clone());
        }
        Ok(true)
    }

    /// Ends the turn `waiting` of `a`, from `chat`, as `end` says.
    fn post_end(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        chat: Option<&Chat>,
        waiting: &Pending,
        end: End,
    ) -> Result<()> {
        let pane = a.pane_id.as_str();
        let (text, part) = match end {
            End::Wait | End::Drop => return Ok(()),
            End::Screen if waiting.origin.slash => {
                return self.end(pane, waiting, |bot| bot.show_screen(a, agents, chat));
            }
            End::Screen => {
                return self.end(pane, waiting, |bot| {
                    bot.post(a, "", Post::new(agents, chat).no_hint().hold())?;
                    Ok(())
                });
            }
            End::Answer(text) if silent(&text) => return self.end(pane, waiting, |_| Ok(())),
            End::Answer(text) => (text, Part::Answer { whole: true }),
            End::Done => ("Done.".to_owned(), Part::Done),
        };
        let part = match part {
            Part::Answer { .. } => Part::Answer {
                whole: !speech(&text).left_out,
            },
            part => part,
        };
        // An end on the progress message that the call said: the call says
        // nothing more
        let said = matches!(part, Part::Answer { .. } | Part::Done)
            && waiting.held.is_none()
            && call_said_last(waiting);
        let route = route(self.facts(part, waiting, chat));
        let call = if said { Call::Never } else { route.call };
        let again = Pending {
            called: true,
            ..waiting.clone()
        };
        self.end(pane, &again, |bot| {
            let post = Post::new(agents, chat).text(Some(&text)).no_hint().hold();
            if matches!(route.chat, Show::Quiet | Show::Shown)
                && let Some(heard) = &waiting.heard
            {
                bot.echo(heard, None, chat, true)?;
            }
            match call {
                _ if waiting.called => {}
                Call::Now if route.chat != Show::Unsaid => {
                    bot.call_say(chat, &text, &Of::Answer(pane.to_owned()));
                }
                Call::Later => {
                    let of = if chat.is_none() {
                        format!(" of {}", a.name)
                    } else {
                        String::new()
                    };
                    bot.call_later(chat, &format!("From a timer{of}: {text}"));
                }
                Call::Now | Call::Never => {}
            }
            if said && !waiting.called {
                let window = bot.window_follows(pane);
                bot.answer_heard(pane);
                if waiting.progress.announced && !window {
                    bot.call_done(chat);
                }
            }
            match route.chat {
                Show::Hidden => {}
                Show::Unsaid if said => {}
                Show::Unsaid => {
                    bot.call_answer(chat, pane, &text, true, &Of::Answer(pane.to_owned()));
                }
                Show::Quiet => {
                    bot.post(a, "", post.quiet())?;
                }
                Show::Shown => {
                    bot.post(a, "", post)?;
                }
            }
            if route.voice {
                bot.voice_message(&text, chat, pane);
            }
            Ok(())
        })
    }

    /// What decides where `part` of the turn `waiting`, from `chat`, goes.
    fn facts(&self, part: Part, waiting: &Pending, chat: Option<&Chat>) -> Facts {
        Facts {
            part,
            call: waiting.call,
            by: if waiting.local {
                By::Machine
            } else {
                By::Owner
            },
            up: self.call_room(chat).is_some(),
            transcript: self.state.transcript,
            spoken: waiting.spoken && self.state.speaking != Speaking::Off,
        }
    }

    /// Marks the times of the call turn in the room of `chat` as a poll saw
    /// it: the first message of the turn when `fresh`, and when the agent
    /// in `status` `ended` its turn.
    fn time_call_turn(&mut self, chat: Option<&Chat>, fresh: bool, status: &Status, ended: bool) {
        self.call_turn(chat, |times, now| {
            if fresh {
                times.first.get_or_insert(now);
            }
            match status {
                Status::Working => times.stopped = None,
                Status::Blocked => {}
                _ if ended => {
                    times.stopped.get_or_insert(now);
                }
                _ => {}
            }
        });
    }

    /// Ends the turn `waiting` in `pane`, then posts its end with `post`, in
    /// the thread of the turn: a stop in between does not post it again. A
    /// post that fails keeps the turn, for the next poll.
    fn end(
        &mut self,
        pane: &str,
        waiting: &Pending,
        post: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        self.drop_turn(pane)?;
        let here = std::mem::replace(&mut self.here, Here::of(waiting.thread.clone()));
        let posted = post(self);
        self.here = here;
        if posted.is_err() {
            self.state.pending.insert(pane.to_owned(), waiting.clone());
            self.save()?;
        }
        self.window_turn_over(pane);
        posted
    }

    /// A turn under way that waits on a choice, as `turn` shows it: the
    /// chat asks the owner. True when the turn is over.
    fn blocked(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        chat: Option<&Chat>,
        turn: &Turn,
    ) -> Result<bool> {
        let pane = a.pane_id.as_str();
        // Right after an answer, herdr may not have seen it yet
        if self.answered_now(pane) {
            return Ok(false);
        }
        // A prompt that waits for its turn outlives a choice of the turn
        // before
        let waits = self.waiting(pane).before.is_some();
        if waits && self.state.asked.contains_key(pane) {
            return Ok(false);
        }
        self.flush(a, agents, chat)?;
        let read_out = self.ask(a, turn, Post::new(agents, chat).no_hint())?;
        if !waits {
            let waiting = self.waiting(pane).clone();
            let record = waiting.record.zip(waiting.medium);
            if let Some((turn, medium)) = &record
                && waiting.call != InCall::No
            {
                self.record_answer(turn, medium, pane, &read_out, chat);
            }
            self.choice_turns
                .insert(pane.to_owned(), (waiting.call, record));
            self.hook_kept(pane, |bot| bot.done(pane))?;
        }
        Ok(true)
    }

    /// `text` as a voice message in the chat of the turn of the agent in
    /// `pane`. A failure is logged. Nothing when the bot has no voice, or
    /// the text has nothing to say.
    fn voice_message(&mut self, text: &str, chat: Option<&Chat>, pane: &str) {
        let said = speech(text).said;
        let Some(speak) = self.deps.speak.as_ref().filter(|_| !said.is_empty()) else {
            return;
        };
        let spoken = speak(&said, Audio::Ogg).and_then(|(ogg, ms)| {
            let len = ogg.len() as u64;
            let url = self
                .matrix
                .upload(&mut Cursor::new(ogg), len, "audio/ogg")?;
            let content = json!({"msgtype": "m.audio", "body": "Voice message", "url": url,
                "info": {"mimetype": "audio/ogg", "size": len, "duration": ms},
                "org.matrix.msc1767.audio": {"duration": ms}, "org.matrix.msc3245.voice": {}});
            let unsent = Unsent::Voice;
            let to = To::chat(chat).pane(pane).hold(&unsent);
            self.send_once(&url, |bot, txn| bot.send(&content, to, txn))
        });
        if let Err(err) = spoken {
            self.log(&format!("error: {pane} voice reply: {err}"));
            let unsent = Unsent::Notice;
            self.speak_failed(&err, To::chat(chat).pane(pane).hold(&unsent));
        }
    }

    /// Says quietly in the chat of `to` that the voice failed, the first
    /// time in a run.
    pub(super) fn speak_failed(&mut self, err: &crate::Error, to: To) {
        if self.told.insert("speak") {
            self.notice(&failure("speak the answer", err), to.quiet());
        }
    }

    /// Takes what `turn` says that the bot has not seen: a message of the
    /// turn of the prompt is held, one of the turn before is progress.
    /// `begun` when the turn of the prompt began. True when that turn said
    /// something new.
    fn take_new(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        chat: Option<&Chat>,
        turn: &Turn,
        begun: bool,
    ) -> Result<bool> {
        let pane = a.pane_id.as_str();
        let now = self.now();
        // Until the turn says something, what is held is of the turn before
        if !self.waiting(pane).progress.said {
            self.flush(a, agents, chat)?;
        }
        let mut fresh = false;
        let earlier = turn.earlier.iter().map(|m| (m, false));
        for ((uuid, text), ours) in earlier.chain(turn.messages.iter().map(|m| (m, begun))) {
            if self.waiting(pane).seen.contains(uuid) {
                continue;
            }
            if self.hook_said(pane, text) {
                self.waiting(pane).seen.push(uuid.clone());
                self.save()?;
                continue;
            }
            self.flush(a, agents, chat)?;
            // A message of the turn before is progress, never the answer
            if !ours {
                self.progress(a, agents, chat, text, false)?;
            }
            let waiting = self.waiting(pane);
            if ours {
                fresh = true;
                waiting.held = Some((text.clone(), now));
                waiting.progress.said = true;
            }
            waiting.at = now;
            waiting.seen.push(uuid.clone());
            self.save()?;
        }
        Ok(fresh)
    }

    /// True when the turn of the prompt that `pane` waits on began in
    /// `turn`: the agent read a prompt after the one it read before. Once
    /// true, it stays so.
    fn begun(&mut self, pane: &str, turn: &Turn) -> Result<bool> {
        let Some(before) = &self.waiting(pane).before else {
            return Ok(true);
        };
        if turn.prompt.as_ref().is_none_or(|p| p == before) {
            return Ok(false);
        }
        self.waiting(pane).before = None;
        self.save()?;
        Ok(true)
    }

    /// Posts the held message as progress.
    pub(super) fn flush(&mut self, a: &Agent, agents: &[Agent], chat: Option<&Chat>) -> Result<()> {
        if let Some((text, _)) = self.waiting(&a.pane_id).held.clone() {
            let ours = self.waiting(&a.pane_id).progress.said;
            self.progress(a, agents, chat, &text, ours)?;
            let waiting = self.waiting(&a.pane_id);
            waiting.last = Some(text);
            waiting.held = None;
            self.save()?;
        }
        Ok(())
    }

    /// Posts `text` quietly, unless `route` hides it; what the owner said
    /// in a call that the chat did not show goes first. The call says the
    /// first progress message of a turn the owner started in it, when
    /// `ours`: of the turn of the prompt.
    fn progress(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        chat: Option<&Chat>,
        text: &str,
        ours: bool,
    ) -> Result<()> {
        let pane = a.pane_id.as_str();
        let waiting = self.waiting(pane).clone();
        let first = ours && waiting.progress.said_first.is_none();
        let route = route(self.facts(Part::Progress { first }, &waiting, chat));
        if ours {
            self.waiting(pane).progress.hidden =
                matches!(route.chat, Show::Hidden | Show::Unsaid).then(|| text.to_owned());
        }
        if silent(text) {
            return Ok(());
        }
        if route.call == Call::Now {
            if route.chat == Show::Unsaid {
                self.call_answer(chat, pane, text, false, &Of::Answer(pane.to_owned()));
            } else {
                self.call_speak(chat, text, false, &Of::Answer(pane.to_owned()));
            }
            let id = waiting.seen.last().cloned().flatten().unwrap_or_default();
            self.waiting(pane).progress.said_first = Some(id);
            self.save()?;
        }
        if matches!(route.chat, Show::Hidden | Show::Unsaid) {
            return Ok(());
        }
        if let Some(heard) = &waiting.heard {
            self.echo(heard, None, chat, true)?;
            self.waiting(pane).heard = None;
            self.save()?;
        }
        self.post(
            a,
            "",
            Post::new(agents, chat)
                .text(Some(text))
                .quiet()
                .no_hint()
                .hold(),
        )?;
        Ok(())
    }

    /// An agent that stopped or waits while the owner is away, once for
    /// each thing it said. False when its record was not read this time.
    fn report(&mut self, a: &Agent, agents: &[Agent]) -> Result<bool> {
        let Ok(turn) = self.read_turn(a) else {
            return Ok(false);
        };
        let turn = turn.unwrap_or_default();
        let chat = self.state.own_chats.get(&a.pane_id).cloned();
        if a.status == Status::Blocked {
            self.ask(a, &turn, Post::new(agents, chat.as_ref()))?;
            return Ok(true);
        }
        let (uuid, said) = turn
            .messages
            .last()
            .cloned()
            .map_or((None, None), |(u, t)| (u, Some(t)));
        if uuid.is_some() && self.reported.get(&a.pane_id) == Some(&uuid) {
            return Ok(true);
        }
        let note = if self.speaks_unnamed(a, agents, chat.as_ref()) {
            ""
        } else {
            "finished:"
        };
        if !said.as_deref().is_some_and(silent) {
            self.post(
                a,
                note,
                Post::new(agents, chat.as_ref())
                    .text(said.as_deref())
                    .hold(),
            )?;
        }
        self.reported.insert(a.pane_id.clone(), uuid);
        Ok(true)
    }

    /// Waits for the answer to `what` reached the agent in `pane` while it
    /// was at `turn`, in the thread of the event of the owner the bot
    /// handles. The prompt reached its agent: a failed save is logged, not a
    /// failed delivery. What a turn under way said that the bot did not post
    /// or hold yet, and what it holds, is posted as the progress of this
    /// one. A key or an answer to a choice goes on with the call and the
    /// record turn of the turn that the choice stopped.
    pub(super) fn expect(&mut self, pane: &str, turn: &Turn, what: Expect) {
        self.call_unmute(pane);
        let Expect {
            reached,
            origin,
            spoken,
            call,
            local,
            record,
            heard,
        } = what;
        if reached == Reached::Prompt {
            self.hook_over(pane);
        }
        // A new turn takes what the record holds as seen, also the last
        // message that the hooks gave
        if !self.state.pending.contains_key(pane) {
            for (_, text) in turn.earlier.iter().chain(&turn.messages) {
                self.hook_said(pane, text);
            }
        }
        let under_way = self.state.pending.get(pane);
        let held = under_way.and_then(|w| w.held.clone());
        let seen = under_way.map_or_else(
            || {
                let said = turn.earlier.iter().chain(&turn.messages);
                said.map(|(u, _)| u.clone()).collect()
            },
            |w| w.seen.clone(),
        );
        // A slash command may not start a turn of the transcript; a key goes
        // to the turn under way, before a prompt that waits for its own
        let before = if reached == Reached::Other {
            under_way.and_then(|w| w.before.clone())
        } else if origin.slash {
            None
        } else {
            Some(turn.prompt.clone().unwrap_or_default())
        };
        let after = if before.is_some() && under_way.is_some_and(Pending::bot_turn) {
            After::Own
        } else {
            After::Other
        };
        let stopped = self.choice_turns.remove(pane).unwrap_or_default();
        let record = record.map(|(turn, medium)| (turn, medium.to_owned()));
        let (call, record) = match reached {
            Reached::Other => (
                [call, under_way.map_or(InCall::No, |w| w.call), stopped.0]
                    .into_iter()
                    .find(|c| *c != InCall::No)
                    .unwrap_or_default(),
                record
                    .or_else(|| under_way.and_then(|w| w.record.clone().zip(w.medium.clone())))
                    .or(stopped.1),
            ),
            Reached::Prompt => (call, record),
        };
        let (record, medium) = record.unzip();
        let progress = under_way
            .filter(|_| reached == Reached::Other)
            .map(|w| w.progress.clone())
            .unwrap_or_default();
        let pending = Pending {
            seen,
            progress,
            before,
            after,
            held,
            origin,
            at: self.now(),
            thread: self.here.thread(),
            spoken,
            call,
            local,
            record,
            medium,
            heard,
            ..Pending::default()
        };
        self.state.pending.insert(pane.to_owned(), pending);
        if let Err(err) = self.save() {
            self.log(&format!("error: {err}"));
        }
    }

    /// Ends the turn under way in `pane`.
    pub(super) fn done(&mut self, pane: &str) -> Result<()> {
        self.drop_turn(pane)?;
        self.window_turn_over(pane);
        Ok(())
    }

    /// Forgets the turn under way in `pane`.
    fn drop_turn(&mut self, pane: &str) -> Result<()> {
        self.hook_over(pane);
        if self.state.pending.shift_remove(pane).is_some() {
            self.save()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Progress;

    /// A record that said something new in the turn of the prompt
    const NEW: Option<Said> = Some(Said {
        fresh: true,
        begun: true,
    });
    /// A record with nothing new in the turn of the prompt
    const OLD: Option<Said> = Some(Said {
        fresh: false,
        begun: true,
    });
    /// A record of the turn before the prompt
    const BEFORE: Option<Said> = Some(Said {
        fresh: false,
        begun: false,
    });

    /// A turn that `said` something and `worked`, at its `polls`th poll
    /// after the end.
    fn turn(said: bool, worked: bool, polls: u64) -> Pending {
        Pending {
            progress: Progress {
                worked,
                said,
                ..Progress::default()
            },
            polls,
            last: Some("Answer.".into()),
            ..Pending::default()
        }
    }

    /// The verdict on `waiting` when the agent ended.
    fn at_end(waiting: &Pending, held: Option<&str>, record: Option<Said>) -> End {
        verdict(waiting, held, record, true, false, false)
    }

    #[test]
    fn verdict_at_an_end_the_hooks_reported_is_sure() {
        let hooked =
            |waiting: &Pending, held, record| verdict(waiting, held, record, true, true, false);
        let said = turn(true, true, 1);
        assert_eq!(hooked(&said, None, OLD), End::Done);
        assert_eq!(
            hooked(&said, Some("Held."), BEFORE),
            End::Answer("Held.".into())
        );
        assert_eq!(hooked(&turn(false, true, 1), None, OLD), End::Done);
        assert_eq!(verdict(&said, None, OLD, false, true, false), End::Wait);
    }

    #[test]
    fn verdict_at_an_end_with_a_text() {
        let answer = |text: &str| End::Answer(text.into());
        let said = turn(true, true, 1);
        assert_eq!(at_end(&said, Some("Held."), NEW), answer("Held."));
        assert_eq!(at_end(&said, None, NEW), End::Done);
        assert_eq!(at_end(&said, None, OLD), End::Wait);
        assert_eq!(
            at_end(&turn(true, true, 2), Some("Held."), OLD),
            answer("Held.")
        );
        assert_eq!(at_end(&turn(true, true, 2), None, BEFORE), End::Wait);
        let local = Pending {
            local: true,
            ..said
        };
        assert_eq!(at_end(&local, None, NEW), answer("Answer."));
    }

    #[test]
    fn verdict_at_an_end_without_a_text() {
        assert_eq!(at_end(&turn(false, true, 1), None, None), End::Screen);
        assert_eq!(at_end(&turn(false, true, 1), None, NEW), End::Done);
        assert_eq!(at_end(&turn(false, false, 1), None, NEW), End::Wait);
        let from = |origin, polls| Pending {
            origin,
            ..turn(false, true, polls)
        };
        let slash = || Origin {
            slash: true,
            ..Origin::default()
        };
        assert_eq!(at_end(&from(slash(), 1), None, BEFORE), End::Wait);
        assert_eq!(at_end(&from(slash(), 2), None, BEFORE), End::Screen);
        let started = Origin {
            started: true,
            ..Origin::default()
        };
        assert_eq!(at_end(&from(started, 1), None, BEFORE), End::Drop);
    }

    #[test]
    fn verdict_before_an_end() {
        let working = turn(true, true, 0);
        assert_eq!(verdict(&working, None, NEW, false, false, false), End::Wait);
        assert_eq!(verdict(&working, None, None, false, false, true), End::Drop);
    }
}
