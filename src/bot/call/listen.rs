//! Keyword mode: a call hears the owner only after the keyword of its
//! agent. The helper owns the window; the bot sets the mode, takes the
//! keyword off what whisper heard, and opens the window after an answer.

use std::collections::BTreeSet;
use std::fs;

use super::Of;
use crate::Result;
use crate::bot::{Bot, Keyword, To};
use crate::commands::edits;
use crate::helper::{Command, Event};
use crate::state::{Chat, Listen};
use crate::voice::{Heard, Pause, Runs};

/// What keyword mode keeps of the window of a call: the agents that got a
/// prompt of the window, whose answer the call did not say whole yet; and
/// true from the wake to the first utterance after it.
#[derive(Default)]
pub(super) struct Window {
    pub(super) asked: BTreeSet<String>,
    pub(super) woke: bool,
}

/// The agent of a call, by name, and its keyword.
pub(super) struct CallAgent {
    name: String,
    keyword: Option<Keyword>,
}

impl CallAgent {
    /// What the chat says while keyword mode hears nothing for it.
    fn deaf(&self) -> String {
        format!(
            "Keyword mode, but {} has no keyword: I hear nothing. Type !listen open.",
            self.name
        )
    }
}

/// The word of `token`, in lower case, without punctuation.
fn bare(token: &str) -> String {
    token
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// True when `heard` is near enough `said` for a word of the keyword:
/// one edit in a short word, two in a longer one.
fn near(heard: &str, said: &str) -> bool {
    let most = if said.chars().count() <= 4 { 1 } else { 2 };
    !heard.is_empty() && edits(heard, said) <= most
}

/// Takes `keyword` off the start of `heard`, its text and its words, as
/// whisper may spell it; true when it did. `loose`, only the last word of
/// the keyword, the name, must be near: the words before it may be any.
fn strip(heard: &mut Heard, keyword: &str, loose: bool) -> bool {
    let said: Vec<String> = keyword.split_whitespace().map(bare).collect();
    let tokens: Vec<&str> = heard.text.split_whitespace().collect();
    let Some(start) = tokens.get(..said.len()).filter(|s| !s.is_empty()) else {
        return false;
    };
    let pairs: Vec<(&&str, &String)> = start.iter().zip(&said).collect();
    let near_all = |pairs: &[(&&str, &String)]| pairs.iter().all(|(t, s)| near(&bare(t), s));
    let matched = if loose {
        near_all(&pairs[pairs.len() - 1..])
    } else {
        near_all(&pairs)
    };
    if !matched {
        return false;
    }
    let rest = tokens[said.len()..].join(" ");
    rest.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '[' && c != '(')
        .clone_into(&mut heard.text);
    let mut left = said.len();
    let mut dropped = 0;
    while left > 0 && dropped < heard.words.len() {
        if !bare(&heard.words[dropped].word).is_empty() {
            left -= 1;
        }
        dropped += 1;
    }
    heard.words.drain(..dropped);
    heard.pauses = std::mem::take(&mut heard.pauses)
        .into_iter()
        .filter(|p| p.after >= dropped)
        .map(|p| Pause {
            after: p.after - dropped,
            ms: p.ms,
        })
        .collect();
    true
}

/// Takes `keyword` off the start of what whisper `heard`, as [`strip`]
/// does, `woke` right after the wake; true when it did.
pub(super) fn strip_heard(
    heard: &mut Result<(Heard, Runs)>,
    keyword: Option<&str>,
    woke: bool,
) -> bool {
    let Ok((heard, _)) = heard else {
        return false;
    };
    keyword.is_some_and(|keyword| strip(heard, keyword, woke))
}

impl Bot {
    /// The mode of the calls: as set while keyword mode is set up, else the
    /// open microphone, so a keyword taken out of the settings leaves no
    /// call deaf.
    pub(in crate::bot) fn call_mode(&self) -> Listen {
        if self.setup().keywords() {
            self.state.listen
        } else {
            Listen::Open
        }
    }

