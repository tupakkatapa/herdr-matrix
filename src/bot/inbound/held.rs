//! Files from the chat held until no more come for their agent, and
//! messages kept until an agent is attached.

use std::path::{Path, PathBuf};

use super::{Delivery, Held, Holder, Kept, Message, Part, Unsent};
use crate::bot::{Bot, FILES_WAIT, FOLLOW_UP, Here, To, due, not_running};
use crate::files;
use crate::herdr::Agent;
use crate::matrix::Media;
use crate::state::Chat;
use crate::{Error, Result};

impl Bot {
    /// Saves a file, or the files of a gallery, from the chat in `dir` and
    /// holds them for `to`, beside the files that came for it before; `id`
    /// is their event. Of a gallery, the files that could be saved are
    /// held, and the owner is told which could not, and why.
    pub(super) fn hold(
        &mut self,
        to: Holder,
        files: &Unsent,
        id: Option<&str>,
        dir: &Path,
    ) -> Result<()> {
        let (caption, items, unread) = match files {
            Unsent::File(media) => (None, std::slice::from_ref(media), 0),
            Unsent::Gallery {
                caption,
                items,
                unread,
            } => (caption.clone(), items.as_slice(), *unread),
            Unsent::Text(..) => return Ok(()),
        };
        let mut part = Part {
            id: id.map(str::to_owned),
            paths: Vec::new(),
            captions: caption.into_iter().collect(),
        };
        let mut failed = Vec::new();
        for media in items {
            match self.keep(media, dir) {
                Ok(path) => {
                    part.paths.push(path);
                    if media.body != media.name {
                        part.captions.push(media.body.clone());
                    }
                }
                Err(err) if matches!(files, Unsent::File(_)) => return Err(err),
                Err(err) => failed.push((&media.name, err)),
            }
        }
        let own_pane = to.own_pane().map(str::to_owned);
        if !part.paths.is_empty() {
            let thread = self.here.thread();
            let held = self.held(to);
            held.parts.push(part);
            held.thread = thread;
        }
        self.untaken(&failed, unread, items.len() + unread, own_pane.as_deref())
    }

    /// Tells the owner in the chat of `own_pane` which items of a gallery
    /// of `total` could not be taken, and why, in one message: those that
    /// `failed`, and the `unread` ones of a kind the bot cannot read.
    pub(super) fn untaken(
        &mut self,
        failed: &[(&String, Error)],
        unread: usize,
        total: usize,
        own_pane: Option<&str>,
    ) -> Result<()> {
        let mut lines: Vec<String> = Vec::new();
        for (name, err) in failed {
            self.log(&format!("error: {err}"));
            lines.push(format!("- {name}: {err}"));
        }
        if unread > 0 {
            let s = if unread > 1 { "s" } else { "" };
            let pane = own_pane.map(|pane| format!("{pane} ")).unwrap_or_default();
            self.log(&format!("{pane}unread {unread} gallery item{s}"));
            lines.push(format!("- {unread} item{s} of a kind I cannot read"));
        }
        if lines.is_empty() {
            return Ok(());
        }
        let n = failed.len() + unread;
        let head = if n == total {
            "Could not take the files:".to_owned()
        } else {
            format!("Could not take {n} of the {total} files:")
        };
        let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
        self.say(
            &format!("{head}\n{}", lines.join("\n")),
            To::chat(chat.as_ref()),
        )?;
        Ok(())
    }

    /// The files held for `to`; the last of them came now.
    fn held(&mut self, to: Holder) -> &mut Held {
        let at = self.now();
        let i = if let Some(i) = self.held_files.iter().position(|h| h.to == to) {
            i
        } else {
            self.held_files.push(Held {
                to,
                parts: Vec::new(),
                thread: None,
                at,
            });
            self.held_files.len() - 1
        };
        let held = &mut self.held_files[i];
        held.at = at;
        held
    }

    /// Hands over the files from the chat for which no more came in
    /// `FILES_WAIT`.
    pub fn hand_over_files(&mut self) {
        self.begin();
        let now = self.now();
        self.hand_over(|held| due(now, held.at, FILES_WAIT));
    }

    /// Hands over the held files `due` picks, each agent's as one prompt.
    pub(super) fn hand_over(&mut self, due: impl Fn(&Held) -> bool) {
        let (now, later) = std::mem::take(&mut self.held_files)
            .into_iter()
            .partition(due);
        self.held_files = later;
        for held in now {
            let chat = held
                .to
                .own_pane()
                .map(|pane| self.state.own_chats.get(pane).cloned().ok_or(()));
            // An own chat that ended takes nothing
            let Ok(chat) = chat.transpose() else {
                continue;
            };
            self.here = Here::of(held.thread.clone());
            if let Err(err) = self.hand(&held, chat.as_ref()) {
                self.failed("take the file", &err, To::chat(chat.as_ref()));
            }
            self.here = Here::Turn;
        }
    }

