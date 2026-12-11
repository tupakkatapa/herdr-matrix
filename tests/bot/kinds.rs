//! Agents of other kinds than Claude Code: pi's answers come from its
//! session file, OpenCode's from its database; a kind without a reader
//! shows its screen.

use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::fakes::{T, c};
use herdr_matrix::bot::{AgentSettings, Answer, Sandbox};
use herdr_matrix::kind::{self, Kind, Unread};
use serde_json::json;

/// Sessions pi 0.75.4 wrote: a greeting, and a turn with thinking, a tool
/// call and its result.
const HELLO: &str = include_str!("../fixtures/pi/hello.jsonl");
const TOOL: &str = include_str!("../fixtures/pi/tool.jsonl");

/// The bot's reader of the records, with `home` for `$HOME`.
pub fn read_in(home: PathBuf) -> Answer {
    let mut records = kind::Records::new(Box::new(|_| None), home);
    Box::new(move |ask| records.read(ask))
}

/// `wA:p1` is a pi agent in `/w/a`, read as the bot reads it; the path of
/// its session file, which holds an earlier turn.
fn pi(t: &mut T) -> PathBuf {
    let mut herdr = t.herdr.0.borrow_mut();
    herdr.kinds.insert("wA:p1".into(), "pi".into());
    herdr.cwd.insert("wA:p1".into(), "/w/a".into());
    drop(herdr);
    let home = t.dir.path().join("home");
    let session = home.join(".pi/agent/sessions/--w-a--/2026_s.jsonl");
    fs::create_dir_all(session.parent().expect("a directory")).expect("mkdir");
    fs::write(&session, HELLO).expect("write");
    t.bot.deps_mut().answer = read_in(home);
    session
}

fn append(path: &Path, text: &str) {
    let mut file = fs::File::options().append(true).open(path).expect("open");
    file.write_all(text.as_bytes()).expect("write");
}

/// Lines of the tool turn: its user message on.
fn tool_lines(range: std::ops::Range<usize>) -> String {
    TOOL.lines()
        .skip(3)
        .collect::<Vec<_>>()
        .get(range)
        .expect("lines")
        .iter()
        .map(|l| (*l).to_owned() + "\n")
        .collect()
}

/// A turn of pi in which it said `texts`.
fn pi_turn(texts: &[&str]) -> String {
    let user = json!({"type": "message", "id": "u", "parentId": null, "timestamp": "2026-11-18T18:06:58.776Z",
                      "message": {"role": "user", "content": [{"type": "text", "text": "Anything new?"}]}});
    let mut lines = vec![user.to_string()];
    for (i, text) in texts.iter().enumerate() {
        let said = json!({"type": "message", "id": format!("a{i}"), "parentId": "u",
                          "timestamp": "2026-11-18T18:06:59.000Z",
                          "message": {"role": "assistant", "content": [{"type": "text", "text": text}],
                                      "stopReason": "stop"}});
        lines.push(said.to_string());
    }
    lines.into_iter().map(|l| l + "\n").collect()
}

#[test]
fn pi_turn_posts_progress_and_its_last_message() {
    let mut t = T::new();
    let session = pi(&mut t);
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Use a tool please");
    t.set("wA:p1", "working");
    t.poll();
    append(&session, &tool_lines(0..2));
    t.poll();
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    append(&session, &tool_lines(2..4));
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["Reading the file.", "It says hello."]);
    assert_eq!(
        t.matrix.sent_key("msgtype", None)[t.start..],
        ["m.notice", "m.text"]
    );
}

#[test]
fn failed_read_at_the_end_does_not_end_the_turn() {
    let mut t = T::new();
    let session = pi(&mut t);
    let home = t.dir.path().join("home");
    let fail = Rc::new(Cell::new(false));
    let failing = Rc::clone(&fail);
    let mut read = read_in(home);
    t.bot.deps_mut().answer = Box::new(move |ask| {
        if failing.take() {
            Err(Unread)
        } else {
            read(ask)
        }
    });
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Use a tool please");
    t.set("wA:p1", "working");
    t.poll();
    append(&session, &tool_lines(0..2));
    t.poll();
    append(&session, &tool_lines(2..4));
    t.set("wA:p1", "idle");
    fail.set(true);
    t.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["Reading the file.", "It says hello."]);
}

