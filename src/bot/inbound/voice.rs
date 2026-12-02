//! Voice messages and what the owner says in a call, heard as text.

use std::fmt::Write as _;

use super::Delivery;
use crate::bot::{Bot, Here, To};
use crate::commands::spoken;
use crate::matrix::{Api as _, Inbound, Media, What};
use crate::render::{cut, escape, transcript};
use crate::state::Chat;
use crate::voice::no_words;
use crate::{Result, files};

/// The lead of the text of a voice message or a call: a speaking head
const TRANSCRIPT: &str = "\u{1F5E3}\u{FE0F}";

impl Bot {
    /// What the owner says in a voice message `id`, as typed; None when
    /// nothing. The message shows read, and the chat typing, while it is
    /// heard.
    pub(super) fn listen(
        &mut self,
        media: &Media,
        id: Option<&str>,
        chat: Option<&Chat>,
    ) -> Result<Option<String>> {
        if self.deps.transcribe.is_none() {
            self.say(
                "Voice messages are not set up: set transcribe.model.",
                To::chat(chat),
            )?;
            return Ok(None);
        }
        self.mark_read(id, chat)?;
        self.show_typing(chat, true);
        let typed = self.hear(media).and_then(|heard| {
            if no_words(&heard) {
                let said = "Could not understand the voice message. Say it again, or write it.";
                self.say(said, To::chat(chat))?;
                return Ok(None);
            }
            self.echo(&heard, id, chat, self.state.transcript).map(Some)
        });
        self.show_typing(chat, false);
        typed
    }

    /// What the owner said, as typed. What was heard shows first as a quiet
    /// reply to the voice message `id`, when `shown` or when it became a key
    /// or a command, with what it became. A command comes only from a
    /// spoken one: the `!` and `/` that lead what was heard are dropped.
    fn echo(
        &mut self,
        heard: &str,
        id: Option<&str>,
        chat: Option<&Chat>,
        shown: bool,
    ) -> Result<String> {
        let bare = heard.trim_start_matches(['!', '/']);
        let typed = spoken(bare);
        let became = typed != bare && typed != heard;
        if !became && !shown {
            return Ok(typed);
        }
        let parts = cut(heard, transcript_size);
        let last = parts.len() - 1;
        for (i, part) in parts.iter().enumerate() {
            let mut body = format!("{TRANSCRIPT} {part}");
            let mut html = format!("{TRANSCRIPT} {}", transcript(part));
            if i == last && became {
                let _ = write!(body, " \u{2192} {typed}");
                let _ = write!(html, " \u{2192} <code>{}</code>", escape(&typed));
            }
            self.say_html(&body, &html, To::chat(chat).quiet().reply(id))?;
        }
        Ok(typed)
    }

    /// What the owner said in the call in `chat`, the own chat of the agent
    /// in pane `own_pane` or the main chat: handled as a voice message, in
    /// the main timeline. A failure is said in the chat.
    pub(in crate::bot) fn said_in_call(
        &mut self,
        heard: &str,
        chat: Option<&Chat>,
        own_pane: Option<&str>,
    ) {
        self.hand_over(|held| held.to.own_pane() == own_pane);
        self.here = Here::Main;
        let done = self.echo(heard, None, chat, true).and_then(|typed| {
            let ev = Inbound {
                id: None,
                ts: self.now(),
                reply_to: None,
                thread: None,
                fallback: None,
                kind: "call".into(),
                what: What::Text(typed.clone()),
            };
            self.route(&ev, own_pane, chat, &typed, None, Delivery::Call)
        });
        if let Err(err) = done {
            self.failed("deliver what you said", &err, To::chat(chat));
        }
        self.here = Here::Turn;
    }

    /// What a voice message says.
    fn hear(&mut self, media: &Media) -> Result<String> {
        let dir = self.deps.files.clone();
        let path = self.keep(media, &dir)?;
        let heard = self
            .deps
            .transcribe
            .as_ref()
            .map_or_else(|| Ok(String::new()), |hear| hear(&path));
        if let Err(err) = files::remove(&path) {
            self.log(&format!("error: {}: {err}", path.display()));
        }
        heard
    }

    /// Shows the bot, or the user of an agent's own chat, typing in its
    /// chat, or stops it; a typing notice of a turn under way stays. A
    /// failure is logged.
    fn show_typing(&mut self, chat: Option<&Chat>, on: bool) {
        let key = chat.and_then(|c| {
            self.state
                .own_chats
                .iter()
                .find(|(_, x)| x.room == c.room)
                .map(|(pane, _)| pane.clone())
        });
        if !on && self.typing.contains_key(&key) {
            return;
        }
        let shown = match chat {
            Some(c) => Ok(c.user.clone()),
            None => self.me(),
        }
        .and_then(|user| {
            let (room, by) = self.room(chat)?;
            self.matrix.typing(&room, by, &user, on)
        });
        if let Err(err) = shown {
            self.log(&format!("error: typing: {err}"));
        }
    }
}

/// Bytes of a part of a transcript as body and HTML.
fn transcript_size(text: &str) -> usize {
    text.len() + transcript(text).len()
}
