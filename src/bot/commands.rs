//! The owner's `!` commands.

use std::fs;
use std::path::{Path, PathBuf};

use super::choice::Shown;
use super::inbound::NO_AGENT_LINE;
use super::own_chats::Why;
use super::poll::{Expect, Reached};
use super::{
    AgentSettings, Bot, FOLLOW_UP, Post, SCREEN_LINES, SCREEN_MAX, Started, Starting, To, due,
    herdr_failed, not_running, same_dir,
};
use crate::Result;
use crate::commands::{Calls, Cmd, Place, Setup, command, help, helps, instead, own_help, suggest};
use crate::files;
use crate::herdr::{self, Agent, Status};
use crate::kind::Turn;
use crate::matrix::Inbound;
use crate::render::render;
use crate::state::{Away, Chat, Listen, Origin, Speaking};

/// Folders `!new` lists at most
const FOLDERS_SHOWN: usize = 20;

impl Bot {
    /// Runs a command where the command table allows it; what a call says
    /// of it, for one that can be spoken.
    pub(super) fn command(
        &mut self,
        word: &str,
        rest: &str,
        agents: &[Agent],
        ev: &Inbound,
        own_pane: Option<&str>,
        mine: Option<&Agent>,
    ) -> Result<Option<String>> {
        let chat = own_pane.and_then(|c| self.state.own_chats.get(c)).cloned();
        let chat = chat.as_ref();
        let to = To::chat(chat).quiet();
        let place = if own_pane.is_some() {
            Place::Own
        } else {
            Place::Main
        };
        let Some(entry) = command(&word[1..]) else {
            let near = suggest(&word[1..], place, self.setup());
            let said = match (instead(&word[1..], place), near) {
                (Some(use_instead), _) => format!("{word} is not a command: {use_instead}"),
                (None, Some(near)) => format!("Unknown command {word}. Did you mean !{near}?"),
                (None, None) => format!("Unknown command {word}. !help lists the commands."),
            };
            self.say(&said, to)?;
            return Ok(None);
        };
        if entry.help(place).is_none() {
            self.log(word);
            self.say(&format!("{word} works in the main chat only."), to)?;
            return Ok(Some("That works in the main chat only.".into()));
        }
        let a = if entry.cmd.acts() {
            if let Some(own_pane) = own_pane.filter(|_| mine.is_none()) {
                let name = self.chat_agent_name(own_pane);
                self.say(&not_running(name.as_deref()), to)?;
                return Ok(Some(NO_AGENT_LINE[1].into()));
            }
            let Some(a) = mine.map_or_else(|| self.target(ev, agents, None), |a| Ok(Some(a)))?
            else {
                return Ok(Some(self.no_agent_line().into()));
            };
            self.log(&format!("{} {word}", a.pane_id));
            Some(a)
        } else {
            self.log(word);
            None
        };
        let agent = || a.expect("an acting command has its agent");
        let replied = self.replied(ev);
        let replied = replied.as_deref();
        let said = match entry.cmd {
            Cmd::Agents => {
                let listing = self.listing(agents);
                self.numbered = agents.iter().map(|a| a.pane_id.clone()).collect();
                let modes = self.modes();
                self.say("Agents:", to.screen(&listing).after(Some(&modes)))?;
                "The agents are in the chat.".into()
            }
            Cmd::Attach => match self.attach(rest, agents, replied)? {
                Some(name) => format!("Attached to {name}."),
                None => "Which agent? The list is in the chat.".into(),
            },
            Cmd::New => return self.new_agent(rest, agents).map(|()| None),
            Cmd::Chat => return self.open_chat(rest, agents, replied).map(|()| None),
            Cmd::Leave => {
                return self
                    .leave(rest, agents, chat, own_pane, replied)
                    .map(|()| None);
            }
            Cmd::Last => self.last(agent(), to)?,
            Cmd::Screen => {
                self.screen(agent(), rest, to)?;
                "The screen is in the chat.".into()
            }
            Cmd::Stop => self.stop(agent(), to)?.into(),
            Cmd::Exit => return self.exit(agent(), rest, chat, own_pane).map(|()| None),
            Cmd::Away => match rest.to_lowercase().as_str() {
                "" | "on" => self.set_away(Away::On, to)?,
                "off" => self.set_away(Away::Off, to)?,
                _ => {
                    let now = if self.away() { "on" } else { "off" };
                    let said = format!(
                        "Away is {now}. !away turns it on, !here or !away off turns it off."
                    );
                    self.say(&said, to)?;
                    return Ok(None);
                }
            },
            Cmd::Here => self.set_away(Away::Off, to)?,
            Cmd::Speak => return self.set_speaking(rest, to).map(|()| None),
            Cmd::Transcript => return self.set_transcript(rest, to).map(|()| None),
            Cmd::Listen => return self.set_listen(rest, chat, to),
            Cmd::Help => {
                self.help(place, mine, to)?;
                "The commands are in the chat.".into()
            }
        };
        Ok(Some(said))
    }

