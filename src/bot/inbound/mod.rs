//! What the owner sends: messages, files, voice messages, edits, deletions,
//! reactions and votes, from the main chat or an agent's own chat.

mod deliver;
mod edits;
mod held;
mod helpers;
mod local;
mod notes;
mod reactions;
mod voice;
mod votes;

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::own_chats::Why;
use super::{Answered, Bot, Here, RETRY_MAX, SENT_MAX, STALE, To, due};
use crate::matrix::{Api as _, As, ENCRYPTED, Inbound, Media, SYNC_WAIT, Sync, SyncJob, What};
use crate::state::{Chat, Thread};
use crate::{Error, Result};
pub(super) use deliver::NO_AGENT_LINE;
use held::files_prompt;
use helpers::fold_edits;
pub(super) use local::working_in;

/// What a message from the chat became for its agent, or what a note of
/// the owner tells it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Prompt,
    Voice,
    /// What the owner said in a call
    Call,
    File,
    Key,
    Answer,
    Correction,
    Deletion,
    Reaction,
    Unreaction,
    /// The owner's vote in a poll of the agent
    Vote,
}

impl Delivery {
    /// What the owner is told a held note of this kind is; none for a
    /// deletion, which is held silently.
    fn held(self) -> Option<&'static str> {
        match self {
            Self::Correction => Some("your correction"),
            Self::Reaction => Some("your reaction"),
            Self::Unreaction => Some("the removal of your reaction"),
            Self::Vote => Some("your vote"),
            _ => None,
        }
    }
}

impl fmt::Display for Delivery {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Prompt => "prompt",
            Self::Voice => "voice",
            Self::Call => "call",
            Self::File => "file",
            Self::Key => "key",
            Self::Answer => "answer",
            Self::Correction => "correction",
            Self::Deletion => "deletion",
            Self::Reaction => "reacted",
            Self::Unreaction => "unreacted",
            Self::Vote => "voted",
        })
    }
}

/// How long a chat that said it cannot read encrypted messages stays quiet
/// about it
const ENCRYPTED_AGAIN: Duration = Duration::from_mins(10);
/// Pages of a sync gap read at most
const GAP_PAGES: usize = 10;
/// What a chat says when a sync gap could not be read in full
const GAP_LOST: &str = "Some of your messages did not reach me. Send them again.";

/// A reaction of an agent on its way: its pane, the owner's event, the key
/// or none to clear it, when it was queued, and whether the homeserver
/// failed to take it.
pub(super) struct Put {
    pane: String,
    target: String,
    key: Option<String>,
    at: f64,
    again: bool,
}

/// A reaction of an agent that a new one replaced and that the homeserver
/// failed to redact: its pane, its room, the user that put it or none for
/// the bot, its event, and when the new one was queued.
pub(super) struct Unput {
    pane: String,
    room: String,
    user: Option<String>,
    event: String,
    at: f64,
}

/// A reaction of the owner that reached an agent: its pane, the key, the
/// event it is on, and whether it picked an option of a choice.
pub(super) struct OwnerReaction {
    pane: String,
    key: String,
    target: String,
    picked: bool,
}

/// A note for an agent that waits on a choice, held until it no longer
/// waits: its pane, the agent's name, its kind and text, the chat it came
/// from, when it came, and what follows once it reached the agent.
pub(super) struct HeldNote {
    pane: String,
    name: String,
    kind: Delivery,
    text: String,
    chat: Option<Chat>,
    at: f64,
    then: Then,
}

/// What follows a note that reached its agent.
enum Then {
    Nothing,
    /// The agent got the owner's event `id` with this text
    Remember(String, String),
    Reacted(Option<String>, OwnerReaction),
    /// The note of the owner's vote in the poll of this event
    EndPoll(String),
}

/// Who files from the chat are for: the agent in a pane, from the main chat
/// or from its own chat.
#[derive(Clone, PartialEq, Eq)]
enum Holder {
    Main(String),
    Own(String),
}

impl Holder {
    /// The pane whose own chat they came from; none for the main chat.
    fn own_pane(&self) -> Option<&str> {
        match self {
            Self::Main(_) => None,
            Self::Own(pane) => Some(pane),
        }
    }
}