    /// The agent that the call in `room` talks to, in the own chat of the
    /// agent in `pane`, or in the main chat for none: the attached one.
    pub(super) fn call_agent_of(&self, pane: Option<&str>) -> Option<CallAgent> {
        let a = match pane {
            Some(pane) => self.listed.iter().find(|a| a.pane_id == pane),
            None => self.attached(&self.listed),
        }?;
        let keyword = self.agent_settings(a).and_then(|s| s.keyword.clone());
        Some(CallAgent {
            name: a.name.clone(),
            keyword,
        })
    }

    /// The tokens of the keyword of the agent of a call in the own chat of
    /// the agent in `pane`, or in the main chat; none without one, or when
    /// its file cannot be read, which is logged.
    pub(super) fn keyword_tokens(&self, pane: Option<&str>) -> Option<String> {
        let keyword = self.call_agent_of(pane)?.keyword?;
        match fs::read_to_string(&keyword.tokens) {
            Ok(tokens) => Some(tokens.trim().to_owned()),
            Err(err) => {
                self.log(&format!(
                    "error: the keyword tokens {}: {err}",
                    keyword.tokens.display()
                ));
                None
            }
        }
    }

    /// What the join notice and the greeting of a call in the own chat of
    /// the agent in `pane` add in keyword mode: for the chat and for the
    /// call. None in open mode, or without an agent.
    pub(super) fn keyword_greeting(&self, pane: Option<&str>) -> Option<(String, String)> {
        if self.call_mode() == Listen::Open {
            return None;
        }
        let agent = self.call_agent_of(pane)?;
        Some(match &agent.keyword {
            Some(keyword) => (
                format!("Keyword mode: I hear you only after \"{}\".", keyword.text),
                format!("Say {} first.", keyword.text),
            ),
            None => (
                agent.deaf(),
                "Keyword mode, but it has no keyword: I hear nothing.".to_owned(),
            ),
        })
    }

