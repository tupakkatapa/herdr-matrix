//! What the bot sees of the owner in the chats of the agents, from its
//! syncs, and the file it writes for each agent.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::fakes::{BOT, OWNER, T, ms};
use herdr_matrix::bot::{AgentSettings, Sandbox};
use herdr_matrix::seen::{File, FileReceipt, Presence, Typing};
use herdr_matrix::state::Chat;
use serde_json::{Value, json};

const STRANGER: &str = "@mallory:example.org";

/// What the file at `path` holds.
fn read(path: &Path) -> File {
    serde_json::from_slice(&fs::read(path).expect("a file")).expect("JSON")
}

/// The file of the agent in `pane` that is not confined.
fn of_pane(t: &T, pane: &str) -> PathBuf {
    t.files().join("seen").join(format!("{pane}.json"))
}

/// A sync of `room`: its timeline, its ephemeral events, and presence.
fn batch(room: &str, timeline: &Value, ephemeral: &Value, presence: &Value) -> Value {
    json!({"next_batch": "n9", "presence": {"events": presence},
        "rooms": {"join": {room: {"timeline": {"prev_batch": "p0", "events": timeline},
            "ephemeral": {"events": ephemeral}}}}})
}

/// Gives `batch` to the sync of the main chat, or of the own chat `chat`,
/// and lets the bot sync, then poll.
fn deliver(t: &mut T, chat: Option<&Chat>, batch: Value) {
    match chat {
        Some(chat) => t
            .matrix
            .0
            .borrow_mut()
            .user_syncs
            .entry(chat.user.clone())
            .or_default()
            .push(batch),
        None => t.queue(batch),
    }
    t.sync();
    t.poll();
}

fn message(id: &str, sender: &str, ts: i64) -> Value {
    json!({"type": "m.room.message", "event_id": id, "sender": sender, "origin_server_ts": ts,
        "content": {"msgtype": "m.notice", "body": "hi"}})
}

fn reaction(id: &str, sender: &str, ts: i64) -> Value {
    json!({"type": "m.reaction", "event_id": id, "sender": sender, "origin_server_ts": ts,
        "content": {"m.relates_to": {"rel_type": "m.annotation", "event_id": "$x", "key": "👍"}}})
}

fn receipt(event: &str, user: &str, ts: i64) -> Value {
    json!({"type": "m.receipt", "content": {event: {"m.read": {user: {"ts": ts}}}}})
}

fn typing(users: &[&str]) -> Value {
    json!({"type": "m.typing", "content": {"user_ids": users}})
}

fn presence(user: &str, presence: &str, ago: f64) -> Value {
    json!({"type": "m.presence", "sender": user, "content": {"presence": presence,
        "last_active_ago": ms(ago), "currently_active": presence == "online"}})
}

/// The confined agent `nora` of `ws/a`, which `!new a` started in
/// `wN:p1`, with an own chat with `chat`; its folder of files.
fn nora(t: &mut T, chat: bool) -> PathBuf {
    let cwd = t.dir.path().join("ws/a");
    fs::create_dir_all(&cwd).expect("mkdir");
    let cwd = cwd.to_string_lossy().into_owned();
    let files = confined(t, &cwd, chat);
    start_nora(t, &cwd);
    files
}

/// The confined agent `nora` in `cwd`, with an own chat as soon as the bot
/// sees it with `chat`; its folder of files.
fn confined(t: &mut T, cwd: &str, chat: bool) -> PathBuf {
    let files = t.files().join("agents/nora");
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: cwd.into(),
        chat,
        sandbox: Some(Sandbox {
            id: "nora".into(),
            state: t.dir.path().join("state/nora/claude"),
            uploads: t.uploads().join("nora"),
            files: files.clone(),
            reactions: None,
            events: None,
            wakes: None,
            status: None,
            poll: None,
        }),
        ..AgentSettings::default()
    }];
    files
}

/// `!new a` starts `nora` in `wN:p1`, which works in `cwd` and is ready.
fn start_nora(t: &mut T, cwd: &str) {
    t.tell("!new a");
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wN:p1".into(), cwd.into());
    t.set("wN:p1", "idle");
    t.poll();
    t.poll();
}