/// The files of one message from the chat that wait, or a text that goes
/// with such files: its event, its paths, and its captions or text.
struct Part {
    id: Option<String>,
    paths: Vec<PathBuf>,
    captions: Vec<String>,
}

impl Part {
    /// What the agent gets of it.
    fn text(&self) -> String {
        if self.paths.is_empty() {
            self.captions.join("\n\n")
        } else {
            files_prompt(&self.captions, &self.paths)
        }
    }
}

/// Files from the chat that wait for more for one agent, the thread of the
/// last, and when the last came.
pub(super) struct Held {
    to: Holder,
    parts: Vec<Part>,
    thread: Option<Thread>,
    at: f64,
}

/// A message of the main chat that found no agent: a file, the files of a
/// gallery, or a text and what kind it is.
#[derive(Clone)]
enum Unsent {
    File(Media),
    Gallery {
        caption: Option<String>,
        items: Vec<Media>,
        unread: usize,
    },
    Text(String, Delivery),
}

/// The messages of the main chat that found no agent, kept together, each
/// with its event, and when the last came.
pub(super) struct Kept {
    items: Vec<(Option<String>, Unsent)>,
    pub(super) at: f64,
}

impl Kept {
    /// The texts as one, and the kind of the last.
    fn text(&self) -> Option<(String, Delivery)> {
        let texts: Vec<(&str, Delivery)> = self
            .items
            .iter()
            .filter_map(|(_, item)| match item {
                Unsent::Text(text, kind) => Some((text.as_str(), *kind)),
                Unsent::File(_) | Unsent::Gallery { .. } => None,
            })
            .collect();
        let (_, kind) = texts.last()?;
        let texts: Vec<&str> = texts.iter().map(|(text, _)| *text).collect();
        Some((texts.join("\n\n"), *kind))
    }
}

/// A message of the owner on its way to an agent: the events it carries,
/// each with its own text; what kind it is; the quote of the message it
/// replies to; its turn in the record; and what the owner said in a call
/// that the chat did not show.
#[derive(Clone, Copy)]
struct Message<'a> {
    events: &'a [(String, String)],
    text: &'a str,
    kind: Delivery,
    chat: Option<&'a Chat>,
    quote: Option<&'a str>,
    record: Option<&'a str>,
    unshown: Option<&'a str>,
}

/// How a text of the owner came: its kind, its turn in the record, and
/// what the chat did not show of what he said in a call.
#[derive(Clone, Copy)]
struct How<'a> {
    kind: Delivery,
    record: Option<&'a str>,
    unshown: Option<&'a str>,
}

impl How<'_> {
    fn of(kind: Delivery) -> Self {
        Self {
            kind,
            record: None,
            unshown: None,
        }
    }
}

impl Bot {
    /// New messages in the chat, then in each agent's own chat; an agent's
    /// own chat user sees only its own room. The first sync of a chat skips
    /// history. It handles the syncs that came on the sync threads, in
    /// that order, and starts the next of each user. The outbox and the
    /// calls are kept up after it, whether it failed or not.
    ///
    /// # Errors
    /// When Matrix or herdr fails.
    pub fn sync(&mut self) -> Result<()> {
        self.begin();
        let synced = self.sync_chats();
        self.release_held();
        self.start_syncs();
        self.lap("inbound");
        self.keep_calls();
        self.lap("call");
        synced
    }

    /// The sync of `user`, none for the bot, from `since` that came, if one
    /// did; it starts one when none runs. One from another `since` is
    /// dropped: its user's batch moved on, or was not saved.
    fn synced(&mut self, user: Option<&str>, since: Option<&str>) -> Option<Result<Sync>> {
        self.syncs.start(SyncJob {
            user: user.map(str::to_owned),
            since: since.map(str::to_owned),
            wait: SYNC_WAIT,
        });
        match self.syncs.take(user)? {
            (job, synced) if job.since.as_deref() == since => Some(synced),
            _ => None,
        }
    }

