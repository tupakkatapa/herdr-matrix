//! The choice an agent waits on, as the chat shows it, and what the owner
//! was shown of it.

use std::fmt::Write as _;

use serde_json::{Value, json};

use super::call::Of;
use super::{Bot, CHOICE_LINES, Post, RETRY_MAX, SENT_MAX, To};
use crate::Result;
use crate::commands::{KEY_HINT, NUMBER_KEYS, keycap};
use crate::herdr::{Agent, Choice, Status, choice, pointed_choice};
use crate::kind::{Questions, Turn};
use crate::matrix::{Api as _, As};
use crate::render::render;
use crate::state::{Asked, Chat, Pending, fingerprint};

/// The line under a choice on the screen, which takes a key only
const KEY_TAP_HINT: &str = "Tap a number, or write y, n or esc.";
/// The line under the screen of a slash command
const SCREEN_KEYS: &str = "Keys work on this screen: write esc or enter.";
const SCREEN_NUMBERS: &str = "Keys work on this screen: write esc or enter, or a number.";
/// What a call hears of a choice that it cannot answer
const IN_THE_CHAT: &str = "Answer in the chat, or say cancel.";
/// The numbers of the options as a call hears them
const NUMBER_WORDS: [&str; NUMBER_KEYS] = [
    "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
];

/// The choice an agent waits on, as the chat shows it.
pub(super) enum Shown {
    Question(Questions),
    Choice(Choice),
    Nothing,
}

impl Shown {
    /// What the fingerprint is taken of.
    fn value(&self) -> Value {
        match self {
            Self::Question(q) => q.raw.clone(),
            Self::Choice(c) => json!([c.question, c.options, c.above]),
            Self::Nothing => Value::Null,
        }
    }

    /// How many of its options a number picks: those of a choice on the
    /// screen, or of a question of one part without options to tick.
    fn numbered(&self) -> usize {
        let options = match self {
            Self::Question(q) => match q.list.as_slice() {
                [one] if !one.multi_select => one.options.len(),
                _ => 0,
            },
            Self::Choice(c) => c.options.len(),
            Self::Nothing => 0,
        };
        options.min(NUMBER_KEYS)
    }

    /// What a call hears of it: a question with its options by number; any
    /// other choice with its question, to be answered in the chat.
    fn read_out(&self) -> String {
        match self {
            Self::Question(q) => {
                let mut said: Vec<String> = q
                    .list
                    .iter()
                    .map(|q| {
                        let mut line = q.question.clone();
                        for (i, option) in q.options.iter().enumerate() {
                            let n = NUMBER_WORDS
                                .get(i)
                                .map_or_else(|| (i + 1).to_string(), |w| (*w).to_owned());
                            let _ = write!(line, " {n}: {}.", option.label);
                        }
                        line
                    })
                    .collect();
                if self.numbered() == 0 {
                    said.push(IN_THE_CHAT.into());
                }
                said.join("\n")
            }
            Self::Choice(c) => match asked(&c.above) {
                Some(what) => format!("{what}. {} {IN_THE_CHAT}", c.question),
                None => format!("{} {IN_THE_CHAT}", c.question),
            },
            Self::Nothing => format!("The agent waits on a choice. {IN_THE_CHAT}"),
        }
    }
}

/// `text` that cannot close the code fence it is in: a zero-width space
/// follows each backtick of text that holds a run of three.
fn unfenced(text: &str) -> String {
    if text.contains("```") {
        text.replace('`', "`\u{200b}")
    } else {
        text.to_owned()
    }
}

/// What a choice on the screen is about, from the lines `above` it: the
/// last of them in plain words, such as the description of a command.
fn asked(above: &str) -> Option<&str> {
    above
        .lines()
        .map(str::trim)
        .rev()
        .find(|line| {
            line.contains(' ')
                && line.chars().count() <= 80
                && line
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ,.'-".contains(c))
        })
        .map(|line| line.trim_end_matches('.'))
}

/// The number reactions of a choice message: the pane of its agent, its
/// room, the user that sent it or none for the bot, the keys still to put,
/// the events of those put, and whether putting one failed.
pub(super) struct Numbers {
    pane: String,
    room: String,
    user: Option<String>,
    todo: Vec<String>,
    put: Vec<String>,
    failed: bool,
}

impl Bot {
    fn shown_now(&mut self, a: &Agent, turn: &Turn) -> Result<Shown> {
        if let Some(q) = turn.question.as_ref().filter(|q| !q.list.is_empty()) {
            return Ok(Shown::Question(q.clone()));
        }
        let screen = self.read(&a.pane_id, CHOICE_LINES)?;
        // A numbered list in an answer is no choice: an agent that herdr
        // does not report as waiting must show its cursor on an option
        let read = if a.status == Status::Blocked {
            choice(&screen)
        } else {
            pointed_choice(&screen)
        };
        Ok(match read {
            Some(c) => Shown::Choice(c),
            None => Shown::Nothing,
        })
    }