    /// In keyword mode, takes the keyword of the agent of the call in
    /// `room` off the start of what whisper `heard`; true when it did. The
    /// first utterance after the wake holds the keyword, and whisper may
    /// mishear its first words: the name alone is enough there.
    pub(super) fn strip_keyword(&mut self, room: &str, heard: &mut Result<(Heard, Runs)>) -> bool {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return false;
        };
        let woke = std::mem::take(&mut joined.window.woke);
        let pane = joined.pane.clone();
        let keyword = self.call_keyword(pane.as_deref());
        strip_heard(heard, keyword.as_deref(), woke)
    }

    /// In keyword mode, the keyword of the agent of a call in the own chat
    /// of the agent in `pane`, or in the main chat; none without one.
    pub(super) fn call_keyword(&self, pane: Option<&str>) -> Option<String> {
        if self.call_mode() == Listen::Open {
            return None;
        }
        Some(self.call_agent_of(pane)?.keyword?.text)
    }

    /// Acts on `event`, a line of the helper of the call in `room`, `at`,
    /// on its window: the journal says `call woke`, or `call slept` and
    /// why.
    pub(super) fn window_line(&mut self, room: &str, at: &str, event: &Event) {
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.window.woke = matches!(event, Event::Woke { .. });
        }
        let line = match event {
            Event::Slept { why } => {
                let why = match why.as_str() {
                    known @ ("quiet" | "limit" | "bot") => known,
                    _ => "for another reason",
                };
                format!("{at} call slept {why}")
            }
            _ => format!("{at} call woke"),
        };
        self.log(&line);
    }

    /// In keyword mode, `text`, which a call in the own chat of the agent
    /// in `pane`, or in the main chat, kept without the keyword before it,
    /// asks to open the microphone: the bot refuses, as a voice that did
    /// not say the keyword may not open it. True then.
    pub(super) fn open_refused(&mut self, pane: Option<&str>, text: &str, keyed: bool) -> bool {
        if keyed || self.call_mode() == Listen::Open || self.typed(text).0 != "!listen open" {
            return false;
        }
        let keyword = self
            .call_agent_of(pane)
            .and_then(|a| a.keyword)
            .map_or_else(|| "the keyword".to_owned(), |k| k.text);
        let chat = self.call_chat(pane);
        let said = format!("Not changed: say {keyword} first to open the microphone.");
        if let Err(err) = self.say(&said, To::chat(chat.as_ref()).quiet()) {
            self.log(&format!("error: notice: {err}"));
        }
        self.call_line(chat.as_ref(), &format!("Say {keyword} first."));
        true
    }

    /// The answers of the agent in `pane` that the call in `room` was to
    /// say whole went elsewhere: they open no window.
    pub(super) fn answer_dropped(&mut self, room: &str, pane: &str) {
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.window.asked.remove(pane);
        }
    }

    /// In keyword mode, the call in the main chat hears the keyword of the
    /// agent attached anew.
    pub(in crate::bot) fn keyword_follows_the_attach(&mut self) {
        if self.call_mode() == Listen::Keyword {
            self.listen_calls(true);
        }
    }

    /// Gives the helper of each call, or only of the one in the main chat,
    /// the mode, with the keyword of its agent. A call whose agent has none
    /// in keyword mode hears nothing, and its chat says so.
    fn listen_calls(&mut self, main_only: bool) {
        let rooms: Vec<(String, Option<String>)> = self
            .rtc
            .joined
            .iter()
            .filter(|(_, j)| !main_only || j.pane.is_none())
            .map(|(room, j)| (room.clone(), j.pane.clone()))
            .collect();
        for (room, pane) in rooms {
            let tokens = self.keyword_tokens(pane.as_deref());
            let listen = self.call_mode();
            if listen == Listen::Keyword
                && tokens.is_none()
                && let Some(agent) = self.call_agent_of(pane.as_deref())
            {
                let chat = self.call_chat(pane.as_deref());
                self.notice(&agent.deaf(), To::chat(chat.as_ref()));
                let line = format!(
                    "Keyword mode, but {} has no keyword. I hear nothing now.",
                    agent.name
                );
                self.call_line(chat.as_ref(), &line);
            }
            self.tell_helper(&room, &Command::Listen(listen, tokens));
        }
    }

    /// Hears all the owner says in a call, or only after the keyword of
    /// its agent; anything but `open` or `keyword` says which. Keyword
    /// mode is refused while the agent of a call has no keyword. What a
    /// call says of it.
    pub(in crate::bot) fn set_listen(
        &mut self,
        rest: &str,
        chat: Option<&Chat>,
        to: To,
    ) -> Result<Option<String>> {
        if self.deps.calls.is_none() {
            self.say("Calls are not set up: set call.enable.", to)?;
            return Ok(None);
        }
        let keywords = self.setup().keywords();
        let listen = match rest.to_lowercase().as_str() {
            "open" => Listen::Open,
            "keyword" if keywords => Listen::Keyword,
            _ if !keywords => {
                let said = "Keyword mode is not set up: set the call.keyword of an agent.";
                self.say(said, to)?;
                return Ok(None);
            }
            _ => {
                let said = match self.call_mode() {
                    Listen::Open => {
                        "The microphone is open: in a call, I hear all you say. !listen keyword \
                         hears you only after the keyword of the call's agent."
                    }
                    Listen::Keyword => KEYWORD_ON,
                };
                self.say(said, to)?;
                return Ok(None);
            }
        };
        if listen == self.state.listen {
            let said = match listen {
                Listen::Open => "The microphone is open already.",
                Listen::Keyword => "Keyword mode is on already.",
            };
            self.say(said, to)?;
            return Ok(Some(said.into()));
        }
        if listen == Listen::Keyword {
            let panes: Vec<Option<String>> =
                self.rtc.joined.values().map(|j| j.pane.clone()).collect();
            let deaf = panes
                .iter()
                .filter_map(|pane| self.call_agent_of(pane.as_deref()))
                .find(|agent| agent.keyword.is_none());
            if let Some(agent) = deaf {
                let said = format!("Not changed: {} has no keyword.", agent.name);
                self.say(&format!("{said} Set its call.keyword."), to)?;
                return Ok(Some(said));
            }
        }
        self.state.listen = listen;
        self.save()?;
        self.listen_calls(false);
        let pane = chat.and_then(|c| {
            self.state
                .own_chats
                .iter()
                .find(|(_, x)| x.room == c.room)
                .map(|(pane, _)| pane.clone())
        });
        let (said, line) = match listen {
            Listen::Open => (
                "The microphone is open: in a call, I hear all you say.",
                "Open microphone. I hear all you say.".to_owned(),
            ),
            Listen::Keyword => (
                KEYWORD_ON,
                match self.call_agent_of(pane.as_deref()).and_then(|a| a.keyword) {
                    Some(keyword) => format!("Keyword mode. Say {} first.", keyword.text),
                    None => "Keyword mode.".to_owned(),
                },
            ),
        };
        self.say(said, to)?;
        Ok(Some(line))
    }

    /// In keyword mode, the call in `room` delivered a prompt of the window
    /// to its agent: once the call said the answer, the window opens again.
    /// Without a voice, the call says no answer.
    pub(super) fn asked_in_window(&mut self, room: &str) {
        if self.call_mode() == Listen::Open || self.deps.voice.is_none() {
            return;
        }
        let Some(pane) = self.call_agent(room) else {
            return;
        };
        if let Some(joined) = self.rtc.joined.get_mut(room) {
            joined.window.asked.insert(pane);
        }
    }

    /// The helper of the call in `room` said a sentence `of`: when it was
    /// the last of the answer to a prompt of the window, the window opens
    /// for the owner's reply, without the keyword.
    pub(super) fn answer_said(&mut self, room: &str, of: &Of) {
        let Of::Answer(pane) = of else {
            return;
        };
        let ended = !self.state.pending.contains_key(pane);
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let more = joined.saying.iter().any(|s| s.of == *of);
        if more || !ended || !joined.window.asked.remove(pane) {
            return;
        }
        if self.call_mode() == Listen::Keyword {
            self.tell_helper(room, &Command::Follow);
        }
    }
}