    /// Starts the next sync of the bot and of each own chat's user that
    /// does not wait after a failure, on the sync threads; those of users
    /// whose own chat ended go.
    fn start_syncs(&mut self) {
        let chats = self.state.own_chats.values();
        let users: Vec<Option<String>> = std::iter::once(None)
            .chain(chats.map(|chat| Some(chat.user.clone())))
            .collect();
        let jobs: Vec<SyncJob> = std::iter::once((None, self.state.since.clone()))
            .chain(
                self.state
                    .own_chats
                    .values()
                    .filter(|chat| !self.waits(&format!("sync {}", chat.user), RETRY_MAX))
                    .map(|chat| (Some(chat.user.clone()), chat.since.clone())),
            )
            .map(|(user, since)| SyncJob {
                user,
                since,
                wait: SYNC_WAIT,
            })
            .collect();
        self.syncs.keep_only(&users);
        for job in jobs {
            self.syncs.start(job);
        }
    }

    fn sync_chats(&mut self) -> Result<()> {
        let first = self.state.since.is_none();
        let since = self.state.since.clone();
        let synced = self.synced(None, since.as_deref());
        self.lap("sync");
        let Some(synced) = synced else {
            return self.sync_own_chats();
        };
        // The thread's failure may be as old as the wait after the last
        // failure: when the homeserver answers now, the next sync on the
        // thread brings what it has, as one that did not come yet. A sync
        // that fails after it answered fails the tick. The homeserver is
        // asked once per failed tick, on the main thread: the answer that
        // dropped a failure holds for the next one
        let mut resp = match synced {
            Ok(resp) => {
                self.homeserver_answered = Answered::No;
                resp
            }
            Err(err) => {
                let held = self.homeserver_answered == Answered::Dropped;
                match (held || self.matrix.answers(), self.homeserver_answered) {
                    (true, Answered::No) => {
                        self.homeserver_answered = Answered::Dropped;
                        self.log(&format!("sync: dropped an old failure: {err}"));
                        return self.sync_own_chats();
                    }
                    (answers, _) => {
                        self.homeserver_answered =
                            if answers { Answered::Yes } else { Answered::No };
                        return Err(err);
                    }
                }
            }
        };
        let cut = match (self.state.control.clone(), self.state.since.clone()) {
            (Some(room), Some(since)) => self.fill_gap(&mut resp, &room, As::Bot, &since),
            _ => false,
        };
        let moved = !first && self.guard(&resp)?;
        let todo = match &self.state.control {
            Some(room) if !first && !moved => resp.inbound(room, &self.deps.owner),
            _ => Vec::new(),
        };
        let seen = match self.state.control.clone() {
            Some(room) if !moved => self.note_seen(&resp, &room, true),
            _ => false,
        };
        let old = self.state.since.replace(resp.next_batch.clone());
        // Saved before acting, so a crash cannot prompt an agent twice;
        // unsaved, the batch comes again
        if (first || seen || resp.has_invites() || !todo.is_empty())
            && let Err(err) = self.save()
        {
            self.state.since = old;
            return Err(err);
        }
        let me = self.me()?;
        self.accept_invites(&resp.invites_from(&self.deps.owner, &me));
        if cut && !moved {
            self.notice(GAP_LOST, To::default());
        }
        self.act(&todo, None);
        if !moved && self.state.control.is_some() {
            self.calls(&resp, None)?;
        }
        self.sync_own_chats()
    }

