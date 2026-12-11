//! The wakes the agents set: taken from their queues, kept in the state,
//! and queued as prompts from the machine when they come.

use std::path::PathBuf;
use std::time::Duration;

use super::{Bot, same_dir};
use crate::Result;
use crate::herdr::Agent;
use crate::inbox::{self, Prompt, WakeAsk, WakeEntry};
use crate::wake::{self, LIST, List, REPEAT_MIN, Refused, Schedule, WAKES_MAX, Wake};

/// How long after its time a wake that comes is late
const LATE: Duration = Duration::from_mins(1);
/// How long a wake waits for the one agent of its folder at most
const WAIT_MAX: Duration = Duration::from_hours(24);
/// The wait of a wake whose next time could not be read, after its first
/// failure, and at most
const WAKE_RETRY: Duration = Duration::from_mins(1);
const WAKE_RETRY_MAX: Duration = Duration::from_hours(1);
/// Refused entries a list keeps
const REFUSED_KEPT: usize = 10;
/// Characters of the id of a refused entry that a list and the journal
/// show at most
const REFUSED_ID_MAX: usize = 64;
/// Characters of why an entry is refused that a list and the journal show
/// at most
const REFUSED_WHY_MAX: usize = 300;

impl Bot {
    /// Queues the prompt of each wake whose time came, as
    /// `herdr-matrix prompt --cwd` does, marked late when it comes later
    /// than `LATE`. A wake waits while not one of `agents` works in its
    /// folder, `WAIT_MAX` at most. A wake at a time then goes; a repeating
    /// one comes next at its first time after now, and `REPEAT_MIN` after
    /// this time at the soonest. A repeating wake whose next time cannot
    /// be read waits alone, as `wake_waits` says. A wake of an agent that
    /// may set none goes.
    pub(super) fn fire_wakes(&mut self, agents: &[Agent]) {
        if !self.wakes_due() {
            return;
        }
        let now = self.now();
        let mut kept = Vec::new();
        for wake in std::mem::take(&mut self.state.wakes) {
            let here = agents
                .iter()
                .filter(|a| a.cwd.as_deref().is_some_and(|cwd| same_dir(cwd, &wake.cwd)))
                .count();
            let waits = here != 1 && now - wake.next <= WAIT_MAX.as_secs_f64();
            if wake.next > now || waits || self.wake_waits(&wake.id, now) {
                kept.push(wake);
                continue;
            }
            let of = format!("wake {} of \"{}\"", wake.id, wake.cwd);
            if self.wake_queue(&wake.cwd).is_none() {
                self.log(&format!("{of} dropped: wakes are off for its agent"));
                continue;
            }
            let next = match self.next_wake(&wake, now) {
                Ok(next) => next,
                Err(err) => {
                    self.log(&format!("error: wake {}: {err}", wake.id));
                    let failed = self.wakes_failed.entry(wake.id.clone()).or_default();
                    *failed = (failed.0.saturating_add(1), now);
                    kept.push(wake);
                    continue;
                }
            };
            self.wakes_failed.remove(&wake.id);
            let late = now - wake.next > LATE.as_secs_f64();
            self.queue_wake_prompt(&wake, now, late);
            if here == 1 {
                self.log(&format!("{of} came{}", if late { " late" } else { "" }));
            } else {
                self.log(&format!("{of} came late: {here} agents work in its folder"));
            }
            if let Some(next) = next {
                kept.push(Wake { next, ..wake });
            }
        }
        self.state.wakes = kept;
        if let Err(err) = self.save() {
            self.log(&format!("error: {err}"));
        }
        self.write_wake_lists();
    }

    /// The next time of `wake` after it came at `now`; none for a wake at
    /// a time.
    ///
    /// # Errors
    /// When the next time of a repeating wake cannot be read.
    fn next_wake(&self, wake: &Wake, now: f64) -> Result<Option<f64>> {
        match wake.schedule {
            Schedule::At => Ok(None),
            Schedule::Every => {
                let base = now.max(wake.next + REPEAT_MIN.as_secs_f64() - 1.0);
                Ok((self.deps.calendar)(&wake.calendar, base)?.first().copied())
            }
        }
    }

    /// True while the wake `id`, whose next time could not be read, waits
    /// at `now`: `WAKE_RETRY` after a failure, twice as long after each
    /// next one, `WAKE_RETRY_MAX` at most.
    fn wake_waits(&self, id: &str, now: f64) -> bool {
        self.wakes_failed.get(id).is_some_and(|(failures, at)| {
            let wait = WAKE_RETRY
                .saturating_mul(1 << failures.saturating_sub(1).min(20))
                .min(WAKE_RETRY_MAX);
            !super::due(now, *at, wait)
        })
    }

    /// Queues the prompt of `wake`, due at its `next`, for its agent; one
    /// that cannot go to the queue waits in memory for the next take.
    fn queue_wake_prompt(&mut self, wake: &Wake, now: f64, late: bool) {
        let prompt = Prompt {
            agent: String::new(),
            text: wake::prompt(wake, wake.next, late, &*self.deps.local_times),
            at: now,
            cwd: Some(wake.cwd.clone()),
        };
        let Some(dir) = &self.deps.inbox else {
            self.unqueued.push(prompt);
            return;
        };
        if let Err(err) = inbox::queue(dir, &prompt) {
            self.log(&format!("error: wake {}: {err}", wake.id));
            self.unqueued.push(prompt);
        }
    }

    /// The queue of wakes of the agent working in `cwd`: its own for a
    /// confined agent, else the shared one; none when it may set no
    /// wakes.
    fn wake_queue(&self, cwd: &str) -> Option<&PathBuf> {
        match self.deps.agents.iter().find(|s| same_dir(&s.cwd, cwd)) {
            Some(s) => match &s.sandbox {
                Some(sandbox) => sandbox.wakes.as_ref(),
                None if s.wakes == Some(false) => None,
                None => self.deps.wakes.as_ref(),
            },
            None => self.deps.wakes.as_ref(),
        }
    }

