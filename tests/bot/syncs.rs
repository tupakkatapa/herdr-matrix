//! Syncs on threads of their own: what came is handled in today's order,
//! and `since` moves only as far as the state file holds it.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

use crate::fakes::{OWNER, T, c, msg};
use herdr_matrix::bot::MIN_TICK;
use herdr_matrix::matrix::SYNC_WAIT;
use serde_json::{Value, json};

/// The `since` of the bot in the state file.
fn saved_since(t: &T) -> Option<String> {
    let saved: Value =
        serde_json::from_slice(&fs::read(t.state_path()).expect("read")).expect("JSON");
    saved["since"].as_str().map(str::to_owned)
}

/// The `since` of the sync of the bot that runs.
fn running_since(log: &RefCell<crate::fakes::SyncLog>) -> Option<String> {
    let log = log.borrow();
    log.running
        .get(&None)
        .and_then(|(job, _)| job.since.clone())
}

#[test]
fn batch_that_came_is_saved_before_the_agent_gets_it() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let syncs = t.sync_threads(0.0);
    let at_prompt = Rc::new(RefCell::new(Vec::new()));
    let (seen, path) = (Rc::clone(&at_prompt), t.state_path());
    t.herdr.0.borrow_mut().hook = Some(Box::new(move |args: &[&str]| {
        if args[..2] == ["agent", "prompt"] {
            let saved: Value =
                serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
            seen.borrow_mut().push(saved["since"].clone());
        }
    }));
    t.sync();
    assert!(t.herdr.did("prompt").is_empty());
    assert_eq!(running_since(&syncs).as_deref(), Some("n"));
    t.queue(msg(&t.room, "hi", OWNER, t.ts(), &json!({})));
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "hi"])]
    );
    assert_eq!(*at_prompt.borrow(), [json!("n2")]);
    assert_eq!(running_since(&syncs).as_deref(), Some("n2"));
    let running = syncs.borrow().running[&None].0.wait;
    assert_eq!(running, SYNC_WAIT);
}

#[test]
fn sync_brings_what_the_homeserver_had_when_it_ended_and_the_next_brings_the_rest() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let syncs = t.sync_threads(1.0);
    t.sync();
    t.advance(1.0);
    t.bot.pace();
    t.queue(msg(&t.room, "hi", OWNER, t.ts(), &json!({})));
    t.sync();
    assert!(t.herdr.did("prompt").is_empty());
    t.advance(1.0);
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "hi"])]
    );
    let sinces: Vec<Option<String>> = syncs
        .borrow()
        .taken
        .iter()
        .map(|(job, _)| job.since.clone())
        .collect();
    assert_eq!(sinces, [Some("n".to_owned()), Some("n".to_owned())]);
    assert_eq!(t.bot.state().since.as_deref(), Some("n2"));
}

#[test]
fn sync_that_came_with_events_brings_the_tick_soon_and_an_empty_one_does_not() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.sync_threads(1.0);
    t.sync();
    t.advance(1.0);
    assert_eq!(t.bot.pace().tick, SYNC_WAIT);
    t.sync();
    t.queue(msg(&t.room, "hi", OWNER, t.ts(), &json!({})));
    t.advance(1.0);
    assert_eq!(t.bot.pace().tick, MIN_TICK);
}

#[test]
fn step_starts_the_next_sync_after_an_empty_one_without_a_tick() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let syncs = t.sync_threads(1.0);
    t.sync();
    t.advance(1.0);
    t.queue(json!({"next_batch": "n9"}));
    let herdr = t.herdr.calls().len();
    t.bot.call_step();
    assert_eq!(t.herdr.calls().len(), herdr);
    assert_eq!(syncs.borrow().taken.len(), 1);
    let running = syncs
        .borrow()
        .running
        .get(&None)
        .map(|(job, _)| job.since.clone());
    assert_eq!(running, Some(Some("n9".to_owned())));
}

#[test]
fn homeserver_that_answers_each_sync_at_once_with_nothing_is_not_asked_in_a_loop() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let syncs = t.sync_threads(0.0);
    let (clock, start) = (t.clock.clone(), t.now());
    let from = t.matrix.calls().len();
    let t = RefCell::new(t);
    let (mut woken, mut waits) = (0, 0);
    herdr_matrix::app::serve(
        &mut || t.borrow_mut().bot.tick(),
        &mut || t.borrow_mut().bot.call_step(),
        &mut || t.borrow_mut().bot.pace(),
        &|_| {},
        // Each sync that ended wakes the loop once
        &mut |wait| {
            waits += 1;
            let ended = syncs.borrow().ended;
            if ended > woken {
                woken = ended;
            } else {
                clock.set(clock.get() + wait.as_secs_f64());
            }
            clock.get() - start < 5.0 && waits < 10_000
        },
        &|| Duration::from_secs_f64(clock.get() - start),
    );
    let t = t.into_inner();
    let asked = t.matrix.calls()[from..]
        .iter()
        .filter(|c| c.1 == "/sync")
        .count();
    assert!(asked <= 10, "{asked}");
}

#[test]
fn failed_save_starts_the_batch_again_from_the_saved_since() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let syncs = t.sync_threads(0.0);
    t.sync();
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    fs::create_dir(&tmp).expect("mkdir");
    let batch = msg(&t.room, "hi", OWNER, t.ts(), &json!({}));
    t.queue(batch.clone());
    assert!(t.bot.sync().is_err());
    assert!(t.herdr.did("prompt").is_empty());
    assert_eq!(t.bot.state().since.as_deref(), Some("n"));
    assert_eq!(running_since(&syncs).as_deref(), Some("n"));
    fs::remove_dir(&tmp).expect("rmdir");
    t.queue(batch);
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "hi"])]
    );
    assert_eq!(saved_since(&t).as_deref(), Some("n2"));
}