/// Agents idle in their panes, each in its folder.
fn agents(t: &mut T, panes: &[(&str, &str)]) {
    for (pane, cwd) in panes {
        t.set(pane, "idle");
        t.herdr
            .0
            .borrow_mut()
            .cwd
            .insert((*pane).into(), (*cwd).into());
    }
    t.poll();
}

#[test]
fn main_chat_shows_the_owner_to_each_agent_without_a_chat_of_its_own() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a"), ("wB:p1", "/w/b")]);
    assert_eq!(read(&of_pane(&t, "wA:p1")), File::default());
    let (room, start) = (t.room.clone(), t.now());
    let said = t.ts();
    t.advance(10.0);
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([
                message("$b1", BOT, said - 1000),
                reaction("$o1", OWNER, said)
            ]),
            &json!([receipt("$b1", OWNER, ms(start + 5.0)), typing(&[OWNER])]),
            &json!([presence(OWNER, "online", 3.0)]),
        ),
    );
    let now = t.now();
    let want = File {
        own: false,
        message: Some(start),
        receipt: Some(FileReceipt {
            event: "$b1".into(),
            ts: start + 5.0,
            newest: Some(true),
        }),
        presence: Some(Presence {
            presence: "online".into(),
            last_active: Some(now - 3.0),
            currently_active: Some(true),
            got: now,
        }),
        typing: Some(Typing {
            now: true,
            since: now,
        }),
    };
    assert_eq!(read(&of_pane(&t, "wA:p1")), want);
    assert_eq!(read(&of_pane(&t, "wB:p1")), want);
    t.advance(10.0);
    let later = t.ts();
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([message("$b2", BOT, later)]),
            &json!([receipt("$b2", STRANGER, later), typing(&[OWNER, STRANGER])]),
            &json!([presence(STRANGER, "offline", 1.0)]),
        ),
    );
    let newer = File {
        receipt: Some(FileReceipt {
            newest: Some(false),
            ..want.receipt.clone().expect("a receipt")
        }),
        ..want.clone()
    };
    assert_eq!(read(&of_pane(&t, "wA:p1")), newer);
    t.advance(10.0);
    deliver(
        &mut t,
        None,
        batch(&room, &json!([]), &json!([typing(&[STRANGER])]), &json!([])),
    );
    assert_eq!(
        read(&of_pane(&t, "wA:p1")).typing,
        Some(Typing {
            now: false,
            since: t.now(),
        })
    );
}

#[test]
fn own_chat_shows_the_owner_there_and_a_confined_agent_reads_it_in_its_files() {
    let mut t = T::new();
    let files = nora(&mut t, true);
    agents(&mut t, &[("wB:p1", "/w/b")]);
    let chat = t.bot.state().own_chats["wN:p1"].clone();
    let (room, said) = (t.room.clone(), t.ts());
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([reaction("$m1", OWNER, said)]),
            &json!([]),
            &json!([presence(OWNER, "unavailable", 60.0)]),
        ),
    );
    t.advance(5.0);
    let in_own = t.ts();
    deliver(
        &mut t,
        Some(&chat),
        batch(
            &chat.room,
            &json!([
                message("$c1", &chat.user, in_own),
                reaction("$o1", OWNER, in_own)
            ]),
            &json!([receipt("$c1", OWNER, in_own)]),
            &json!([presence(OWNER, "online", 0.0)]),
        ),
    );
    let own = read(&files.join("seen.json"));
    assert!(own.own);
    assert_eq!(own.message, Some(t.now()));
    assert_eq!(
        own.receipt.map(|r| (r.event, r.newest)),
        Some(("$c1".into(), Some(true)))
    );
    assert_eq!(own.presence.map(|p| p.presence), Some("unavailable".into()));
    assert!(!of_pane(&t, "wN:p1").exists());
    let main = read(&of_pane(&t, "wB:p1"));
    assert!(!main.own);
    assert_eq!(main.message, Some(t.now() - 5.0));
    assert_eq!(main.receipt, None);
}