#[test]
fn pi_noop_posts_nothing_and_last_shows_it() {
    let mut t = T::new();
    let session = pi(&mut t);
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Anything new?");
    t.set("wA:p1", "working");
    t.poll();
    append(&session, &pi_turn(&["NOOP"]));
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    assert!(t.bot.state().pending.is_empty());
    t.tell("!last");
    assert_eq!(t.new_msgs(), ["NOOP"]);
    append(&session, &pi_turn(&["Looking.", "Found one."]));
    t.set("wB:p1", "idle");
    t.tell("!attach repo-wA");
    assert_eq!(t.last_msg(), "repo-wA attached; it is idle.\n\nFound one.");
}

#[test]
fn new_starts_the_kind_of_the_folder() {
    let mut t = T::new();
    let beta = t.dir.path().join("ws/beta");
    fs::create_dir_all(&beta).expect("mkdir");
    let beta = beta.to_string_lossy().into_owned();
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: beta.clone(),
        kind: Kind::parse("pi"),
        ..AgentSettings::default()
    }];
    t.tell("!new beta");
    assert_eq!(t.herdr.last(), c(&["pane", "run", "wN:p1", "pi"]));
    assert!(
        t.last_msg()
            .contains(&format!("Started pi as beta in {beta};"))
    );
}

#[test]
fn new_passes_the_hooks_to_claude_code() {
    let mut t = T::new();
    let mut agents = Vec::new();
    for name in ["kate", "olga", "nora"] {
        let path = t.dir.path().join("ws").join(name);
        fs::create_dir_all(&path).expect("mkdir");
        agents.push(AgentSettings {
            cwd: path.to_string_lossy().into_owned(),
            kind: Kind::parse(if name == "nora" { "pi" } else { "claude" }),
            hooks: (name != "olga").then(|| "/nix/store/x-hooks's.json".into()),
            ..AgentSettings::default()
        });
    }
    t.bot.deps_mut().agents = agents;
    t.tell("!new kate");
    t.tell("!new olga");
    t.tell("!new nora");
    let commands: Vec<String> = t
        .herdr
        .calls()
        .into_iter()
        .filter(|c| c[0] == "pane" && c[1] == "run")
        .map(|c| c[3].clone())
        .collect();
    assert_eq!(
        commands,
        [
            r"claude --settings '/nix/store/x-hooks'\''s.json'",
            "claude",
            "pi"
        ]
    );
}

/// `wA:p1` is the confined pi agent `nora` in `/w/a`; its state directory.
fn confine(t: &mut T) -> PathBuf {
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    let state = t.dir.path().join("state/nora/pi");
    fs::create_dir_all(&state).expect("mkdir");
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a".into(),
        kind: Kind::parse("pi"),
        sandbox: Some(Sandbox {
            id: "nora".into(),
            state: state.clone(),
            uploads: t.uploads().join("nora"),
            files: t.files().join("agents/nora"),
            reactions: None,
            events: None,
            wakes: None,
            status: None,
            poll: None,
        }),
        ..AgentSettings::default()
    }];
    state
}

fn write_old(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a directory")).expect("mkdir");
    fs::write(path, text).expect("write");
    fs::File::options()
        .write(true)
        .open(path)
        .expect("open")
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_mins(1))
        .expect("utime");
}

#[test]
fn confined_pi_turn_comes_from_its_newest_session() {
    let mut t = T::new();
    let state = confine(&mut t);
    t.said("wA:p1", &[("u1", "from elsewhere")], None);
    write_old(
        &state.join("sessions/--w-a--/old.jsonl"),
        &pi_turn(&["Old."]),
    );
    let newest = state.join("sessions/--w-b--/new.jsonl");
    fs::create_dir_all(newest.parent().expect("a directory")).expect("mkdir");
    fs::write(&newest, pi_turn(&["New."])).expect("write");
    t.working_then("idle", "wA:p1");
    assert_eq!(t.new_msgs(), ["New."]);
}

/// Mount points of `sandbox.files` stay in the state directory as empty
/// files, newer than the session.
#[test]
fn confined_pi_mount_points_are_not_sessions() {
    let mut t = T::new();
    let state = confine(&mut t);
    write_old(
        &state.join("sessions/--w-a--/mine.jsonl"),
        &pi_turn(&["Mine."]),
    );
    for file in [
        "models.json",
        "settings.json",
        "models.jsonl",
        "sessions/models.jsonl",
    ] {
        fs::write(state.join(file), "").expect("write");
    }
    t.working_then("idle", "wA:p1");
    assert_eq!(t.new_msgs(), ["Mine."]);
}