    /// New messages in each agent's own chat, as `sync` says. A user whose
    /// sync failed waits as `retry` waits.
    fn sync_own_chats(&mut self) -> Result<()> {
        let panes: Vec<String> = self.state.own_chats.keys().cloned().collect();
        for pane in panes {
            let Some(chat) = self.state.own_chats.get(&pane).cloned() else {
                continue;
            };
            let fresh = chat.since.is_none();
            let label = format!("sync {}", chat.user);
            if self.waits(&label, RETRY_MAX) {
                continue;
            }
            let at = self.now();
            let synced = self.synced(Some(&chat.user), chat.since.as_deref());
            let mut resp = match synced {
                None => continue,
                Some(Err(err)) => {
                    self.record(&label, at, Err(err));
                    continue;
                }
                Some(Ok(resp)) => {
                    self.record(&label, at, Ok(()));
                    resp
                }
            };
            let cut = chat.since.as_deref().is_some_and(|since| {
                self.fill_gap(&mut resp, &chat.room, As::User(&chat.user), since)
            });
            if resp.strangers(&chat.room, &[&self.deps.owner, &chat.user]) {
                self.end_chat(&pane, Why::Stranger)?;
                continue;
            }
            let todo = if fresh {
                Vec::new()
            } else {
                resp.inbound(&chat.room, &self.deps.owner)
            };
            let seen = self.note_seen(&resp, &chat.room, false);
            if let Some(chat) = self.state.own_chats.get_mut(&pane) {
                chat.since = Some(resp.next_batch.clone());
            }
            if (fresh || seen || !todo.is_empty())
                && let Err(err) = self.save()
            {
                if let Some(saved) = self.state.own_chats.get_mut(&pane) {
                    saved.since = chat.since;
                }
                return Err(err);
            }
            if cut {
                self.notice(GAP_LOST, To::chat(Some(&chat)));
            }
            self.act(&todo, Some(&pane));
            self.calls(&resp, Some(&pane))?;
        }
        Ok(())
    }

    /// Puts the events of `room` the sync `resp` left out, since `since`,
    /// before its timeline, back to an event of the owner the bot handled
    /// there in this run. True when the gap could not be read in full.
    fn fill_gap(&mut self, resp: &mut Sync, room: &str, by: As, since: &str) -> bool {
        let mut why = None;
        if let Some(mut from) = resp.gap(room).map(str::to_owned) {
            let handled = self.handled.get(room);
            let handled = |ev: &Value| {
                ev.get("event_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| handled.is_some_and(|ids| ids.contains(id)))
            };
            let mut older = Vec::new();
            why = 'read: {
                for _ in 0..GAP_PAGES {
                    let (mut page, end) =
                        match self.matrix.messages(room, by, Some(&from), Some(since)) {
                            Ok(read) => read,
                            Err(err) => break 'read Some(err.to_string()),
                        };
                    let seen = page.iter().position(handled);
                    if let Some(at) = seen {
                        page.truncate(at);
                    }
                    older.extend(page);
                    match end {
                        Some(end) if seen.is_none() => from = end,
                        _ => break 'read None,
                    }
                }
                Some(format!("more than {GAP_PAGES} pages"))
            };
            older.reverse();
            resp.fill(room, older);
        }
        if let Some(why) = &why {
            self.log(&format!("error: gap in {room}: {why}"));
        }
        why.is_some()
    }

