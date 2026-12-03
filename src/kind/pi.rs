//! pi's sessions: one JSONL file per session, a message on each line once
//! it ends.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::Turn;
use super::{Cx, Parsed, Read, Reader, entries, newest, newest_session, session_turn};
use crate::herdr::Agent;

/// Reads the session file herdr reports, else the newest of the agent's
/// folder; a confined agent's newest one in `sessions` of its state
/// directory.
pub struct Pi;

impl Reader for Pi {
    fn variable(&self) -> &'static str {
        "PI_CODING_AGENT_DIR"
    }

    fn turn(&self, agent: &Agent, dir: &Path, cx: &mut Cx) -> Read {
        Ok(turn(agent, dir, cx.parsed))
    }

    fn confined_turn(&self, dir: &Path, state: &Path, cx: &mut Cx) -> Read {
        Ok(newest_session(
            state,
            &dir.join("sessions"),
            cx.parsed,
            parse,
        ))
    }

    fn by_folder(&self, agent: &Agent) -> bool {
        reported(agent).is_none()
    }
}

/// What pi did since the last prompt, from the session file herdr reports,
/// else the newest one of the agent's directory under `dir`, pi's own
/// directory.
fn turn(agent: &Agent, dir: &Path, parsed: &mut Parsed) -> Option<Turn> {
    let path = match reported(agent) {
        Some(path) => path,
        None => newest(entries(&sessions(dir, agent.cwd.as_deref()?)))?,
    };
    session_turn(&path, fs::File::open(&path).ok()?, parsed, parse)
}

/// The session file herdr reports for a pi agent.
fn reported(agent: &Agent) -> Option<PathBuf> {
    agent
        .session
        .as_ref()
        .filter(|s| s.agent == agent.kind.label() && Path::new(&s.id).is_absolute())
        .map(|s| PathBuf::from(&s.id))
}

/// The directory of the sessions in `cwd`, named as pi names it.
fn sessions(dir: &Path, cwd: &str) -> PathBuf {
    let cwd = cwd.strip_prefix(['/', '\\']).unwrap_or(cwd);
    dir.join("sessions")
        .join(format!("--{}--", cwd.replace(['/', '\\', ':'], "-")))
}