    /// The queues of wakes: the shared one, and those of the confined
    /// agents, each with the folder of its agent.
    fn wake_queues(&self) -> Vec<(PathBuf, Option<String>)> {
        let confined = self.deps.agents.iter().filter_map(|s| {
            let dir = s.sandbox.as_ref()?.wakes.clone()?;
            Some((dir, Some(s.cwd.clone())))
        });
        self.deps
            .wakes
            .clone()
            .map(|dir| (dir, None))
            .into_iter()
            .chain(confined)
            .collect()
    }

    /// True when the time of a wake came.
    pub(super) fn wakes_due(&self) -> bool {
        let now = self.now();
        self.state.wakes.iter().any(|w| w.next <= now)
    }

    /// True when a queue of wakes holds an entry.
    pub(super) fn wakes_queued(&self) -> bool {
        self.wake_queues().iter().any(|(dir, _)| inbox::queued(dir))
    }

    /// Sets and cancels the wakes the agents queued. An entry of the
    /// shared queue is of the agent in its pane, one of a confined agent's
    /// queue of that agent, whatever the entry names. A queue that cannot
    /// be read holds nothing. A refused entry is logged, and the list of
    /// its queue shows it.
    pub(super) fn take_wakes(&mut self, agents: &[Agent]) {
        let mut changed = false;
        for (dir, cwd) in self.wake_queues() {
            let label = format!("wakes in {}", dir.display());
            let mut taken = Vec::new();
            self.retry(&label, Duration::ZERO, |bot| {
                taken = inbox::take_wakes(&dir, bot.now(), &*bot.deps.log)?;
                Ok(())
            });
            for entry in taken {
                changed = true;
                let id: String = entry.id.chars().take(REFUSED_ID_MAX).collect();
                if let Err(why) = self.wake_entry(entry, &dir, cwd.as_deref(), agents) {
                    let why: String = why.chars().take(REFUSED_WHY_MAX).collect();
                    self.log(&format!("wake {id} refused: {why}"));
                    let refused = self.wakes_refused.entry(dir.clone()).or_default();
                    refused.push(Refused {
                        id,
                        why,
                        at: (self.deps.now)(),
                    });
                    let over = refused.len().saturating_sub(REFUSED_KEPT);
                    refused.drain(..over);
                }
            }
        }
        if changed {
            if let Err(err) = self.save() {
                self.log(&format!("error: {err}"));
            }
            self.write_wake_lists();
        }
    }

    /// Sets or cancels the wake of one entry from the queue `dir`, for the
    /// agent working in `cwd`, else for the agent in the pane it names.
    /// Why, when it is refused.
    fn wake_entry(
        &mut self,
        entry: WakeEntry,
        dir: &PathBuf,
        cwd: Option<&str>,
        agents: &[Agent],
    ) -> std::result::Result<(), String> {
        let cwd = match cwd {
            Some(cwd) => cwd.to_owned(),
            None => agents
                .iter()
                .find(|a| a.pane_id == entry.pane)
                .and_then(|a| a.cwd.clone())
                .ok_or_else(|| format!("no agent works in pane {}", entry.pane))?,
        };
        let cwd = match cwd.strip_suffix('/') {
            Some(dir) if !dir.is_empty() => dir.to_owned(),
            _ => cwd,
        };
        if self.wake_queue(&cwd) != Some(dir) {
            return Err("wakes are off for this agent".into());
        }
        let id = entry.id;
        if !wake::valid_id(&id) {
            return Err("not an id of a wake".into());
        }
        let of = format!("wake {id} of \"{cwd}\"");
        let (schedule, calendar, text) = match entry.ask {
            WakeAsk::Cancel => {
                let at = self
                    .state
                    .wakes
                    .iter()
                    .position(|w| w.id == id && same_dir(&w.cwd, &cwd))
                    .ok_or_else(|| format!("no wake {id}"))?;
                self.state.wakes.remove(at);
                self.wakes_failed.remove(&id);
                self.log(&format!("{of} cancelled"));
                return Ok(());
            }
            WakeAsk::Set {
                schedule,
                calendar,
                text,
            } => (schedule, calendar, text),
        };
        if self.state.wakes.iter().any(|w| w.id == id) {
            return Err(format!("the id {id} is taken"));
        }
        let count = self.state.wakes.iter().filter(|w| same_dir(&w.cwd, &cwd));
        if count.count() >= WAKES_MAX {
            return Err(format!("the agent has {WAKES_MAX} wakes, the most"));
        }
        let now = self.now();
        let (next, text) = wake::check(schedule, &calendar, &text, &*self.deps.calendar, now)
            .map_err(|err| err.to_string())?;
        self.state.wakes.push(Wake {
            id,
            cwd,
            schedule,
            calendar,
            text,
            set: now,
            next,
        });
        self.log(&format!("{of} set"));
        Ok(())
    }

    /// Writes the list of each queue of wakes: the wakes of its agents,
    /// and the entries refused in this run.
    fn write_wake_lists(&mut self) {
        for (dir, _) in self.wake_queues() {
            let list = List {
                wakes: self
                    .state
                    .wakes
                    .iter()
                    .filter(|w| self.wake_queue(&w.cwd) == Some(&dir))
                    .cloned()
                    .collect(),
                refused: self.wakes_refused.get(&dir).cloned().unwrap_or_default(),
            };
            if let Err(err) = inbox::write(&dir, LIST, &list) {
                self.log(&format!("error: {}: {err}", dir.join(LIST).display()));
            }
        }
    }
}