    /// Turns away on or off; the main chat's name shows it. What a call
    /// says of it.
    fn set_away(&mut self, away: Away, to: To) -> Result<String> {
        self.state.away = away;
        self.save()?;
        self.nick();
        let said = match away {
            Away::On => {
                "Away is on: every agent that stops or asks posts here. !here turns it off."
            }
            Away::Off => "Away is off: only answers to what you send from here come here.",
        };
        self.say(said, to)?;
        Ok(match away {
            Away::On => "Away is on.",
            Away::Off => "Away is off.",
        }
        .into())
    }

    /// What is set up of what some commands need.
    pub(super) fn setup(&self) -> Setup {
        Setup {
            transcribe: self.deps.transcribe.is_some(),
            speak: self.deps.speak.is_some(),
            calls: match &self.deps.calls {
                None => Calls::Off,
                Some(calls) if calls.keyword_model.is_some() => Calls::Keyword,
                Some(_) => Calls::On,
            },
        }
    }

    /// The modes, as one line: away, and spoken answers and transcripts
    /// where they are set up.
    fn modes(&self) -> String {
        let on = |on: bool| if on { "on" } else { "off" };
        let mut modes = vec![format!("Away {}", on(self.away()))];
        if self.deps.speak.is_some() {
            let speaking = match self.state.speaking {
                Speaking::On => "on",
                Speaking::Off => "off",
                Speaking::Voice => "voice",
            };
            modes.push(format!("speak {speaking}"));
        }
        if self.deps.transcribe.is_some() {
            modes.push(format!("transcript {}", on(self.state.transcript)));
        }
        if self.setup().keywords() {
            let listen = match self.call_mode() {
                Listen::Open => "open",
                Listen::Keyword => "keyword",
            };
            modes.push(format!("listen {listen}"));
        }
        modes.join(" · ")
    }

    /// Sets which answers are spoken; anything but `on`, `off` or `voice`
    /// says which are.
    fn set_speaking(&mut self, rest: &str, to: To) -> Result<()> {
        if self.deps.speak.is_none() {
            self.say("Spoken answers are not set up: set speak.enable.", to)?;
            return Ok(());
        }
        let (speaking, said) = match rest.to_lowercase().as_str() {
            "on" => (
                Speaking::On,
                "Spoken answers are on: in every chat, the answer to each message you send is spoken too.",
            ),
            "off" => (
                Speaking::Off,
                "Spoken answers are off: in every chat, no answer is spoken.",
            ),
            "voice" => (
                Speaking::Voice,
                "Spoken answers are on for voice messages: in every chat, the answer to a voice message is spoken too.",
            ),
            _ => {
                let now = match self.state.speaking {
                    Speaking::On => "on",
                    Speaking::Off => "off",
                    Speaking::Voice => "on for voice messages",
                };
                let said = format!(
                    "Spoken answers are {now}. !speak on speaks the answer to each message, \
                     !speak voice only to a voice message, !speak off none."
                );
                self.say(&said, to)?;
                return Ok(());
            }
        };
        self.state.speaking = speaking;
        self.save()?;
        let mut said = said.to_owned();
        if speaking != Speaking::Off && !(self.deps.speak_ready)() {
            said.push_str("\nThe voice is not ready yet; it may still start or download.");
        }
        self.say(&said, to)?;
        Ok(())
    }