#[test]
fn confined_pi_session_behind_a_symlink_is_not_read() {
    let mut t = T::new();
    let state = confine(&mut t);
    let sessions = state.join("sessions");
    write_old(&sessions.join("--w-a--/mine.jsonl"), &pi_turn(&["Mine."]));
    let outside = t.dir.path().join("owner/sessions/--home--");
    fs::create_dir_all(&outside).expect("mkdir");
    fs::write(outside.join("secret.jsonl"), pi_turn(&["Secret."])).expect("write");
    symlink(
        outside.join("secret.jsonl"),
        sessions.join("--w-a--/link.jsonl"),
    )
    .expect("symlink");
    symlink(&outside, sessions.join("--link--")).expect("symlink");
    t.working_then("idle", "wA:p1");
    assert_eq!(t.new_msgs(), ["Mine."]);
}

#[test]
fn confined_pi_sessions_behind_a_symlink_read_as_nothing() {
    let mut t = T::new();
    let state = confine(&mut t);
    let outside = t.dir.path().join("owner/sessions");
    fs::create_dir_all(outside.join("--w-a--")).expect("mkdir");
    fs::write(outside.join("--w-a--/secret.jsonl"), pi_turn(&["Secret."])).expect("write");
    symlink(&outside, state.join("sessions")).expect("symlink");
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["screen of wA:p1"]);
    t.tell("!last");
    assert_eq!(t.last_msg(), "Nothing said yet.");
}

#[test]
fn kind_without_a_reader_shows_its_screen() {
    let mut t = T::new();
    let home = t.dir.path().join("home");
    t.herdr
        .0
        .borrow_mut()
        .kinds
        .insert("wA:p1".into(), "codex".into());
    t.bot.deps_mut().answer = read_in(home);
    t.prompted("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["screen of wA:p1"]);
}

#[test]
fn slash_command_to_a_kind_without_a_reader_shows_its_screen() {
    let mut t = T::new();
    let home = t.dir.path().join("home");
    t.herdr
        .0
        .borrow_mut()
        .kinds
        .insert("wA:p1".into(), "codex".into());
    t.bot.deps_mut().answer = read_in(home);
    t.prompted("/status");
    t.poll();
    assert!(t.new_msgs().is_empty());
    t.poll();
    assert_eq!(
        t.new_msgs(),
        ["screen of wA:p1\n\nKeys work on this screen: write esc or enter."]
    );
    t.tell("esc");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "esc"])]
    );
}

/// The database OpenCode 1.15.10 wrote in `/tmp/hm-opencode/work`: a
/// plain answer, then a text, a tool call that reads a file, and a text.
const OPENCODE: &[u8] = include_bytes!("../fixtures/opencode/opencode.db");
const OPENCODE_CWD: &str = "/tmp/hm-opencode/work";
/// The user message of the tool turn, and the part that ends its first step
const TOOL_PROMPT: &str = "msg_22f2b0093001LCaJGTk2H7T4oD";
const FIRST_STEP: &str = "prt_22f2c04d1001oTWjqkXsJiwZCH";

fn sql(db: &Path, sql: &str) {
    let ran = std::process::Command::new("sqlite3")
        .arg(db)
        .arg(sql)
        .output()
        .expect("sqlite3");
    assert!(ran.status.success(), "{ran:?}");
}

/// The fixture at `db` as it was before the tool turn; the whole one
/// beside it, whose rows `grow` adds.
fn opencode_db(db: &Path) {
    fs::create_dir_all(db.parent().expect("a directory")).expect("mkdir");
    fs::write(db, OPENCODE).expect("write");
    fs::write(db.with_extension("whole"), OPENCODE).expect("write");
    sql(
        db,
        &format!(
            "DELETE FROM part WHERE message_id >= '{TOOL_PROMPT}';
             DELETE FROM message WHERE id >= '{TOOL_PROMPT}';"
        ),
    );
}

/// Adds the rows of the whole fixture to `db`, up to the part `last`.
fn grow(db: &Path, last: &str) {
    let whole = db.with_extension("whole");
    sql(
        db,
        &format!(
            "ATTACH '{}' AS f;
             INSERT OR IGNORE INTO message SELECT * FROM f.message
               WHERE id <= (SELECT max(message_id) FROM f.part WHERE id <= '{last}');
             INSERT OR IGNORE INTO part SELECT * FROM f.part WHERE id <= '{last}';",
            whole.display()
        ),
    );
}