    /// How many options of the choice an agent waits on now a number picks.
    pub(super) fn numbered(&mut self, a: &Agent, turn: &Turn) -> Result<usize> {
        Ok(self.shown_now(a, turn)?.numbered())
    }

    /// The fingerprint of the choice an agent waits on now.
    pub(super) fn shown(&mut self, a: &Agent, turn: &Turn) -> Result<String> {
        Ok(fingerprint(&self.shown_now(a, turn)?.value()))
    }

    /// True when the bot delivered the turn of the agent in `pane`: one
    /// under way, not one that a prompt of the bot waits behind, or one
    /// that stopped on a choice. Only such a turn's choice comes into a
    /// call.
    pub(super) fn bot_turn(&self, pane: &str) -> bool {
        self.state.pending.get(pane).is_some_and(Pending::bot_turn)
            || self.choice_turns.contains_key(pane)
    }

    /// The question an agent waits on, or its screen for any other choice;
    /// a reaction to this message answers it. Remembers what it showed, so
    /// an answer goes only to that choice. What a call hears of it.
    pub(super) fn ask(&mut self, a: &Agent, turn: &Turn, how: Post) -> Result<String> {
        let shown = self.shown_now(a, turn)?;
        self.ask_shown(a, &shown, how)?;
        Ok(shown.read_out())
    }