#[test]
fn restart_keeps_the_message_the_receipt_and_the_presence() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a")]);
    let (room, said) = (t.room.clone(), t.ts());
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([message("$b1", BOT, said), reaction("$o1", OWNER, said)]),
            &json!([]),
            &json!([]),
        ),
    );
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([]),
            &json!([receipt("$b1", OWNER, said), typing(&[OWNER])]),
            &json!([presence(OWNER, "online", 0.0)]),
        ),
    );
    let before = read(&of_pane(&t, "wA:p1"));
    assert!(before.message.is_some() && before.receipt.is_some() && before.presence.is_some());
    assert!(before.typing.is_some());
    fs::remove_file(of_pane(&t, "wA:p1")).expect("rm");
    t.bot = t.make();
    t.poll();
    assert_eq!(
        read(&of_pane(&t, "wA:p1")),
        File {
            typing: None,
            ..before
        }
    );
}

#[test]
fn file_of_a_confined_agent_comes_again_after_the_purge_of_its_files() {
    let mut t = T::new();
    let path = nora(&mut t, false).join("seen.json");
    let before = read(&path);
    let old = SystemTime::now() - Duration::from_hours(31 * 24);
    fs::File::options()
        .write(true)
        .open(&path)
        .expect("open")
        .set_modified(old)
        .expect("utime");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock")
        .as_secs_f64();
    t.clock.set(now);
    t.bot.tick().expect("tick");
    assert!(!path.exists());
    t.advance(3.0);
    t.bot.tick().expect("tick");
    assert_eq!(read(&path), before);
}

#[test]
fn receipt_after_the_newest_message_of_the_bot_reads_it() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a")]);
    let (room, at) = (t.room.clone(), t.ts());
    let state = json!({"type": "m.room.topic", "event_id": "$s1", "sender": OWNER,
        "state_key": "", "origin_server_ts": at, "content": {"topic": "x"}});
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([message("$b1", BOT, at), reaction("$o1", OWNER, at)]),
            &json!([]),
            &json!([]),
        ),
    );
    let newest = |t: &T| {
        read(&of_pane(t, "wA:p1"))
            .receipt
            .map(|r| (r.event, r.newest))
    };
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([state]),
            &json!([receipt("$o1", OWNER, at + 1)]),
            &json!([]),
        ),
    );
    assert_eq!(newest(&t), Some(("$o1".into(), Some(true))));
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([]),
            &json!([receipt("$s1", OWNER, at + 2)]),
            &json!([]),
        ),
    );
    assert_eq!(newest(&t), Some(("$s1".into(), Some(true))));
    let threaded = json!({"type": "m.receipt", "content": {"$b0": {"m.read": {
        OWNER: {"ts": at + 3, "thread_id": "$root"}}}}});
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([message("$b2", BOT, at + 4)]),
            &json!([threaded]),
            &json!([]),
        ),
    );
    assert_eq!(newest(&t), Some(("$s1".into(), Some(false))));
    deliver(
        &mut t,
        None,
        batch(
            &room,
            &json!([]),
            &json!([receipt("$o1", OWNER, at + 5)]),
            &json!([]),
        ),
    );
    assert_eq!(newest(&t), Some(("$o1".into(), Some(false))));
}

#[test]
fn file_that_went_is_written_again_at_the_next_poll() {
    let mut t = T::new();
    let path = nora(&mut t, false).join("seen.json");
    let before = read(&path);
    fs::remove_file(&path).expect("rm");
    t.poll();
    assert_eq!(read(&path), before);
}

#[test]
fn only_the_pane_the_bot_started_for_a_confined_agent_gets_its_file() {
    let mut t = T::new();
    let files = nora(&mut t, true);
    assert!(t.bot.state().own_chats.contains_key("wN:p1"));
    let cwd = t.dir.path().join("ws/a");
    agents(&mut t, &[("wX:p1", cwd.to_str().expect("UTF-8"))]);
    t.poll();
    assert!(read(&files.join("seen.json")).own);
    assert!(!read(&of_pane(&t, "wX:p1")).own);
    assert!(!of_pane(&t, "wN:p1").exists());
}

#[test]
fn file_of_a_pane_goes_once_the_pane_is_gone_for_a_while() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a"), ("wB:p1", "/w/b")]);
    let (a, b) = (of_pane(&t, "wA:p1"), of_pane(&t, "wB:p1"));
    assert!(a.exists() && b.exists());
    t.herdr.remove("wA:p1");
    t.advance(3.0);
    t.poll();
    assert!(a.exists(), "a pane missing for a moment keeps its file");
    t.set("wA:p1", "idle");
    t.poll();
    t.gone("wA:p1");
    assert!(!a.exists());
    assert!(b.exists());
}