#[test]
fn sync_from_a_since_that_moved_on_is_dropped() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let syncs = t.sync_threads(0.0);
    t.sync();
    t.queue(msg(&t.room, "hi", OWNER, t.ts(), &json!({})));
    t.bot.state_mut().since = Some("later".into());
    t.sync();
    assert!(t.herdr.did("prompt").is_empty());
    assert_eq!(t.bot.state().since.as_deref(), Some("later"));
    assert_eq!(running_since(&syncs).as_deref(), Some("later"));
}

#[test]
fn own_chat_syncs_long_on_its_own_and_waits_after_a_failure() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let syncs = t.sync_threads(0.0);
    t.sync();
    let user = Some(chat.user.clone());
    let job = syncs.borrow().running[&user].0.clone();
    assert_eq!((job.since, job.wait), (chat.since.clone(), SYNC_WAIT));
    t.matrix.0.borrow_mut().broken.insert(chat.user.clone());
    t.sync();
    assert!(!syncs.borrow().running.contains_key(&user));
    assert!(t.log_lines().contains(&format!(
        "error: sync {}: cannot reach the homeserver: sync failed",
        chat.user
    )));
    t.matrix.0.borrow_mut().broken.clear();
    t.advance(3.0);
    t.sync();
    assert!(syncs.borrow().running.contains_key(&user));
}

#[test]
fn sync_of_an_own_chat_that_ended_goes_and_does_not_keep_the_ticks_fast() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let syncs = t.sync_threads(1.0);
    t.sync();
    let user = Some(chat.user.clone());
    assert!(syncs.borrow().running.contains_key(&user));
    t.gone("wA:p1");
    assert!(!t.bot.state().own_chats.contains_key("wA:p1"));
    t.sync();
    assert!(!syncs.borrow().running.contains_key(&user));
    assert_eq!(t.bot.pace().tick, SYNC_WAIT);
}

#[test]
fn failed_sync_starts_again_from_the_old_since_and_prompts_once_after_the_repair() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.sync_threads(0.0);
    t.queue(msg(&t.room, "hi", OWNER, t.ts(), &json!({})));
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into(), "/versions".into()];
    let err = t.bot.sync().expect_err("the sync failed").to_string();
    assert_eq!(err, "cannot reach the homeserver: /sync failed");
    assert_eq!(t.bot.state().since.as_deref(), Some("n"));
    // The next sync failed at once, before the repair
    let calls = t.matrix.0.borrow().calls.clone();
    let (_, _, _, query) = calls.iter().rfind(|c| c.1 == "/sync").expect("a sync");
    assert!(query.contains(&("since".into(), "n".into())), "{query:?}");
    assert!(t.herdr.did("prompt").is_empty());
    t.matrix.0.borrow_mut().refuse.clear();
    // The homeserver answers: the old failure goes, and the sync it
    // starts brings the message
    t.sync();
    assert!(t.herdr.did("prompt").is_empty());
    t.sync();
    assert_eq!(t.bot.state().since.as_deref(), Some("n2"));
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "hi"])]
    );
}

#[test]
fn failed_sync_asks_only_whether_the_homeserver_answers() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.sync_threads(0.0);
    t.sync();
    t.matrix.0.borrow_mut().calls.clear();
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into()];
    assert!(t.bot.sync().is_ok());
    let calls = t.matrix.0.borrow().calls.clone();
    let wait = SYNC_WAIT.as_millis().to_string();
    let syncs: Vec<_> = calls.iter().filter(|c| c.1 == "/sync").collect();
    assert!(!syncs.is_empty());
    // Each sync is a sync thread's, which waits
    for (_, _, _, query) in syncs {
        assert!(
            query.contains(&("timeout".into(), wait.clone())),
            "{query:?}"
        );
    }
    let probes = calls.iter().filter(|c| c.1 == "/_matrix/client/versions");
    assert_eq!(probes.count(), 1);
}

#[test]
fn homeserver_is_asked_once_per_failed_tick_and_a_dropped_failure_is_logged() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.sync_threads(0.0);
    t.sync();
    t.clear_log();
    t.matrix.0.borrow_mut().calls.clear();
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into()];
    let probes = |t: &T| {
        let calls = t.matrix.0.borrow().calls.clone();
        calls
            .iter()
            .filter(|c| c.1 == "/_matrix/client/versions")
            .count()
    };
    assert!(t.bot.sync().is_ok());
    assert_eq!(
        t.log_lines(),
        ["sync: dropped an old failure: cannot reach the homeserver: /sync failed"]
    );
    assert_eq!(probes(&t), 1);
    // The answer holds for the next failure, which fails the tick
    assert!(t.bot.sync().is_err());
    assert_eq!(probes(&t), 1);
    assert!(t.bot.sync().is_err());
    assert_eq!(probes(&t), 2);
}

#[test]
fn sync_that_fails_while_the_homeserver_answers_fails_the_tick() {
    // Such as a token that the homeserver no longer takes: the tick fails,
    // so the wait grows, until a sync comes
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.sync_threads(0.0);
    t.sync();
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into()];
    assert!(t.bot.sync().is_ok());
    assert!(t.bot.sync().is_err());
    assert!(t.bot.sync().is_err());
    // The sync that failed before the repair still counts; one that comes
    // ends it
    t.matrix.0.borrow_mut().refuse.clear();
    assert!(t.bot.sync().is_err());
    t.sync();
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into()];
    assert!(t.bot.sync().is_ok());
}
