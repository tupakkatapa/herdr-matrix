//! Claude Code's transcripts.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::Value;

use super::{Cx, Read, Reader, newest_session, session_turn};
use super::{Questions, Turn};
use crate::herdr::Agent;

/// Reads the transcript of the session herdr reports; a confined agent's
/// newest one in `projects` of its state directory.
pub struct Claude;

impl Reader for Claude {
    fn variable(&self) -> &'static str {
        "CLAUDE_CONFIG_DIR"
    }

    fn turn(&self, agent: &Agent, dir: &Path, cx: &mut Cx) -> Read {
        let Some(path) = transcript(agent, dir) else {
            return Ok(None);
        };
        let Ok(file) = fs::File::open(&path) else {
            return Ok(None);
        };
        Ok(session_turn(&path, file, cx.parsed, parse))
    }

    fn confined_turn(&self, dir: &Path, state: &Path, cx: &mut Cx) -> Read {
        Ok(newest_session(
            state,
            &dir.join("projects"),
            cx.parsed,
            parse,
        ))
    }

    fn by_folder(&self, _: &Agent) -> bool {
        false
    }
}

/// The transcript of the session herdr reports for `agent`, in `dir`, its
/// own directory.
fn transcript(agent: &Agent, dir: &Path) -> Option<PathBuf> {
    let session = agent.session.as_ref()?;
    if session.agent != agent.kind.label() || session.id.is_empty() {
        return None;
    }
    let projects = fs::read_dir(dir.join("projects")).ok()?;
    projects
        .filter_map(std::result::Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path().join(format!("{}.jsonl", session.id)))
        .find(|p| p.exists())
}

fn flag(entry: &Value, name: &str) -> bool {
    entry.get(name).and_then(Value::as_bool).unwrap_or(false)
}

/// True for a prompt of a person that Claude Code took in while it
/// worked; a task notification or a message of a peer is not one.
fn queued_by_owner(entry: &Value) -> bool {
    let attachment = entry.get("attachment").unwrap_or(&Value::Null);
    let human = attachment.get("humanTurn").and_then(Value::as_bool) == Some(true)
        || attachment.pointer("/origin/kind").and_then(Value::as_str) == Some("human");
    attachment.get("type").and_then(Value::as_str) == Some("queued_command") && human
}