    /// `ask` for the choice `shown`.
    fn ask_shown(&mut self, a: &Agent, shown: &Shown, how: Post) -> Result<()> {
        let owner = self.deps.owner.clone();
        let how = how.mention(&owner);
        let mine = self.speaks_unnamed(a, how.agents, how.chat);
        let note = if mine { "" } else { "asks:" };
        let events = match shown {
            Shown::Question(q) => {
                let text = render(&q.list);
                self.post(a, note, how.text(Some(&text)))?
            }
            Shown::Choice(c) => {
                let listed: Vec<String> = c
                    .options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| format!("{}. {o}", i + 1))
                    .collect();
                let context = if c.above.is_empty() {
                    String::new()
                } else {
                    format!("```\n{}\n```\n\n", unfenced(&c.above))
                };
                let text = format!(
                    "{context}**{}**\n{}\n\n{KEY_TAP_HINT}",
                    c.question,
                    listed.join("\n")
                );
                self.post(a, note, how.text(Some(&text)))?
            }
            Shown::Nothing => self.post(
                a,
                &format!("waits on a choice. Answer with one key: {KEY_HINT}."),
                how,
            )?,
        };
        let ours = self.bot_turn(&a.pane_id);
        if ours
            && (how.chat.is_some()
                || self
                    .attached(how.agents)
                    .is_some_and(|x| x.pane_id == a.pane_id))
        {
            self.call_say(how.chat, &shown.read_out(), &Of::Bot);
        }
        self.show_choice(&a.pane_id, events, shown, how.chat)
    }

    /// Reads out in the call in the room of `chat` the choice that `a`
    /// waits on.
    pub(super) fn read_out(&mut self, a: &Agent, chat: Option<&Chat>) -> Result<()> {
        let turn = self.turn(a);
        let shown = self.shown_now(a, &turn)?;
        self.call_say(chat, &shown.read_out(), &Of::Bot);
        Ok(())
    }

    /// Posts the screen a slash command left, with the keys that answer
    /// it: a choice on it as `ask` posts one. Keys then go to it as keys.
    pub(super) fn show_screen(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        chat: Option<&Chat>,
    ) -> Result<()> {
        let shown = self.shown_now(a, &Turn::default())?;
        let how = Post::new(agents, chat).no_hint();
        if matches!(shown, Shown::Choice(_)) {
            self.ask_shown(a, &shown, how.foot(SCREEN_NUMBERS))?;
        } else {
            if self.end_choice(&a.pane_id) {
                self.save()?;
            }
            self.post(a, "", how.foot(SCREEN_KEYS))?;
        }
        self.on_screen.insert(a.pane_id.clone());
        Ok(())
    }

    /// True while the chat shows the screen a slash command left in the
    /// pane of `a`, and the agent neither works nor waits on a choice.
    pub(super) fn on_its_screen(&self, a: &Agent) -> bool {
        !matches!(a.status, Status::Working | Status::Blocked)
            && self.on_screen.contains(&a.pane_id)
    }

    /// Ends the screen of a slash command in `pane`, and its choice. True
    /// when there was one.
    pub(super) fn leave_screen(&mut self, pane: &str) -> bool {
        self.on_screen.remove(pane) && {
            self.end_choice(pane);
            true
        }
    }

    /// Keeps that the agent in `pane` waits on the choice `shown`, which
    /// the messages `events` in `chat` showed, in place of the one before;
    /// then puts its numbers on the last of them. While the bot runs, a
    /// reaction on one before the last counts as on the last.
    pub(super) fn show_choice(
        &mut self,
        pane: &str,
        events: Vec<String>,
        shown: &Shown,
        chat: Option<&Chat>,
    ) -> Result<()> {
        self.end_choice(pane);
        let event = events.last().cloned();
        if let [before @ .., _] = events.as_slice()
            && !before.is_empty()
        {
            self.parts.insert(pane.to_owned(), before.to_vec());
        }
        for event in events {
            self.keep_choice(event);
        }
        self.state.asked.insert(
            pane.to_owned(),
            Asked {
                event: event.clone(),
                shown: Some(fingerprint(&shown.value())),
            },
        );
        self.save()?;
        let n = shown.numbered();
        if let (Some(event), true, Ok((room, by))) = (event, n > 0, self.room(chat)) {
            let numbers = Numbers {
                pane: pane.to_owned(),
                room,
                user: match by {
                    As::Bot => None,
                    As::User(user) => Some(user.to_owned()),
                },
                todo: (1..=n).map(keycap).collect(),
                put: Vec::new(),
                failed: false,
            };
            self.numbers.insert(event.clone(), numbers);
            // A failure is logged, and the numbers are put again later
            let _ = self.put_numbers(&event);
        }
        self.music_follows_the_call();
        Ok(())
    }

    /// Puts the numbers still to put on the choice message `event`, in
    /// order. One the homeserver fails to take for a while waits, with
    /// those after it, for the next try, and is the error; the first
    /// failure is logged.
    fn put_numbers(&mut self, event: &str) -> Result<()> {
        let Some(mut numbers) = self.numbers.shift_remove(event) else {
            return Ok(());
        };
        let mut failed = Ok(());
        while let Some(key) = numbers.todo.first().cloned() {
            let label = format!("react {event} {key}");
            let by = numbers.user.as_deref().map_or(As::Bot, As::User);
            let room = &numbers.room;
            match self.send_once(&label, |bot, txn| {
                bot.matrix.react(room, by, txn, event, &key)
            }) {
                Ok(id) => numbers.put.push(id),
                Err(err) => {
                    if !numbers.failed || !err.transient() {
                        self.log(&format!("error: {} react: {err}", numbers.pane));
                    }
                    if err.transient() {
                        numbers.failed = true;
                        failed = Err(err);
                        break;
                    }
                }
            }
            numbers.todo.remove(0);
        }
        self.numbers.insert(event.to_owned(), numbers);
        failed
    }

    /// Puts again the numbers the homeserver failed to take, of the
    /// choices still open, as `retry` tries a step again.
    pub(super) fn put_numbers_again(&mut self) {
        let due: Vec<String> = self
            .numbers
            .iter()
            .filter(|(_, n)| !n.todo.is_empty())
            .map(|(event, _)| event.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        self.retry("numbers", RETRY_MAX, |bot| {
            let mut done = Ok(());
            for event in &due {
                done = done.and(bot.put_numbers(event));
            }
            done
        });
    }

    /// Forgets the choice the agent in `pane` waits on, and removes its
    /// numbers; a reaction on the message that showed it is then late.
    /// True when there was one.
    pub(super) fn end_choice(&mut self, pane: &str) -> bool {
        self.parts.remove(pane);
        self.voice_refused.remove(pane);
        let Some(asked) = self.state.asked.shift_remove(pane) else {
            return false;
        };
        if let Some(event) = asked.event {
            self.remove_numbers(&event);
            self.keep_choice(event);
        }
        true
    }

    /// Removes the numbers of the choice message `event`; one the
    /// homeserver fails to remove is tried again later.
    fn remove_numbers(&mut self, event: &str) {
        let Some(numbers) = self.numbers.shift_remove(event) else {
            return;
        };
        let at = self.now();
        let by = numbers.user.as_deref().map_or(As::Bot, As::User);
        for id in numbers.put {
            self.redact_reaction(&numbers.pane, at, &numbers.room, by, id);
        }
    }

    /// Keeps that the message `event` showed a choice.
    fn keep_choice(&mut self, event: String) {
        self.state.choices.insert(event);
        while self.state.choices.len() > SENT_MAX {
            self.state.choices.shift_remove_index(0);
        }
    }

    /// True when the choice an agent waits on is not the one the owner was
    /// shown; it is shown anew.
    pub(super) fn changed(
        &mut self,
        a: &Agent,
        agents: &[Agent],
        turn: &Turn,
        chat: Option<&Chat>,
    ) -> Result<bool> {
        let seen = self.state.asked.get(&a.pane_id).cloned();
        if let Some(seen) = &seen
            && seen.shown.as_deref() == Some(self.shown(a, turn)?.as_str())
        {
            return Ok(false);
        }
        if seen.is_some() {
            self.say(
                "The choice changed before your answer; nothing was sent.",
                To::chat(chat).pane(&a.pane_id),
            )?;
        }
        if self.on_its_screen(a) {
            self.show_screen(a, agents, chat)?;
        } else {
            self.ask(a, turn, Post::new(agents, chat))?;
        }
        Ok(true)
    }
}
