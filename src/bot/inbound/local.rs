//! What the agents queue on the machine: prompts, files to post,
//! reactions to put, wakes, statuses and polls, from the CLI or a confined
//! agent.

use std::collections::HashSet;
use std::fmt;
use std::io::{Read as _, Seek as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::json;

use super::helpers::plain_words;
use super::{Put, Unput};
use crate::bot::poll::Expect;
use crate::bot::{
    Bot, CALL, CHAT, POLL_EVERY, RETRY_MAX, SENT_MAX, STALE, Sandbox, To, UPLOAD_RETRY,
    UPLOAD_TRIES, due, same_dir,
};
use crate::commands::emoji;
use crate::files;
use crate::herdr::{self, Agent, Status};
use crate::inbox::{self, Prompt, Reaction, Upload};
use crate::matrix::{Api as _, As};
use crate::media;
use crate::state::{Chat, InCall, Origin, Reacted, Unsent};
use crate::{Error, Result};

/// What the journal calls the reactions and redactions of the agents put
/// again
const REACT_AGAIN: &str = "react again";

impl Bot {
    /// Sets the wakes `herdr-matrix wake` queued, then hands the prompts
    /// of the wakes that came and those `herdr-matrix prompt` queued to
    /// their agents, posts the files `herdr-matrix send` queued, puts
    /// the reactions `herdr-matrix react` queued, sets the statuses
    /// `herdr-matrix status` queued, and posts the polls
    /// `herdr-matrix poll` queued. Nothing is taken while herdr
    /// cannot list the agents. A prompt herdr failed to send, and a file
    /// the homeserver failed to take, is queued again; a reaction it failed
    /// to take is kept for the next take. While prompts wait for their agents, the
    /// prompts are taken once in `POLL_EVERY`. First, puts again the numbers
    /// of open choices the homeserver failed to take.
    ///
    /// # Errors
    /// When a queue directory cannot be read, or herdr cannot list the
    /// agents.
    pub fn local(&mut self) -> Result<()> {
        self.begin();
        self.put_numbers_again();
        let now = self.now();
        let take_prompts = self.waiting_prompts.is_empty()
            || self.prompts_taken.is_none_or(|at| due(now, at, POLL_EVERY));
        let inbox = self.deps.inbox.as_ref().filter(|_| take_prompts);
        let sandboxes = self.deps.agents.iter().filter_map(|s| s.sandbox.as_ref());
        let queues: Vec<&PathBuf> = [
            inbox,
            self.deps.uploads.as_ref(),
            self.deps.reactions.as_ref(),
        ]
        .into_iter()
        .flatten()
        .chain(sandboxes.flat_map(|s| std::iter::once(&s.uploads).chain(&s.reactions)))
        .collect();
        let failed = !self.failed_reactions.is_empty() || !self.failed_redactions.is_empty();
        let again = failed && !self.waits(REACT_AGAIN, RETRY_MAX);
        let kept = take_prompts && !self.unqueued.is_empty();
        if !again
            && !kept
            && !queues.into_iter().any(|dir| inbox::queued(dir))
            && !self.wakes_queued()
            && !self.wakes_due()
            && !self.statuses_queued()
            && !self.polls_queued()
        {
            return Ok(());
        }
        let agents = self.agents()?;
        self.take_wakes(&agents);
        self.fire_wakes(&agents);
        let reactions = self.queued_reactions();
        self.local_reactions(reactions, &agents, again);
        self.take_statuses(&agents);
        self.take_polls(&agents);
        let mut prompts = Vec::new();
        if take_prompts {
            if let Some(dir) = self.deps.inbox.clone() {
                prompts = inbox::take(&dir, &*self.deps.log)?;
            }
            prompts.splice(0..0, std::mem::take(&mut self.unqueued));
        }
        let mut uploads: Vec<(Upload, PathBuf, Option<String>)> = match self.deps.uploads.clone() {
            Some(dir) => inbox::take_uploads(&dir, self.now(), &*self.deps.log)?,
            None => Vec::new(),
        }
        .into_iter()
        .map(|(upload, data)| (upload, data, None))
        .collect();
        uploads.extend(self.confined_uploads());
        for (upload, data, cwd) in &uploads {
            let again = match cwd {
                Some(cwd) => self.confined_upload(upload, data, cwd, &agents),
                None => self.local_upload(upload, data, &agents),
            };
            if again {
                match inbox::requeue(upload, data) {
                    Ok(()) => continue,
                    Err(err) => self.log(&format!("error: {}: {err}", data.display())),
                }
            }
            if let Err(err) = files::remove(data) {
                self.log(&format!("error: {}: {err}", data.display()));
            }
        }
        if take_prompts {
            self.prompts_taken = Some(now);
            let waited = std::mem::take(&mut self.waiting_prompts);
            let mut taken = Vec::new();
            for prompt in &prompts {
                self.local_prompt(prompt, &agents, &waited, &mut taken);
            }
        }
        Ok(())
    }

    /// The files the confined agents queued, each with the working
    /// directory of its agent. A queue that cannot be read holds nothing.
    fn confined_uploads(&mut self) -> Vec<(Upload, PathBuf, Option<String>)> {
        let mut found = Vec::new();
        let confined: Vec<(String, Sandbox)> = self
            .deps
            .agents
            .iter()
            .filter_map(|s| Some((s.cwd.clone(), s.sandbox.clone()?)))
            .collect();
        for (cwd, sandbox) in confined {
            self.retry(
                &format!("uploads of {}", sandbox.id),
                Duration::ZERO,
                |bot| {
                    let taken = inbox::take_uploads(&sandbox.uploads, bot.now(), &*bot.deps.log)?;
                    found.extend(
                        taken
                            .into_iter()
                            .map(|(upload, data)| (upload, data, Some(cwd.clone()))),
                    );
                    Ok(())
                },
            );
        }
        found
    }

    /// Posts a file a confined agent queued, as the one agent working in
    /// `cwd`: the queue names the agent, never the entry. True when it is
    /// to be tried again.
    fn confined_upload(
        &mut self,
        upload: &Upload,
        data: &Path,
        cwd: &str,
        agents: &[Agent],
    ) -> bool {
        let a = match working_in(agents, cwd) {
            Ok(a) => a,
            Err(n) => {
                self.log(&format!(
                    "upload for \"{cwd}\" dropped: it matches {n} agents"
                ));
                return false;
            }
        };
        let upload = Upload {
            pane: a.pane_id.clone(),
            ..upload.clone()
        };
        self.local_upload(&upload, data, agents)
    }

    /// Posts a file an agent queued in its own chat, else in the main chat,
    /// or plays it in a call; one that fails is logged and said there. One
    /// the homeserver failed to take is tried `UPLOAD_TRIES` times,
    /// `UPLOAD_RETRY` apart, while it is not too old, and
    /// said when it is dropped. True when it is to be tried again.
    fn local_upload(&mut self, upload: &Upload, data: &Path, agents: &[Agent]) -> bool {
        let pane = upload.pane.as_str();
        let dropped = |why: &str| format!("upload for \"{pane}\" dropped: {why}");
        let failed = self.failed_uploads.shift_remove(data);
        let chat = self.state.own_chats.get(pane).cloned();
        let said = |err: &dyn fmt::Display| format!("Could not send {}: {err}", upload.name);
        if self.now() - upload.at > STALE.as_secs_f64() {
            let minutes = STALE.as_secs_f64() / 60.0;
            self.log(&dropped(&format!("older than {minutes:.0} minutes")));
            if let Some((err, ..)) = failed {
                self.notice(&said(&err), To::chat(chat.as_ref()).quiet());
            }
            return false;
        }
        if let Some(waiting) = failed.clone()
            && !super::due(self.now(), waiting.2, UPLOAD_RETRY)
        {
            self.failed_uploads.insert(data.to_owned(), waiting);
            return true;
        }
        if !agents.iter().any(|a| a.pane_id == pane) {
            self.log(&dropped("no agent works there"));
            return false;
        }
        if upload.play {
            self.play_upload(upload, data);
            return false;
        }
        match self.post_file(upload, data, chat.as_ref()) {
            Ok(len) => self.log(&format!("{pane} upload {len}")),
            Err(err) => {
                self.log(&format!("error: {pane} upload: {err}"));
                let tries = failed.map_or(0, |(_, tries, _)| tries) + 1;
                if err.transient() && tries < UPLOAD_TRIES {
                    let failed = (err.to_string(), tries, self.now());
                    self.failed_uploads.insert(data.to_owned(), failed);
                    return true;
                }
                self.notice(&said(&err), To::chat(chat.as_ref()).quiet());
            }
        }
        false
    }

    /// Uploads a queued file within the homeserver's limit, asked once per
    /// run, and posts it so that a reply to it reaches the agent; its size.
    fn post_file(&mut self, upload: &Upload, data: &Path, chat: Option<&Chat>) -> Result<u64> {
        let mut file = files::open_inside(data.parent().unwrap_or(data), data)?;
        let len = file.metadata()?.len();
        let limit = match self.upload_limit {
            Some(limit) => limit,
            None => *self
                .upload_limit
                .insert(self.matrix.upload_limit()?.unwrap_or(u64::MAX)),
        };
        if len > limit {
            return Err(Error::Refused(format!(
                "it is {}, and the homeserver takes {} at most",
                megabytes(len, true),
                megabytes(limit, false)
            )));
        }
        let mut head = Vec::new();
        (&mut file)
            .take(media::HEAD as u64)
            .read_to_end(&mut head)?;
        file.rewind()?;
        let kind = media::kind(&upload.name, &head);
        let url = self.matrix.upload(&mut file, len, kind.mimetype)?;
        let mut info = json!({"mimetype": kind.mimetype, "size": len});
        if let Some((w, h)) = kind.size {
            info["w"] = json!(w);
            info["h"] = json!(h);
        }
        let content = json!({"msgtype": kind.msgtype,
            "body": upload.caption.as_deref().unwrap_or(&upload.name),
            "filename": upload.name, "url": url, "info": info});
        let unsent = Unsent::File(upload.name.clone());
        let to = To::chat(chat).pane(&upload.pane).hold(&unsent);
        self.send_once(&url, |bot, txn| bot.send(&content, to, txn))?;
        Ok(len)
    }

    /// The reactions queued in the shared queue, and in the confined
    /// agents' own queues with the working directory of the agent. A queue
    /// that cannot be read holds nothing.
    fn queued_reactions(&mut self) -> Vec<(Reaction, Option<String>)> {
        let shared = self
            .deps
            .reactions
            .clone()
            .map(|dir| ("reactions".to_owned(), dir, None));
        let confined = self.deps.agents.iter().filter_map(|s| {
            let sandbox = s.sandbox.as_ref()?;
            let dir = sandbox.reactions.clone()?;
            Some((
                format!("reactions of {}", sandbox.id),
                dir,
                Some(s.cwd.clone()),
            ))
        });
        let queues: Vec<(String, PathBuf, Option<String>)> =
            shared.into_iter().chain(confined).collect();
        let mut found = Vec::new();
        for (label, dir, cwd) in queues {
            self.retry(&label, Duration::ZERO, |bot| {
                let taken = inbox::take_reactions(&dir, bot.now(), &*bot.deps.log)?;
                found.extend(taken.into_iter().map(|r| (r, cwd.clone())));
                Ok(())
            });
        }
        found
    }

    /// Puts, replaces or clears the reactions the agents queued; within one
    /// take, the last for a pane and a message wins. One that fails for a
    /// while is tried again, as `retry` tries a step again, until it is too
    /// old; those after it for the same message wait behind it. With
    /// `again`, first the redactions and the reactions the homeserver failed
    /// to take are tried again, in their order.
    fn local_reactions(
        &mut self,
        taken: Vec<(Reaction, Option<String>)>,
        agents: &[Agent],
        again: bool,
    ) {
        if again {
            self.retry(REACT_AGAIN, RETRY_MAX, Self::react_again);
        }
        let mut last: IndexMap<(String, String), Put> = IndexMap::new();
        for (reaction, cwd) in taken {
            if let Some(put) = self.reaction_put(reaction, cwd.as_deref(), agents) {
                let at = (put.pane.clone(), put.target.clone());
                last.shift_remove(&at);
                last.insert(at, put);
            }
        }
        for put in last.into_values() {
            let waits = self
                .failed_reactions
                .iter()
                .any(|p| p.pane == put.pane && p.target == put.target);
            if waits {
                self.failed_reactions.push(put);
            } else {
                // One that fails is kept and logged
                let _ = self.local_reaction(put);
            }
        }
    }

    /// Redacts and puts again what the homeserver failed to take, in order,
    /// but what is too old; the first failure.
    fn react_again(&mut self) -> Result<()> {
        let mut done = self.redact_again();
        let mut waiting: HashSet<(String, String)> = HashSet::new();
        for put in std::mem::take(&mut self.failed_reactions) {
            if self.stale_reaction(&put.pane, put.at) {
                self.forget_txn(&put);
                continue;
            }
            let at = (put.pane.clone(), put.target.clone());
            if waiting.contains(&at) {
                self.failed_reactions.push(put);
            } else if let Err(err) = self.local_reaction(put) {
                waiting.insert(at);
                done = done.and(Err(err));
            }
        }
        done
    }

    /// Puts, replaces or clears one reaction of an agent in the room of its
    /// message. The error when the homeserver failed to take it; it is kept
    /// for the next try.
    fn local_reaction(&mut self, put: Put) -> Result<()> {
        let chat = self.state.own_chats.get(&put.pane).cloned();
        let room = self.state.delivered_rooms.get(&put.target).cloned();
        let by = match (&room, chat.as_ref()) {
            (Some(room), _) if self.state.control.as_ref() == Some(room) => Some(As::Bot),
            (Some(room), Some(chat)) if chat.room == *room => Some(As::User(&chat.user)),
            _ => None,
        };
        let (Some(room), Some(by)) = (room, by) else {
            let pane = &put.pane;
            self.log(&format!(
                "reaction for \"{pane}\" dropped: the message is not in its chat"
            ));
            self.forget_txn(&put);
            return Ok(());
        };
        let Err(err) = self.put_reaction(&put, &room, by) else {
            return Ok(());
        };
        if !put.again || !err.transient() {
            self.log(&format!("error: {} react: {err}", put.pane));
        }
        if !err.transient() {
            return Ok(());
        }
        self.failed_reactions.push(Put { again: true, ..put });
        Err(err)
    }

    /// Redacts again the replaced reactions the homeserver failed to
    /// redact, until they are too old; the first failure.
    fn redact_again(&mut self) -> Result<()> {
        let mut done = Ok(());
        for unput in std::mem::take(&mut self.failed_redactions) {
            let label = format!("redact {}", unput.event);
            if self.stale_reaction(&unput.pane, unput.at) {
                self.txns.shift_remove(&label);
                continue;
            }
            let by = unput.user.as_deref().map_or(As::Bot, As::User);
            let redacted = self.send_once(&label, |bot, txn| {
                bot.matrix.redact(&unput.room, by, txn, &unput.event)
            });
            match redacted {
                Err(err) if err.transient() => {
                    self.failed_redactions.push(unput);
                    done = done.and(Err(err));
                }
                Err(err) => self.log(&format!("error: {} react: {err}", unput.pane)),
                Ok(()) => {}
            }
        }
        done
    }

    /// Forgets the transaction id of a reaction that is dropped, so that
    /// the same reaction later is a new one.
    fn forget_txn(&mut self, put: &Put) {
        let label = match &put.key {
            Some(key) => format!("react {} {key}", put.target),
            None => match self.state.reactions.get(&put.target) {
                Some(old) => format!("redact {}", old.event),
                None => return,
            },
        };
        self.txns.shift_remove(&label);
    }

    /// True, and logged, when a reaction of the agent in `pane` queued at
    /// `at` is too old to put.
    fn stale_reaction(&self, pane: &str, at: f64) -> bool {
        let stale = self.now() - at > STALE.as_secs_f64();
        if stale {
            let minutes = STALE.as_secs_f64() / 60.0;
            self.log(&format!(
                "reaction for \"{pane}\" dropped: older than {minutes:.0} minutes"
            ));
        }
        stale
    }

    /// A queued reaction as the agent's on a message of the owner that it
    /// got: the newest, else the newest whose text holds the words `to`.
    /// A confined agent's is the one agent's working in `cwd`, whatever the
    /// entry names. None, logged, when it cannot be put.
    fn reaction_put(&self, reaction: Reaction, cwd: Option<&str>, agents: &[Agent]) -> Option<Put> {
        let pane = match cwd.map(|cwd| (cwd, working_in(agents, cwd))) {
            None => reaction.pane,
            Some((_, Ok(a))) => a.pane_id.clone(),
            Some((cwd, Err(n))) => {
                self.log(&format!(
                    "reaction for \"{cwd}\" dropped: it matches {n} agents"
                ));
                return None;
            }
        };
        if self.stale_reaction(&pane, reaction.at) {
            return None;
        }
        let words = reaction.to.as_deref().map(plain_words);
        let target = self
            .state
            .delivered
            .iter()
            .rev()
            .filter(|(_, p)| **p == pane)
            .map(|(id, _)| id)
            .find(|id| {
                words.as_ref().is_none_or(|words| {
                    self.words
                        .get(*id)
                        .is_some_and(|text| text.contains(words.as_str()))
                })
            });
        let why = if !agents.iter().any(|a| a.pane_id == pane) {
            "no agent works there"
        } else if reaction.key.as_deref().is_some_and(|key| !emoji(key)) {
            "not an emoji"
        } else if let Some(target) = target {
            return Some(Put {
                target: target.clone(),
                pane,
                key: reaction.key,
                at: reaction.at,
                again: false,
            });
        } else if words.is_some() {
            "no message of the owner it got holds the words"
        } else {
            "no message of the owner it got"
        };
        self.log(&format!("reaction for \"{pane}\" dropped: {why}"));
        None
    }

    /// Puts the reaction of an agent on the owner's message in `room`, as
    /// `by`, in place of the one it put there before; or clears that one.
    /// A clear the homeserver refuses forgets the reaction. A replaced
    /// reaction is redacted also when the state cannot be saved; one the
    /// homeserver failed to redact is redacted again later.
    fn put_reaction(&mut self, put: &Put, room: &str, by: As) -> Result<()> {
        let old = self.state.reactions.get(&put.target).cloned();
        let Some(key) = &put.key else {
            let Some(old) = old else {
                return Ok(());
            };
            let label = format!("redact {}", old.event);
            let redacted = self.send_once(&label, |bot, txn| {
                bot.matrix.redact(room, by, txn, &old.event)
            });
            if redacted.as_ref().is_err_and(Error::transient) {
                return redacted;
            }
            self.state.reactions.shift_remove(&put.target);
            self.save()?;
            redacted?;
            self.log(&format!("{} react cleared", put.pane));
            return Ok(());
        };
        if old.as_ref().is_some_and(|old| old.key == *key) {
            return Ok(());
        }
        let label = format!("react {} {key}", put.target);
        let event = self.send_once(&label, |bot, txn| {
            bot.matrix.react(room, by, txn, &put.target, key)
        })?;
        let reacted = Reacted {
            key: key.clone(),
            event,
        };
        self.state.reactions.insert(put.target.clone(), reacted);
        while self.state.reactions.len() > SENT_MAX {
            self.state.reactions.shift_remove_index(0);
        }
        // The old reaction goes all the same: the new one is on the message
        if let Err(err) = self.save() {
            self.log(&format!("error: {err}"));
        }
        self.log(&format!("{} react {key}", put.pane));
        if let Some(old) = old {
            self.redact_reaction(&put.pane, put.at, room, by, old.event);
        }
        Ok(())
    }

    /// Redacts the reaction `event` that is no longer wanted, put for the
    /// agent in `pane`; one the homeserver failed to redact is kept for the
    /// next take, until it is too old after `at`.
    pub(in crate::bot) fn redact_reaction(
        &mut self,
        pane: &str,
        at: f64,
        room: &str,
        by: As,
        event: String,
    ) {
        let label = format!("redact {event}");
        let redacted = self.send_once(&label, |bot, txn| bot.matrix.redact(room, by, txn, &event));
        let Err(err) = redacted else {
            return;
        };
        self.log(&format!("error: {pane} react: {err}"));
        if !err.transient() {
            return;
        }
        let user = match by {
            As::Bot => None,
            As::User(user) => Some(user.to_owned()),
        };
        self.failed_redactions.push(Unput {
            pane: pane.to_owned(),
            room: room.to_owned(),
            user,
            event,
            at,
        });
    }

    /// Hands a prompt from the machine to its agent. While the agent works
    /// or waits on a choice, or the answer to a prompt from the chat is not
    /// posted yet, the prompt goes back to the queue, up to
    /// `STALE` after it was queued; `waited` holds those that went back in
    /// the take before. One with the agent and text of a prompt sent or
    /// put back before it in this take, kept in `taken`, is dropped.
    fn local_prompt(
        &mut self,
        prompt: &Prompt,
        agents: &[Agent],
        waited: &[Prompt],
        taken: &mut Vec<(String, String)>,
    ) {
        let to = prompt.cwd.as_deref().unwrap_or(&prompt.agent);
        let dropped = |why: String| format!("prompt for \"{to}\" dropped: {why}");
        let minutes = STALE.as_secs_f64() / 60.0;
        let stale = self.now() - prompt.at > STALE.as_secs_f64();
        let waits = waited.contains(prompt);
        if stale && !waits {
            self.log(&dropped(format!("older than {minutes:.0} minutes")));
            return;
        }
        let a = match addressee(prompt, agents) {
            Ok(a) => a,
            Err(n) => {
                self.log(&dropped(format!("it matches {n} agents")));
                return;
            }
        };
        let pane = a.pane_id.as_str();
        if stale {
            self.log(&format!(
                "{pane} prompt dropped: it was busy for {minutes:.0} minutes"
            ));
            return;
        }
        if taken
            .iter()
            .any(|(p, text)| p == pane && *text == prompt.text)
        {
            self.log(&format!("{pane} prompt dropped: the same prompt waits"));
            return;
        }
        // The held last message of a turn from the chat goes out first
        let busy = match a.status {
            Status::Blocked => Some("it waits on a choice"),
            Status::Working => Some("it works"),
            _ if self.state.pending.get(pane).is_some_and(|w| !w.local) => {
                Some("its turn is not posted yet")
            }
            _ => None,
        };
        if let Some(busy) = busy {
            self.requeue_prompt(prompt, pane, waits);
            taken.push((pane.to_owned(), prompt.text.clone()));
            self.waiting_prompts.push(prompt.clone());
            if !waits {
                self.log(&format!("{pane} prompt waits: {busy}"));
            }
            return;
        }
        let turn = self.turn(a);
        let chat = self.state.own_chats.get(pane).cloned();
        let slash = prompt.text.starts_with('/');
        let aloud = !slash && self.aloud(a, chat.as_ref());
        let text = if slash {
            prompt.text.clone()
        } else {
            format!("{}\n{}", if aloud { CALL } else { CHAT }, prompt.text)
        };
        let asked = self.now();
        if let Err(err) = herdr::prompt(self.deps.herdr.as_mut(), pane, &text) {
            self.log(&format!("error: {pane} prompt: {err}"));
            self.requeue_prompt(prompt, pane, true);
            return;
        }
        taken.push((pane.to_owned(), prompt.text.clone()));
        self.log(&format!("{pane} local {}", prompt.text.chars().count()));
        self.end_choice(pane);
        let origin = Origin {
            slash,
            own: chat.is_some(),
            ..Origin::default()
        };
        let record = self
            .record_heard(
                "machine",
                &prompt.text,
                None,
                Some(pane),
                chat.as_ref(),
                None,
            )
            .map(|turn| (turn, "machine"));
        let what = Expect {
            origin,
            local: true,
            call: if aloud { InCall::Aloud } else { InCall::No },
            record,
            ..Expect::default()
        };
        self.expect(pane, &turn, what);
        self.hook_typed(a, &text, asked);
    }

    /// Puts a prompt from the machine back in the queue; one that cannot
    /// go back waits in memory for the next take, logged unless it `waits`
    /// already.
    fn requeue_prompt(&mut self, prompt: &Prompt, pane: &str, waits: bool) {
        let Some(dir) = &self.deps.inbox else {
            return;
        };
        if let Err(err) = inbox::queue(dir, prompt) {
            if !waits {
                self.log(&format!("error: {pane} prompt: {err}"));
            }
            self.unqueued.push(prompt.clone());
        }
    }
}

/// The agent a prompt from the machine is for: the one its `cwd` names,
/// a trailing `/` aside, else the one its `agent` names; else how many
/// match.
fn addressee<'a>(prompt: &Prompt, agents: &'a [Agent]) -> std::result::Result<&'a Agent, usize> {
    match prompt.cwd.as_deref() {
        Some(dir) => working_in(agents, dir),
        None if prompt.agent.is_empty() => Err(agents.len()),
        None => herdr::find(agents, &prompt.agent),
    }
}

/// The one agent working in `dir`, a trailing `/` aside; else how many do.
pub(in crate::bot) fn working_in<'a>(
    agents: &'a [Agent],
    dir: &str,
) -> std::result::Result<&'a Agent, usize> {
    let matches: Vec<&Agent> = agents
        .iter()
        .filter(|a| a.cwd.as_deref().is_some_and(|cwd| same_dir(cwd, dir)))
        .collect();
    if let [a] = matches[..] {
        Ok(a)
    } else {
        Err(matches.len())
    }
}

/// Bytes in megabytes with one decimal, rounded up or down.
fn megabytes(bytes: u64, up: bool) -> String {
    let mb = 1 << 20;
    let tenths = (u128::from(bytes) * 10 + if up { mb - 1 } else { 0 }) / mb;
    format!("{}.{} MB", tenths / 10, tenths % 10)
}