    /// Handles the owner's messages from the chat, or from the own chat of
    /// the agent in `pane`. The answers to each go to its thread; those to a
    /// reaction go to the thread of the message it is on.
    fn act(&mut self, todo: &[Inbound], pane: Option<&str>) {
        let chat = pane.and_then(|p| self.state.own_chats.get(p)).cloned();
        let chat = chat.as_ref();
        let room = chat.map_or_else(|| self.state.control.clone(), |c| Some(c.room.clone()));
        if let Some(room) = room {
            let handled = self.handled.entry(room).or_default();
            handled.extend(todo.iter().filter_map(|ev| ev.id.clone()));
            while handled.len() > SENT_MAX {
                handled.shift_remove_index(0);
            }
        }
        // What the owner wrote before a long outage may no longer hold
        let now = self.now();
        let mut fresh: Vec<Inbound> = todo
            .iter()
            .filter(|ev| now - ev.ts <= STALE.as_secs_f64())
            .cloned()
            .collect();
        if fresh.len() < todo.len() {
            let stale = todo.len() - fresh.len();
            self.notice(
                &format!(
                    "Skipped {stale} message{} older than {:.0} minutes. Send again what still holds.",
                    if stale > 1 { "s" } else { "" },
                    STALE.as_secs_f64() / 60.0
                ),
                To::chat(chat),
            );
        }
        fold_edits(&mut fresh);
        for ev in &fresh {
            if let Some(pane) = pane
                && !self.state.own_chats.contains_key(pane)
            {
                return;
            }
            if !matches!(
                ev.what,
                What::File(_) | What::Files { .. } | What::Redaction { .. }
            ) {
                self.hand_over(|held| held.to.own_pane() == pane);
            }
            self.here = Here::of(match &ev.what {
                What::Reaction { target, .. } => {
                    target.as_ref().and_then(|t| self.threads.get(t)).cloned()
                }
                _ => ev.thread.as_ref().map(|root| Thread {
                    root: root.clone(),
                    reply: ev.id.clone().unwrap_or_else(|| root.clone()),
                }),
            });
            let done = match &ev.what {
                What::Reaction { key, target } => {
                    self.react(key, target.as_deref(), ev.id.as_deref(), pane)
                }
                What::Edit { target, text } => self.edit(target, text, pane),
                What::Redaction { target } => self.redact(target, pane),
                What::Vote { poll, answers } => self.vote(poll, answers, pane),
                What::Unread(kind) => {
                    self.log_unread(ev, pane);
                    self.unread(kind, pane)
                }
                What::Unanswered => {
                    self.log_unread(ev, pane);
                    Ok(())
                }
                _ => self.handle(ev, pane),
            };
            if let Err(err) = done {
                let verb = match ev.what {
                    What::Text(_) => "deliver the message",
                    What::File(_) => "take the file",
                    What::Files { .. } => "take the files",
                    What::Voice(_) => "hear the voice message",
                    What::Reaction { .. } => "answer with the reaction",
                    What::Edit { .. } => "pass on the edit",
                    What::Redaction { .. } => "pass on the deletion",
                    What::Vote { .. } => "take the vote",
                    What::Unread(_) | What::Unanswered => "answer the message",
                };
                self.failed(verb, &err, To::chat(chat));
            }
            self.here = Here::Turn;
        }
    }

    /// Logs a failure, and says it in the chat with what to do about it.
    pub(super) fn failed(&mut self, verb: &str, err: &Error, to: To) {
        self.log(&format!("error: {err}"));
        self.notice(&failure(verb, err), to);
    }

    /// Logs an event of the owner in the chat of `own_pane` that the bot
    /// cannot read, by its kind only.
    fn log_unread(&self, ev: &Inbound, own_pane: Option<&str>) {
        match own_pane {
            Some(pane) => self.log(&format!("{pane} unread {}", ev.kind)),
            None => self.log(&format!("unread {}", ev.kind)),
        }
    }

    /// A message about the batch being handled; one that fails is logged,
    /// so the rest of the batch is still handled.
    pub(super) fn notice(&mut self, text: &str, to: To) {
        if let Err(err) = self.say(text, to) {
            self.log(&format!("error: notice: {err}"));
        }
    }

    /// Says that the bot cannot read a kind of message; for an encrypted
    /// one, once in `ENCRYPTED_AGAIN` in each chat, since each message of an
    /// encrypted room is one.
    fn unread(&mut self, kind: &str, own_pane: Option<&str>) -> Result<()> {
        let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
        let to = To::chat(chat.as_ref());
        if kind != ENCRYPTED {
            let send = if self.deps.transcribe.is_some() {
                "text, a file or a voice message"
            } else {
                "text or a file"
            };
            let said = format!("I cannot read {kind}. Send {send}.");
            self.say(&said, to)?;
            return Ok(());
        }
        let (room, _) = self.room(chat.as_ref())?;
        let now = self.now();
        if self
            .encrypted_said
            .get(&room)
            .is_some_and(|at| !due(now, *at, ENCRYPTED_AGAIN))
        {
            return Ok(());
        }
        self.encrypted_said.insert(room, now);
        let said = "I cannot read encrypted messages. Use a room without encryption.";
        self.say(said, to)?;
        Ok(())
    }
}

/// How the chat says that the bot could not `verb`, with what to do about
/// it.
pub(in crate::bot) fn failure(verb: &str, err: &Error) -> String {
    match err.hint() {
        Some(hint) => format!("Could not {verb}: {err}. {hint}"),
        None => format!("Could not {verb}: {err}"),
    }
}