/// The turn a transcript ends with.
pub(super) fn parse(text: &str) -> Turn {
    let mut messages = Vec::new();
    let mut earlier = Vec::new();
    let mut prompt = None;
    let mut asked: IndexMap<Option<String>, Option<Value>> = IndexMap::new();
    let mut tools = HashSet::new();
    for line in text.split('\n') {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if flag(&entry, "isSidechain") {
            continue;
        }
        let content = entry.get("message").and_then(|m| m.get("content"));
        let blocks = content
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let kind = |b: &Value| b.get("type").and_then(Value::as_str).map(str::to_owned);
        match entry.get("type").and_then(Value::as_str) {
            Some("user") => {
                for b in blocks {
                    let id = b
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    asked.shift_remove(&id);
                    tools.remove(&id);
                }
                // Entries Claude Code writes in the user's place
                let injected = ["isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"];
                if !injected.iter().any(|name| flag(&entry, name))
                    && (content.is_some_and(Value::is_string)
                        || blocks.iter().any(|b| kind(b).as_deref() == Some("text")))
                {
                    earlier = std::mem::take(&mut messages);
                    asked.clear();
                    tools.clear();
                    prompt = entry.get("uuid").and_then(Value::as_str).map(str::to_owned);
                }
            }
            // A prompt sent while the agent worked, which it took in mid-turn
            Some("attachment") if queued_by_owner(&entry) => {
                earlier = std::mem::take(&mut messages);
                asked.clear();
                tools.clear();
                prompt = entry.get("uuid").and_then(Value::as_str).map(str::to_owned);
            }
            Some("assistant") => {
                let said: Vec<&str> = blocks
                    .iter()
                    .filter(|b| kind(b).as_deref() == Some("text"))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .filter(|t| !t.is_empty())
                    .collect();
                if !said.is_empty() {
                    let uuid = entry.get("uuid").and_then(Value::as_str).map(str::to_owned);
                    messages.push((uuid, said.join("\n\n")));
                }
                for b in blocks
                    .iter()
                    .filter(|b| kind(b).as_deref() == Some("tool_use"))
                {
                    let id = b.get("id").and_then(Value::as_str).map(str::to_owned);
                    if b.get("name").and_then(Value::as_str) != Some("AskUserQuestion") {
                        tools.insert(id);
                        continue;
                    }
                    let questions =
                        b.get("input")
                            .and_then(|i| i.get("questions"))
                            .filter(|q| match q {
                                Value::Array(items) => !items.is_empty(),
                                Value::Object(map) => !map.is_empty(),
                                _ => false,
                            });
                    asked.insert(id, questions.cloned());
                }
            }
            _ => {}
        }
    }
    Turn {
        prompt,
        messages,
        earlier,
        question: asked
            .into_values()
            .next_back()
            .flatten()
            .map(Questions::from),
        tool_waits: !tools.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr::{Session, Status};
    use crate::kind::{Kind, TAIL, tail};
    use crate::testutil::TempDir;
    use serde_json::json;

    /// What Claude did since the last prompt, from the transcript in `dir`.
    fn turn(agent: &Agent, dir: &Path) -> Option<Turn> {
        read_turn(agent, dir, TAIL)
    }

    /// `turn` from the last `bytes` of the transcript.
    fn read_turn(agent: &Agent, dir: &Path, bytes: u64) -> Option<Turn> {
        let file = fs::File::open(transcript(agent, dir)?).ok()?;
        Some(parse(&tail(file, bytes)?))
    }

    fn fruit() -> Value {
        json!([{"question": "Pick a fruit?", "header": "Fruit", "multiSelect": false,
                "options": [{"label": "Apple", "description": "red"},
                            {"label": "Pear", "description": "green"}]}])
    }

    fn write_lines(path: &Path, lines: &[Value]) -> String {
        let text: String = lines.iter().map(|x| x.to_string() + "\n").collect();
        fs::write(path, &text).expect("write");
        text
    }

    fn append(path: &Path, line: &Value) {
        let mut text = fs::read_to_string(path).expect("read");
        text.push_str(&line.to_string());
        text.push('\n');
        fs::write(path, text).expect("write");
    }

    fn expect(messages: &[(&str, &str)], question: Option<Value>) -> Turn {
        Turn {
            messages: messages
                .iter()
                .map(|(u, t)| (Some((*u).to_owned()), (*t).to_owned()))
                .collect(),
            question: question.map(Questions::from),
            ..Turn::default()
        }
    }

    fn claude(id: &str) -> Agent {
        Agent {
            pane_id: "w:p".into(),
            status: Status::Idle,
            name: "w".into(),
            kind: Kind::parse("claude"),
            cwd: None,
            session: Some(Session {
                agent: "claude".into(),
                id: id.into(),
            }),
        }
    }

    #[test]
    fn transcript_is_in_the_directory_its_variable_names() {
        let dir = TempDir::new();
        let (home, config) = (dir.path().join("home"), dir.path().join("config"));
        let said = |text: &str| {
            [
                json!({"type": "user", "message": {"content": "Hello"}}),
                json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": text}]}}),
            ]
        };
        for (at, text) in [(&home.join(".claude"), "home"), (&config, "config")] {
            fs::create_dir_all(at.join("projects/-x")).expect("mkdir");
            write_lines(&at.join("projects/-x/sid.jsonl"), &said(text));
        }
        let set = config.to_string_lossy().into_owned();
        let env = move |name: &str| (name == "CLAUDE_CONFIG_DIR").then(|| set.clone());
        let mut records = crate::kind::Records::new(Box::new(env), home.clone());
        assert_eq!(
            records.turn(&claude("sid")),
            Ok(Some(expect(&[("a1", "config")], None)))
        );
        assert_eq!(
            crate::kind::Records::at(&home).turn(&claude("sid")),
            Ok(Some(expect(&[("a1", "home")], None)))
        );
    }

    #[test]
    fn claude_turn_reads_the_transcript() {
        let dir = TempDir::new();
        let home = dir.path().join("home");
        let project = home.join(".claude/projects/-x");
        fs::create_dir_all(&project).expect("mkdir");
        let path = project.join("sid.jsonl");
        write_lines(
            &path,
            &[
                json!({"type": "user", "message": {"content": "first"}}),
                json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": "old"}]}}),
                json!({"type": "user", "uuid": "q2", "message": {"content": "Hello"}}),
                json!({"type": "assistant", "uuid": "a2", "message": {"content": [
                {"type": "text", "text": "Looking."}, {"type": "tool_use", "name": "Bash"}]}}),
                json!({"type": "user", "uuid": "q3", "message": {"content": [{"type": "tool_result", "content": "x"}]}}),
                json!({"type": "assistant", "uuid": "a3", "isSidechain": true,
                   "message": {"content": [{"type": "text", "text": "side"}]}}),
                json!({"type": "assistant", "uuid": "a4", "message": {"content": [{"type": "text", "text": "Done."}]}}),
                json!({"type": "mode"}),
            ],
        );
        let agent = claude("sid");
        assert_eq!(
            turn(&agent, &home.join(".claude")),
            Some(Turn {
                prompt: Some("q2".into()),
                earlier: expect(&[("a1", "old")], None).messages,
                ..expect(&[("a2", "Looking."), ("a4", "Done.")], None)
            })
        );
        append(
            &path,
            &json!({"type": "assistant", "uuid": "a5", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "AskUserQuestion", "input": {"questions": fruit()}}]}}),
        );
        assert_eq!(
            turn(&agent, &home.join(".claude"))
                .expect("turn")
                .question
                .map(|q| q.raw),
            Some(fruit())
        );
        append(
            &path,
            &json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "x"}]}}),
        );
        assert_eq!(
            turn(&agent, &home.join(".claude")).expect("turn").question,
            None
        );
        assert_eq!(turn(&claude("nope"), &home.join(".claude")), None);
        let bare = Agent {
            session: None,
            ..claude("sid")
        };
        assert_eq!(turn(&bare, &home.join(".claude")), None);
    }

    #[test]
    fn transcript_tail_starts_at_a_whole_line() {
        let dir = TempDir::new();
        let home = dir.path().join("home");
        let project = home.join(".claude/projects/-x");
        fs::create_dir_all(&project).expect("mkdir");
        let lines = [
            json!({"type": "user", "message": {"content": "x".repeat(300)}}),
            json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": "old"}]}}),
            json!({"type": "user", "message": {"content": "Hello"}}),
            json!({"type": "assistant", "uuid": "a2", "message": {"content": [{"type": "text", "text": "new"}]}}),
        ];
        let text = write_lines(&project.join("sid.jsonl"), &lines);
        let agent = claude("sid");
        let want = Some(expect(&[("a2", "new")], None).messages);
        for tail in [
            text.len() - 20,
            text.len() - 200,
            lines[3].to_string().len() + 30,
        ] {
            assert_eq!(
                read_turn(&agent, &home.join(".claude"), tail as u64).map(|turn| turn.messages),
                want,
                "tail {tail}"
            );
        }
    }

    #[test]
    fn compaction_summary_does_not_start_a_turn() {
        let text: String = [
            json!({"type": "user", "message": {"content": "Hello"}}),
            json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": "Found it."}]}}),
            json!({"type": "system", "subtype": "compact_boundary"}),
            json!({"type": "user", "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
                   "message": {"content": "This session is being continued..."}}),
            json!({"type": "user", "isVisibleInTranscriptOnly": true,
                   "message": {"content": [{"type": "text", "text": "shown"}]}}),
        ]
        .iter()
        .map(|l| l.to_string() + "\n")
        .collect();
        assert_eq!(parse(&text), expect(&[("a1", "Found it.")], None));
    }

    #[test]
    fn tool_call_beside_a_question_waits_until_its_result() {
        let mut text: String = [
            json!({"type": "user", "message": {"content": "Hello"}}),
            json!({"type": "assistant", "uuid": "a1", "message": {"content": [
                {"type": "tool_use", "id": "b1", "name": "Bash"},
                {"type": "tool_use", "id": "t1", "name": "AskUserQuestion", "input": {"questions": fruit()}}]}}),
        ]
        .iter()
        .map(|l| l.to_string() + "\n")
        .collect();
        let turn = parse(&text);
        assert!(turn.tool_waits && turn.question.is_some());
        text.push_str(
            &json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "b1", "content": "x"}]}})
            .to_string(),
        );
        let turn = parse(&text);
        assert!(!turn.tool_waits && turn.question.is_some());
    }

    #[test]
    fn meta_entries_do_not_start_a_turn() {
        let dir = TempDir::new();
        let home = dir.path().join("home");
        let project = home.join(".claude/projects/-x");
        fs::create_dir_all(&project).expect("mkdir");
        write_lines(
            &project.join("sid.jsonl"),
            &[
                json!({"type": "user", "message": {"content": "Hello"}}),
                json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": "Looking."}]}}),
                json!({"type": "assistant", "uuid": "a2", "message": {"content": [
                {"type": "tool_use", "id": "t1", "name": "AskUserQuestion", "input": {"questions": fruit()}}]}}),
                json!({"type": "user", "isMeta": true, "message": {"content": "<system-reminder>x</system-reminder>"}}),
                json!({"type": "user", "isMeta": true, "message": {"content": [{"type": "text", "text": "<local-command-caveat>"}]}}),
            ],
        );
        let agent = claude("sid");
        assert_eq!(
            turn(&agent, &home.join(".claude")),
            Some(expect(&[("a1", "Looking.")], Some(fruit())))
        );
    }

    #[test]
    fn prompt_taken_in_mid_turn_starts_a_turn() {
        let text = [
            json!({"type": "user", "uuid": "q1", "message": {"content": "Build it"}}),
            json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": "Building."}]}}),
            json!({"type": "queue-operation", "operation": "enqueue", "content": "[Matrix] [call] and test it"}),
            json!({"type": "queue-operation", "operation": "remove", "content": "[Matrix] [call] and test it",
                "reason": "absorbed_mid_turn"}),
            json!({"type": "attachment", "uuid": "q2", "attachment": {"type": "queued_command",
                "prompt": "[Matrix] [call] and test it", "commandMode": "prompt", "humanTurn": true}}),
            json!({"type": "assistant", "uuid": "a2", "message": {"content": [{"type": "text", "text": "Built; tests pass."}]}}),
        ]
        .map(|line| line.to_string())
        .join("\n");
        assert_eq!(
            parse(&text),
            Turn {
                prompt: Some("q2".into()),
                earlier: expect(&[("a1", "Building.")], None).messages,
                ..expect(&[("a2", "Built; tests pass.")], None)
            }
        );
    }

    #[test]
    fn prompt_taken_in_mid_turn_ends_the_tool_calls_before_it() {
        let text = [
            json!({"type": "user", "uuid": "q1", "message": {"content": "Build it"}}),
            json!({"type": "assistant", "uuid": "a1", "message": {"content": [
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {}}]}}),
            json!({"type": "attachment", "uuid": "q2", "attachment": {"type": "queued_command",
                "prompt": "and test it", "commandMode": "prompt", "origin": {"kind": "human"}}}),
        ]
        .map(|line| line.to_string())
        .join("\n");
        let turn = parse(&text);
        assert_eq!(turn.prompt.as_deref(), Some("q2"));
        assert!(!turn.tool_waits);
    }

    #[test]
    fn queued_command_not_from_the_owner_starts_no_turn() {
        for attachment in [
            json!({"type": "queued_command", "prompt": "<task-notification>",
                "commandMode": "task-notification"}),
            json!({"type": "queued_command", "prompt": "from a peer", "commandMode": "prompt",
                "origin": {"kind": "peer"}}),
        ] {
            let text = [
                json!({"type": "user", "uuid": "q1", "message": {"content": "Build it"}}),
                json!({"type": "assistant", "uuid": "a1", "message": {"content": [{"type": "text", "text": "Building."}]}}),
                json!({"type": "attachment", "uuid": "q2", "attachment": attachment}),
                json!({"type": "assistant", "uuid": "a2", "message": {"content": [{"type": "text", "text": "Built."}]}}),
            ]
            .map(|line| line.to_string())
            .join("\n");
            assert_eq!(
                parse(&text),
                Turn {
                    prompt: Some("q1".into()),
                    ..expect(&[("a1", "Building."), ("a2", "Built.")], None)
                },
                "{attachment}"
            );
        }
    }
}