/// The turn a session ends with: a user message starts it, and each
/// assistant message with text is a message of it. pi asks no questions.
pub(super) fn parse(text: &str) -> Turn {
    let mut messages = Vec::new();
    let mut earlier = Vec::new();
    let mut prompt = None;
    for line in text.split('\n') {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let message = entry.get("message").unwrap_or(&Value::Null);
        match message.get("role").and_then(Value::as_str) {
            Some("user") => {
                earlier = std::mem::take(&mut messages);
                prompt = entry.get("id").and_then(Value::as_str).map(str::to_owned);
            }
            Some("assistant") => {
                let said: Vec<&str> = message
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .filter(|t| !t.is_empty())
                    .collect();
                if !said.is_empty() {
                    let id = entry.get("id").and_then(Value::as_str).map(str::to_owned);
                    messages.push((id, said.join("\n\n")));
                }
            }
            _ => {}
        }
    }
    Turn {
        prompt,
        messages,
        earlier,
        ..Turn::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr::{Session, Status};
    use crate::kind::{self, Kind};
    use crate::testutil::TempDir;
    use std::time::{Duration, SystemTime};

    /// Sessions pi 0.75.4 wrote: a greeting, and a turn with thinking, a
    /// tool call and its result.
    const HELLO: &str = include_str!("../../tests/fixtures/pi/hello.jsonl");
    const TOOL: &str = include_str!("../../tests/fixtures/pi/tool.jsonl");
    /// The ids of their prompts
    const HELLO_ID: &str = "f5426a8c";
    const TOOL_ID: &str = "2e917c0e";

    /// `super::turn` with nothing read before.
    fn turn(agent: &Agent, dir: &Path) -> Option<Turn> {
        super::turn(agent, dir, &mut Parsed::new())
    }

    fn said(prompt: &str, messages: &[(&str, &str)]) -> Turn {
        Turn {
            prompt: Some(prompt.to_owned()),
            messages: messages
                .iter()
                .map(|(id, t)| (Some((*id).to_owned()), (*t).to_owned()))
                .collect(),
            ..Turn::default()
        }
    }

    fn pi(cwd: &str) -> Agent {
        Agent {
            pane_id: "w:p".into(),
            status: Status::Idle,
            name: "w".into(),
            kind: Kind::parse("pi"),
            cwd: Some(cwd.into()),
            session: None,
        }
    }

    fn write(path: &Path, text: &str, age: u64) {
        fs::create_dir_all(path.parent().expect("a directory")).expect("mkdir");
        fs::write(path, text).expect("write");
        fs::File::options()
            .write(true)
            .open(path)
            .expect("open")
            .set_modified(SystemTime::now() - Duration::from_secs(age))
            .expect("utime");
    }

    #[test]
    fn turn_holds_the_texts_of_the_assistant() {
        assert_eq!(parse(HELLO), said(HELLO_ID, &[("76292d00", "Hi there.")]));
        assert_eq!(
            parse(TOOL),
            said(
                TOOL_ID,
                &[
                    ("16acdbad", "Reading the file."),
                    ("1ad227b6", "It says hello.")
                ]
            )
        );
        assert_eq!(
            parse(&format!("{TOOL}{HELLO}")),
            Turn {
                earlier: parse(TOOL).messages,
                ..said(HELLO_ID, &[("76292d00", "Hi there.")])
            }
        );
        let asked = TOOL.lines().take(4).collect::<Vec<_>>().join("\n");
        assert_eq!(
            parse(&asked),
            Turn {
                prompt: Some(TOOL_ID.to_owned()),
                ..Turn::default()
            }
        );
    }

    #[test]
    fn session_is_the_newest_of_the_directory() {
        let dir = TempDir::new();
        let agent = dir.path().join("agent");
        let here = agent.join("sessions/--home-u-proj--");
        write(&here.join("2026_a.jsonl"), TOOL, 0);
        write(&here.join("2026_b.jsonl"), HELLO, 60);
        write(&here.join("2026_c.txt"), HELLO, 0);
        write(
            &agent.join("sessions/--home-u-other--/2026_d.jsonl"),
            HELLO,
            0,
        );
        let want = Some(said(
            TOOL_ID,
            &[
                ("16acdbad", "Reading the file."),
                ("1ad227b6", "It says hello."),
            ],
        ));
        assert_eq!(turn(&pi("/home/u/proj"), &agent), want);
        assert_eq!(turn(&pi("/home/u/none"), &agent), None);
        assert_eq!(
            turn(
                &Agent {
                    cwd: None,
                    ..pi("/")
                },
                &agent
            ),
            None
        );
        let home = dir.path();
        write(&home.join(".pi/agent/sessions/--w-a--/s.jsonl"), TOOL, 0);
        assert_eq!(kind::Records::at(home).turn(&pi("/w/a")), Ok(want));
        let codex = Agent {
            kind: Kind::parse("codex"),
            ..pi("/w/a")
        };
        assert_eq!(kind::Records::at(home).turn(&codex), Ok(None));
    }

    #[test]
    fn session_of_the_same_length_and_time_is_not_read_again() {
        let dir = TempDir::new();
        let home = dir.path();
        let path = home.join(".pi/agent/sessions/--w-a--/s.jsonl");
        write(&path, HELLO, 60);
        let at = fs::metadata(&path)
            .and_then(|m| m.modified())
            .expect("time");
        let mut records = kind::Records::at(home);
        let hello = records.turn(&pi("/w/a"));
        assert_eq!(
            hello,
            Ok(Some(said(HELLO_ID, &[("76292d00", "Hi there.")])))
        );
        let other = HELLO.replace("Hi there.", "Hi there!");
        write(&path, &other, 0);
        let file = fs::File::options().write(true).open(&path).expect("open");
        file.set_modified(at).expect("utime");
        assert_eq!(records.turn(&pi("/w/a")), hello);
        let fresh = kind::Records::at(home).turn(&pi("/w/a"));
        assert_ne!(fresh, hello);
        file.set_modified(SystemTime::now()).expect("utime");
        assert_eq!(records.turn(&pi("/w/a")), fresh);
        write(&path, &format!("{other}{TOOL}"), 0);
        assert_eq!(
            records.turn(&pi("/w/a")),
            Ok(Some(parse(&format!("{other}{TOOL}"))))
        );
    }

    #[test]
    fn session_herdr_reports_comes_first() {
        let dir = TempDir::new();
        let agent = dir.path().join("agent");
        write(&agent.join("sessions/--w-a--/s.jsonl"), TOOL, 0);
        let reported = dir.path().join("elsewhere/r.jsonl");
        write(&reported, HELLO, 60);
        let with = |agent: &str, id: &Path| Agent {
            session: Some(Session {
                agent: agent.into(),
                id: id.to_string_lossy().into_owned(),
            }),
            ..pi("/w/a")
        };
        assert_eq!(
            turn(&with("pi", &reported), &agent),
            Some(said(HELLO_ID, &[("76292d00", "Hi there.")]))
        );
        assert_eq!(
            turn(&with("pi", Path::new("01a1efd7")), &agent),
            turn(&pi("/w/a"), &agent)
        );
        assert_eq!(
            turn(&with("claude", &reported), &agent),
            turn(&pi("/w/a"), &agent)
        );
    }

    #[test]
    fn directory_is_named_as_pi_names_it() {
        assert_eq!(
            sessions(Path::new("/d"), "/tmp/pi-run.x/C:\\a b"),
            Path::new("/d/sessions/--tmp-pi-run.x-C--a b--")
        );
    }
}