    /// Shows the text of each voice message, or only of one that became a
    /// key or a command, and in a call also what the owner says and the
    /// answer; anything but `on` or `off` says which.
    fn set_transcript(&mut self, rest: &str, to: To) -> Result<()> {
        if self.deps.transcribe.is_none() {
            self.say("Voice messages are not set up: set transcribe.enable.", to)?;
            return Ok(());
        }
        let calls = self.deps.calls.is_some();
        let (transcript, said, in_call) = match rest.to_lowercase().as_str() {
            "on" => (
                true,
                "Transcripts are on: in every chat, the text of each voice message shows as a reply to it.",
                " In a call, what you say and the answer show too.",
            ),
            "off" => (
                false,
                "Transcripts are off: in every chat, the text of a voice message shows only when it became a key or a command.",
                " In a call, what you say shows only then too, and of the answer only what the call does not say.",
            ),
            _ => {
                let now = if self.state.transcript { "on" } else { "off" };
                let in_call = if calls {
                    " In a call, !transcript on also shows what you say and the answer."
                } else {
                    ""
                };
                let said = format!(
                    "Transcripts are {now}. !transcript on shows the text of each voice message, \
                     !transcript off only of one that became a key or a command.{in_call}"
                );
                self.say(&said, to)?;
                return Ok(());
            }
        };
        let in_call = if calls { in_call } else { "" };
        self.state.transcript = transcript;
        self.save()?;
        self.say(&format!("{said}{in_call}"), to)?;
        Ok(())
    }

    /// Posts the last message of `a`; that message.
    fn last(&mut self, a: &Agent, to: To) -> Result<String> {
        let turn = self.turn(a);
        let said = turn
            .messages
            .last()
            .map_or("Nothing said yet.", |(_, t)| t.as_str());
        self.say(said, to.pane(&a.pane_id))?;
        Ok(said.to_owned())
    }

    fn screen(&mut self, a: &Agent, rest: &str, to: To) -> Result<()> {
        let lines = if rest.is_empty() {
            SCREEN_LINES
        } else if rest.chars().all(|c| c.is_ascii_digit()) {
            rest.parse::<u64>()
                .map_or(SCREEN_MAX, |n| n.clamp(1, SCREEN_MAX))
        } else {
            let said = format!("!screen takes a number of lines, up to {SCREEN_MAX}.");
            self.say(&said, to)?;
            return Ok(());
        };
        let screen = self.read(&a.pane_id, lines)?;
        self.say(
            &format!("**{}** screen", a.name),
            to.screen(&screen).pane(&a.pane_id),
        )?;
        Ok(())
    }