/// What the chat says of keyword mode
const KEYWORD_ON: &str = "Keyword mode is on: in a call, I hear you only after the keyword of the \
                          call's agent. !listen open hears all you say.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::Word;

    fn heard(text: &str) -> Heard {
        let words = text
            .split_whitespace()
            .map(|w| Word {
                word: format!(" {w}"),
                start: None,
                end: None,
            })
            .collect();
        Heard {
            text: text.into(),
            words,
            pauses: vec![Pause { after: 2, ms: 900 }],
            span: None,
        }
    }

    #[test]
    fn keyword_comes_off_as_whisper_spells_it() {
        for (said, left) in [
            ("Hey Nora, run the tests.", "run the tests."),
            ("Hey, Norah! Run them.", "Run them."),
            ("hay nora run", "run"),
            ("Hey Nora.", ""),
        ] {
            let mut h = heard(said);
            assert!(strip(&mut h, "Hey Nora", false), "{said}");
            assert_eq!(h.text, left, "{said}");
        }
        let mut h = heard("Hey Nora, run the tests.");
        strip(&mut h, "Hey Nora", false);
        assert_eq!(h.words.len(), 3);
        assert_eq!(h.pauses, [Pause { after: 0, ms: 900 }]);
        for other in ["Hey Laura, run.", "Nora, run.", "Hey", "Okay Nora run"] {
            let mut h = heard(other);
            assert!(!strip(&mut h, "Hey Nora", false), "{other}");
            assert_eq!(h.text, other);
        }
    }

    #[test]
    fn right_after_the_wake_the_name_alone_takes_the_keyword_off() {
        for said in ["Hi Nora, stop.", "A Nora, stop.", "Hey Norah stop."] {
            let mut h = heard(said);
            assert!(strip(&mut h, "Hey Nora", true), "{said}");
            assert_eq!(h.text, "stop.", "{said}");
        }
        for other in ["Hi Laura, stop.", "Stop the tests."] {
            let mut h = heard(other);
            assert!(!strip(&mut h, "Hey Nora", true), "{other}");
        }
        let mut h = heard("Hi Nora, stop.");
        assert!(!strip(&mut h, "Hey Nora", false));
    }
}