/// `panes` are OpenCode agents in the folder of the fixture, read as the
/// bot reads them; the path of their database, before the tool turn.
fn opencode(t: &mut T, panes: &[&str]) -> PathBuf {
    let mut herdr = t.herdr.0.borrow_mut();
    for pane in panes {
        herdr.kinds.insert((*pane).into(), "opencode".into());
        herdr.cwd.insert((*pane).into(), OPENCODE_CWD.into());
    }
    drop(herdr);
    let home = t.dir.path().join("home");
    let db = home.join(".local/share/opencode/opencode-stable.db");
    opencode_db(&db);
    t.bot.deps_mut().answer = read_in(home);
    db
}

#[test]
fn opencode_question_shows_and_a_number_answers_it() {
    let mut t = T::new();
    let mut herdr = t.herdr.0.borrow_mut();
    herdr.kinds.insert("wA:p1".into(), "opencode".into());
    herdr.cwd.insert("wA:p1".into(), "/tmp/hm-oc-q/work".into());
    drop(herdr);
    let home = t.dir.path().join("home");
    let db = home.join(".local/share/opencode/opencode-stable.db");
    fs::create_dir_all(db.parent().expect("a directory")).expect("mkdir");
    // OpenCode 1.15.10 asked this in a real run, and waits on it
    fs::write(&db, include_bytes!("../fixtures/opencode/question.db")).expect("write");
    t.bot.deps_mut().answer = read_in(home);
    t.working_then("blocked", "wA:p1");
    let asked = t.last_msg();
    assert!(
        asked.contains("Which color do you like best?") && asked.contains("3. blue"),
        "{asked}"
    );
    t.tell("2");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "2"])]
    );
}

#[test]
fn opencode_turn_posts_progress_and_its_last_message() {
    let mut t = T::new();
    let db = opencode(&mut t, &["wA:p1"]);
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Read the note please");
    t.set("wA:p1", "working");
    t.poll();
    grow(&db, FIRST_STEP);
    t.poll();
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    grow(&db, "prt_~");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(
        t.new_msgs(),
        [
            "I will read the file note.txt from the current directory.\n\n",
            "hello fixture"
        ]
    );
    assert_eq!(
        t.matrix.sent_key("msgtype", None)[t.start..],
        ["m.notice", "m.text"]
    );
}

#[test]
fn confined_opencode_turn_comes_from_its_data_directory() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    let state = t.dir.path().join("state/nora/opencode");
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a".into(),
        kind: Kind::parse("opencode"),
        sandbox: Some(Sandbox {
            id: "nora".into(),
            state: state.clone(),
            uploads: t.uploads().join("nora"),
            files: t.files().join("agents/nora"),
            reactions: None,
            events: None,
            wakes: None,
            status: None,
            poll: None,
        }),
        ..AgentSettings::default()
    }];
    t.said("wA:p1", &[("u1", "from elsewhere")], None);
    let db = state.join("data/opencode/opencode-stable.db");
    opencode_db(&db);
    grow(&db, "prt_~");
    t.working_then("idle", "wA:p1");
    assert_eq!(t.new_msgs(), ["hello fixture"]);
}

#[test]
fn opencode_noop_posts_nothing_and_last_shows_it() {
    let mut t = T::new();
    let db = opencode(&mut t, &["wA:p1"]);
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Anything new?");
    t.set("wA:p1", "working");
    t.poll();
    grow(&db, "prt_~");
    sql(
        &db,
        "DELETE FROM part WHERE id = 'prt_22f2c00fe001BG5Y8dmHeAeQo8';
         UPDATE part SET data = json_set(data, '$.text', 'NOOP')
           WHERE id = 'prt_22f2c7139001oHNV64KdykTD0r';",
    );
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    assert!(t.bot.state().pending.is_empty());
    t.tell("!last");
    assert_eq!(t.new_msgs(), ["NOOP"]);
}

#[test]
fn two_opencode_agents_in_one_folder_show_their_screens() {
    let mut t = T::new();
    let db = opencode(&mut t, &["wA:p1", "wA:p2"]);
    grow(&db, "prt_~");
    t.set("wA:p1", "idle");
    t.set("wA:p2", "idle");
    t.poll();
    t.tell("!attach wA:p1");
    t.tell("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.last_msg(), "screen of wA:p1");
}

#[test]
fn two_pi_agents_in_one_folder_show_their_screens() {
    let mut t = T::new();
    pi(&mut t);
    let mut herdr = t.herdr.0.borrow_mut();
    herdr.kinds.insert("wA:p2".into(), "pi".into());
    herdr.cwd.insert("wA:p2".into(), "/w/a/".into());
    drop(herdr);
    t.set("wA:p1", "idle");
    t.set("wA:p2", "idle");
    t.poll();
    t.tell("!attach wA:p1");
    t.tell("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.last_msg(), "screen of wA:p1");
}