    /// Hands held files to their agent; true when they reached it.
    fn hand(&mut self, held: &Held, chat: Option<&Chat>) -> Result<bool> {
        let captions: Vec<String> = held.parts.iter().flat_map(|p| p.captions.clone()).collect();
        let paths: Vec<PathBuf> = held.parts.iter().flat_map(|p| p.paths.clone()).collect();
        let text = files_prompt(&captions, &paths);
        let events: Vec<(String, String)> = held
            .parts
            .iter()
            .filter_map(|p| Some((p.id.clone()?, p.text())))
            .collect();
        let (Holder::Main(pane) | Holder::Own(pane)) = &held.to;
        let name = self
            .listed
            .iter()
            .find(|a| &a.pane_id == pane)
            .map(|a| a.name.clone());
        let agents = self.agents()?;
        let Some(a) = agents.iter().find(|a| &a.pane_id == pane) else {
            self.say(&not_running(name.as_deref()), To::chat(chat))?;
            return Ok(false);
        };
        // The record keeps the names of the files, not where they are
        let names: Vec<PathBuf> = paths
            .iter()
            .filter_map(|p| p.file_name())
            .map(|name| {
                let name = name.to_string_lossy();
                PathBuf::from(name.splitn(3, '-').nth(2).unwrap_or(&name))
            })
            .collect();
        let recorded = files_prompt(&captions, &names);
        let record = self.record_heard("text", &recorded, None, Some(pane), chat, None);
        self.deliver(
            a,
            &agents,
            Message {
                events: &events,
                text: &text,
                kind: Delivery::File,
                chat,
                quote: None,
                record: record.as_deref(),
                unshown: None,
            },
        )
    }

    /// Saves a file from the chat in `dir`, a private directory; its path.
    pub(super) fn keep(&mut self, media: &Media, dir: &Path) -> Result<std::path::PathBuf> {
        let Some(url) = media.url.as_deref().filter(|u| !u.is_empty()) else {
            return Err(Error::Refused(
                "the file is encrypted, and I cannot read encrypted chats".into(),
            ));
        };
        let now = self.now();
        files::store(dir, now, &media.name, &mut |file| {
            self.matrix.download(url, file)
        })
    }

    /// Hands the messages kept for want of an agent to `a`, the agent now
    /// attached, unless they are too old: their files with their text as
    /// one prompt, else their text.
    pub(in crate::bot) fn send_kept(&mut self, a: &Agent, agents: &[Agent]) -> Result<()> {
        let Some(kept) = self.kept.take() else {
            return Ok(());
        };
        if due(self.now(), kept.at, FOLLOW_UP) {
            return Ok(());
        }
        let files = kept
            .items
            .iter()
            .any(|(_, item)| !matches!(item, Unsent::Text(..)));
        let sent = if files {
            let to = Holder::Main(a.pane_id.clone());
            let dir = self.files_dir(a);
            for (id, item) in &kept.items {
                match item {
                    Unsent::Text(text, _) => self.held(to.clone()).parts.push(Part {
                        id: id.clone(),
                        paths: Vec::new(),
                        captions: vec![text.clone()],
                    }),
                    files => self.hold(to.clone(), files, id.as_deref(), &dir)?,
                }
            }
            let i = self.held_files.iter().position(|h| h.to == to);
            match i.map(|i| self.held_files.remove(i)) {
                Some(held) => self.hand(&held, None)?,
                None => false,
            }
        } else {
            let events: Vec<(String, String)> = kept
                .items
                .iter()
                .filter_map(|(id, item)| match item {
                    Unsent::Text(text, _) => Some((id.clone()?, text.clone())),
                    Unsent::File(_) | Unsent::Gallery { .. } => None,
                })
                .collect();
            match kept.text() {
                Some((text, kind)) => self.deliver(
                    a,
                    agents,
                    Message {
                        events: &events,
                        text: &text,
                        kind,
                        chat: None,
                        quote: None,
                        record: None,
                        unshown: None,
                    },
                )?,
                None => false,
            }
        };
        if sent {
            let said = format!("Sent your message to **{}**.", a.name);
            self.say(&said, To::default().quiet())?;
        }
        Ok(())
    }

    /// Keeps a message that found no agent with those kept before, unless
    /// they are too old; true when some were.
    pub(super) fn keep_unsent(&mut self, kept: Kept) -> bool {
        let now = self.now();
        let Some(old) = self.kept.as_mut().filter(|k| !due(now, k.at, FOLLOW_UP)) else {
            self.kept = Some(kept);
            return false;
        };
        old.items.extend(kept.items);
        old.at = kept.at;
        true
    }

    /// The files held for the own chat in pane `from` are for the one in
    /// pane `to`.
    pub(in crate::bot) fn move_held(&mut self, from: &str, to: &str) {
        for held in &mut self.held_files {
            if held.to.own_pane() == Some(from) {
                held.to = Holder::Own(to.to_owned());
            }
        }
    }
}

/// The prompt for files from the chat: one as its caption, else "See the
/// file", and its path; several as their captions, then one path a line.
pub(super) fn files_prompt(captions: &[String], paths: &[PathBuf]) -> String {
    let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    let head = match (captions.is_empty(), paths.as_slice()) {
        (true, [path]) => return format!("See the file {path}"),
        (true, _) => "See the files".to_owned(),
        (false, _) => captions.join("\n\n"),
    };
    format!("{head}\n\n{}", paths.join("\n"))
}