    /// Interrupts `a`; what a call says of it.
    fn stop(&mut self, a: &Agent, to: To) -> Result<&'static str> {
        let to = to.pane(&a.pane_id);
        if a.status != Status::Working && !self.on_its_screen(a) {
            let (said, line) = if a.status == Status::Blocked {
                (
                    format!(
                        "**{}** is not working; it waits on a choice. Answer esc to cancel it.",
                        a.name
                    ),
                    "It waits on a choice. Say cancel to cancel it.",
                )
            } else {
                (
                    format!("**{}** is not working; nothing to stop.", a.name),
                    "Nothing to stop.",
                )
            };
            self.say(&said, to)?;
            return Ok(line);
        }
        let sent = herdr::send_keys(self.deps.herdr.as_mut(), &a.pane_id, "esc");
        if self.leave_screen(&a.pane_id) {
            self.save()?;
        }
        self.done(&a.pane_id)?;
        Ok(match sent {
            Ok(()) => {
                self.say(&format!("Interrupted **{}**.", a.name), to)?;
                "Stopped."
            }
            Err(crate::Error::Herdr(out)) => {
                self.say(&herdr_failed("stop", &a.name, &out), to)?;
                "I could not stop it."
            }
            Err(err) => return Err(err),
        })
    }

    fn help(&mut self, place: Place, a: Option<&Agent>, to: To) -> Result<()> {
        let setup = self.setup();
        let text = match place {
            Place::Own => own_help(a.map_or("", |a| a.name.as_str()), setup),
            Place::Main => help(setup),
        };
        let said = format!("{}\n\n{}\n\n{text}", helps(place, setup), self.modes());
        self.say(&said, to)?;
        Ok(())
    }

    /// Attaches the agent that `rest` names, or the one `replied` to; its
    /// name, or none when the chat asks which.
    fn attach(
        &mut self,
        rest: &str,
        agents: &[Agent],
        replied: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(a) = self.pick(rest, agents, "Attach to which", replied)? else {
            return Ok(None);
        };
        self.attach_to(a)?;
        let turn = self.turn(a);
        let mut said = turn.messages.last().map(|(_, t)| t.clone());
        let asks = turn
            .question
            .as_ref()
            .filter(|q| a.status == Status::Blocked && !q.list.is_empty());
        if let Some(q) = asks {
            said = Some(render(&q.list));
        }
        let note = match &a.status {
            Status::Blocked => "attached; it waits on you.".to_owned(),
            Status::Other(_) => "attached.".to_owned(),
            known => format!("attached; it is {known}."),
        };
        let owner = self.deps.owner.clone();
        let how = Post::new(&[], None).text(said.as_deref()).no_screen();
        let how = if asks.is_some() {
            how.mention(&owner)
        } else {
            how.quiet()
        };
        let events = self.post(a, &note, how)?;
        if let Some(q) = asks {
            self.show_choice(&a.pane_id, events, &Shown::Question(q.clone()), None)?;
        }
        self.send_kept(a, agents)?;
        Ok(Some(a.name.clone()))
    }

    /// Quits an agent and closes its pane; asks first, and acts only on
    /// `now` for the agent it asked about lately.
    fn exit(
        &mut self,
        a: &Agent,
        rest: &str,
        chat: Option<&Chat>,
        own_pane: Option<&str>,
    ) -> Result<()> {
        let pane = a.pane_id.as_str();
        let to = To::chat(chat).pane(pane).quiet();
        let now = self.now();
        let confirmed = rest.to_lowercase() == "now"
            && self
                .exit_asked
                .as_ref()
                .is_some_and(|(asked, at)| asked == pane && !due(now, *at, FOLLOW_UP));
        if !confirmed {
            self.exit_asked = Some((pane.to_owned(), now));
            let said = format!("Send !exit now to quit **{}** and close its pane.", a.name);
            self.say(&said, to)?;
            return Ok(());
        }
        match herdr::close_pane(self.deps.herdr.as_mut(), pane) {
            Err(crate::Error::Herdr(out)) => {
                self.say(&herdr_failed("close", &a.name, &out), to)?;
                return Ok(());
            }
            other => other?,
        }
        self.exit_asked = None;
        self.done(pane)?;
        if self.state.attached.as_deref() == Some(pane) {
            self.state.attached = None;
            self.nick();
        }
        self.save()?;
        let said = format!("Quit **{}** and closed its pane.", a.name);
        self.say(&said, To::chat(chat).quiet())?;
        if let Some(own_pane) = own_pane {
            self.end_chat(own_pane, Why::Asked)?;
        }
        Ok(())
    }

    /// Asks in which of the folders `shown` to start an agent, under
    /// `head`: numbered, by their path under the workspace.
    fn list_folders(&mut self, head: &str, shown: Vec<String>) -> Result<()> {
        let workspace = &self.deps.workspace;
        let mut listed: Vec<String> = shown
            .iter()
            .take(FOLDERS_SHOWN)
            .enumerate()
            .map(|(i, dir)| {
                let name = Path::new(dir)
                    .strip_prefix(workspace)
                    .map_or_else(|_| dir.clone(), |name| name.to_string_lossy().into_owned());
                format!("{}. {name}", i + 1)
            })
            .collect();
        if shown.len() > FOLDERS_SHOWN {
            let more = shown.len() - FOLDERS_SHOWN;
            listed.push(format!("…and {more} more; write more of the name."));
        }
        let listed = if listed.is_empty() {
            "(none)".to_owned()
        } else {
            listed.join("\n")
        };
        self.folders = shown.into_iter().take(FOLDERS_SHOWN).collect();
        self.say(head, To::default().quiet().screen(&listed))?;
        Ok(())
    }

    fn new_agent(&mut self, query: &str, agents: &[Agent]) -> Result<()> {
        let query = Some(query).filter(|q| !q.is_empty());
        let mut dirs = files::folders(&self.deps.workspace, query);
        // A number picks from the last list, unless a folder has it as its
        // name; a number not in the list matches names as other text does
        let number = query
            .filter(|q| q.bytes().all(|b| b.is_ascii_digit()))
            .filter(|q| !dirs.iter().any(|d| d.rsplit('/').next() == Some(q)));
        let listed = number
            .and_then(|q| q.parse::<usize>().ok())
            .and_then(|n| self.folders.get(n.wrapping_sub(1)));
        if let Some(dir) = listed {
            dirs = vec![dir.clone()];
        }
        let (head, shown) = match (query, dirs.len()) {
            (Some(_), 1) => (None, Vec::new()),
            (None, _) => (
                Some("Start an agent in which folder?".to_owned()),
                dirs.clone(),
            ),
            (Some(q), 0) if number.is_some() => (
                Some(format!(
                    "No folder {q} in the last list. Start an agent in which one?"
                )),
                files::folders(&self.deps.workspace, None),
            ),
            (Some(q), 0) => (
                Some(format!(
                    "No folder under {} matches \"{q}\". Start an agent in which one?",
                    self.deps.workspace.display()
                )),
                files::folders(&self.deps.workspace, None),
            ),
            (Some(q), n) => (
                Some(format!(
                    "\"{q}\" matches {n} folders. Start an agent in which one?"
                )),
                dirs.clone(),
            ),
        };
        if let Some(head) = head {
            return self.list_folders(&head, shown);
        }
        let path = &dirs[0];
        if let Some(running) = agents
            .iter()
            .find(|a| a.cwd.as_deref().is_some_and(|cwd| same_dir(cwd, path)))
        {
            self.attach_to(running)?;
            self.post(
                running,
                "runs there already; attached.",
                Post::new(&[], None).no_screen().quiet(),
            )?;
            return self.send_kept(running, agents);
        }
        let settings = match settings_at(&self.deps.agents, path) {
            Ok(settings) => settings.cloned(),
            Err((id, cwd)) => {
                let its = cwd
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default();
                let said = format!(
                    "**{path}** is inside the folder of the confined agent **{id}**; start it with !new {its}."
                );
                self.say(&said, To::default().quiet())?;
                return Ok(());
            }
        };
        let (pane, label) = self.start(path, settings.as_ref())?;
        let kind = settings.map(|s| s.kind).unwrap_or_default();
        self.state.attached = Some(pane.clone());
        self.attached_name = Some((pane.clone(), label.clone()));
        self.save()?;
        self.nick();
        let origin = Origin {
            started: true,
            ..Origin::default()
        };
        let what = Expect {
            reached: Reached::Other,
            origin,
            ..Expect::default()
        };
        self.expect(&pane, &Turn::default(), what);
        let home = std::env::var("HOME").unwrap_or_default();
        let said = format!(
            "Started {kind} as **{label}** in {}; this chat is attached to it.",
            tilde(path, &home)
        );
        self.say(&said, To::default().quiet())?;
        Ok(())
    }

    /// Starts an agent in `path`, as its settings say: a new workspace,
    /// then the command of a confined agent, else the program of its kind.
    /// The pane is followed until the agent is ready, and holds the own
    /// chat of a configured agent. Its pane and label.
    fn start(&mut self, path: &str, settings: Option<&AgentSettings>) -> Result<(String, String)> {
        let label = path.rsplit('/').next().unwrap_or_default().to_owned();
        let kind = settings.map(|s| s.kind.clone()).unwrap_or_default();
        // The shell left after a confined agent would not be confined
        let command = settings.and_then(|s| s.sandbox.as_ref()).map_or_else(
            || match settings.and_then(|s| s.hooks.as_ref()) {
                Some(hooks) if kind.label() == "claude" => {
                    let hooks = hooks.to_string_lossy().replace('\'', r"'\''");
                    format!("{} --settings '{hooks}'", kind.program())
                }
                _ => kind.program().to_owned(),
            },
            |s| format!("exec herdr-matrix-agent-{}", s.id),
        );
        let herdr = self.deps.herdr.as_mut();
        let pane = herdr::create_workspace(herdr, path, &label)?;
        herdr::run_in_pane(herdr, &pane, &command)?;
        let starting = Starting {
            folder: label.clone(),
            at: self.now(),
            seen: false,
            missing: None,
        };
        self.starting.insert(pane.clone(), starting);
        if let Some(s) = settings {
            self.started_for.insert(
                pane.clone(),
                Started {
                    cwd: s.cwd.clone(),
                    sandbox: s.sandbox.as_ref().map(|b| b.id.clone()),
                    missing: None,
                },
            );
        }
        Ok((pane, label))
    }

    /// Starts each agent set to start that does not run in its folder, once
    /// in a run of the bot; the main chat stays as it is.
    pub(super) fn autostart(&mut self, agents: &[Agent]) {
        let due: Vec<String> = self
            .deps
            .agents
            .iter()
            .filter(|s| s.autostart && !self.autostarted.contains(&s.cwd))
            .filter(|s| {
                !agents
                    .iter()
                    .any(|a| a.cwd.as_deref().is_some_and(|cwd| same_dir(cwd, &s.cwd)))
            })
            .map(|s| s.cwd.clone())
            .collect();
        for cwd in due {
            let path = cwd.strip_suffix('/').unwrap_or(&cwd);
            if !Path::new(path).is_dir() {
                self.log(&format!("autostart {cwd}: no such folder"));
                continue;
            }
            self.autostarted.insert(cwd.clone());
            let settings = match settings_at(&self.deps.agents, path) {
                Ok(settings) => settings.cloned(),
                Err((id, _)) => {
                    let said =
                        format!("autostart {cwd}: inside the folder of the confined agent {id}");
                    self.log(&said);
                    continue;
                }
            };
            match self.start(path, settings.as_ref()) {
                Ok((pane, _)) => self.log(&format!("{pane} autostarted in {cwd}")),
                Err(err) => self.log(&format!("error: autostart {cwd}: {err}")),
            }
        }
    }
}

/// A path with the home directory in it as `~`.
fn tilde(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_owned(),
    }
}

/// The settings of the agent working in `path`, as written or with
/// symlinks resolved. Err with the id and `cwd` of a confined agent whose
/// folder holds `path`: that agent writes there, and could have made it a
/// link anywhere.
fn settings_at<'a>(
    agents: &'a [AgentSettings],
    path: &str,
) -> std::result::Result<Option<&'a AgentSettings>, (&'a str, &'a str)> {
    let resolved = |p: &str| fs::canonicalize(p).unwrap_or_else(|_| p.into());
    let paths = [PathBuf::from(path), resolved(path)];
    for s in agents {
        let Some(sandbox) = &s.sandbox else { continue };
        let cwds = [PathBuf::from(&s.cwd), resolved(&s.cwd)];
        let inside = paths
            .iter()
            .any(|p| cwds.iter().any(|cwd| p.starts_with(cwd) && p != cwd));
        if inside && !cwds.contains(&paths[1]) {
            return Err((&sandbox.id, &s.cwd));
        }
    }
    Ok(agents
        .iter()
        .find(|s| same_dir(&s.cwd, path) || resolved(&s.cwd) == paths[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_shown_as_a_tilde() {
        assert_eq!(
            tilde("/home/alice/Workspace/a", "/home/alice"),
            "~/Workspace/a"
        );
        assert_eq!(tilde("/home/alice", "/home/alice"), "~");
        assert_eq!(tilde("/home/alicex/a", "/home/alice"), "/home/alicex/a");
        assert_eq!(tilde("/w/a", ""), "/w/a");
    }
}
