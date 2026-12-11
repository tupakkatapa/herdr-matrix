//! The status of each agent: a pinned notice in its chat that each next
//! status edits in place.

use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use crate::fakes::{BOT, OWNER, PINS, T};
use herdr_matrix::bot::{AgentSettings, Sandbox};
use herdr_matrix::inbox::{StatusEntry, queue_status};
use herdr_matrix::matrix::quote;
use serde_json::{Value, json};

/// Queues in `dir` what `herdr-matrix status` queues in `pane`.
fn queue(t: &T, dir: &Path, pane: &str, text: Option<&str>) {
    let entry = StatusEntry {
        pane: pane.into(),
        text: text.map(str::to_owned),
        at: t.now(),
    };
    queue_status(dir, &entry).expect("queued");
}

/// The agent in `wA:p1` sets its status to `text`, and the bot takes it.
fn status(t: &mut T, text: Option<&str>) {
    queue(t, &t.status(), "wA:p1", text);
    t.bot.local().expect("local");
}

/// The pins the bot put in `room`, each as who put them.
fn pins(t: &T, room: &str) -> Vec<(Value, String)> {
    let path = format!("/rooms/{}/state/{PINS}/", quote(room));
    t.matrix
        .calls()
        .into_iter()
        .filter(|c| c.0 == "PUT" && c.1 == path)
        .map(|c| {
            let who = c.3.iter().find(|(k, _)| k == "user_id");
            let who = who.map_or(BOT.to_owned(), |(_, v)| v.clone());
            (c.2.expect("a body"), who)
        })
        .collect()
}

/// The messages the bot sent in `room`.
fn sent(t: &T, room: &str) -> Vec<Value> {
    let path = format!("/rooms/{}/send/m.room.message/", quote(room));
    t.matrix
        .calls()
        .into_iter()
        .filter(|c| c.0 == "PUT" && c.1.starts_with(&path))
        .map(|c| c.2.expect("a body"))
        .collect()
}

/// The room has the pin `$old` already.
fn pinned_before(t: &T) {
    t.matrix.0.borrow_mut().state.insert(
        t.room.clone(),
        vec![json!({"type": PINS, "state_key": "", "content": {"pinned": ["$old"]}})],
    );
}

fn idle(t: &mut T) {
    t.set("wA:p1", "idle");
    t.poll();
}

fn status_event(t: &T) -> String {
    t.bot.state().status[0].event.clone()
}

#[test]
fn first_status_posts_a_notice_and_pins_it_beside_the_pins_there() {
    let mut t = T::new();
    idle(&mut t);
    pinned_before(&t);
    status(&mut t, Some("Planning *today*."));
    let posted = sent(&t, &t.room);
    let last = posted.last().expect("a status");
    assert_eq!(last["msgtype"], "m.notice");
    assert_eq!(last["body"], "repo-wA status: Planning today.");
    assert_eq!(
        last["formatted_body"],
        "<b>repo-wA status:</b> Planning <em>today</em>."
    );
    assert!(last.get("m.relates_to").is_none(), "{last}");
    let event = t.matrix.last_id();
    assert_eq!(status_event(&t), event);
    assert_eq!(
        pins(&t, &t.room),
        [(json!({"pinned": ["$old", event]}), BOT.to_owned())]
    );
    assert_eq!(fs::read_dir(t.status()).expect("list").count(), 0);
}

#[test]
fn next_status_edits_the_notice_in_place() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("One."));
    let event = status_event(&t);
    let before = sent(&t, &t.room).len();
    status(&mut t, Some("Two."));
    let posted = sent(&t, &t.room);
    assert_eq!(posted.len(), before + 1);
    let edit = posted.last().expect("an edit");
    assert_eq!(edit["msgtype"], "m.notice");
    assert_eq!(edit["body"], "* repo-wA status: Two.");
    assert_eq!(
        edit["m.new_content"],
        json!({"msgtype": "m.notice", "body": "repo-wA status: Two.",
               "format": "org.matrix.custom.html",
               "formatted_body": "<b>repo-wA status:</b> Two."})
    );
    assert_eq!(
        edit["m.relates_to"],
        json!({"rel_type": "m.replace", "event_id": event})
    );
    assert_eq!(status_event(&t), event);
    assert_eq!(pins(&t, &t.room).len(), 1);
}

#[test]
fn clear_unpins_the_notice_and_redacts_it() {
    let mut t = T::new();
    idle(&mut t);
    pinned_before(&t);
    status(&mut t, Some("Busy."));
    let event = status_event(&t);
    status(&mut t, None);
    assert_eq!(
        pins(&t, &t.room).last(),
        Some(&(json!({"pinned": ["$old"]}), BOT.to_owned()))
    );
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), event)]);
    assert!(t.bot.state().status.is_empty());
    status(&mut t, None);
    assert_eq!(t.matrix.redactions().len(), 1);
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "wA:p1 status: none to clear")
    );
}

#[test]
fn status_in_an_own_chat_is_of_its_contact() {
    let mut t = T::new();
    idle(&mut t);
    let chat = t.spawn("wA:p1", "repo-wA");
    status(&mut t, Some("Here."));
    let event = status_event(&t);
    assert_eq!(t.bot.state().status[0].room, chat.room);
    assert_eq!(
        sent(&t, &chat.room).last().expect("a status")["body"],
        "repo-wA status: Here."
    );
    assert_eq!(
        pins(&t, &chat.room),
        [(json!({"pinned": [event]}), chat.user.clone())]
    );
}

#[test]
fn status_survives_a_restart() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("Before."));
    let event = status_event(&t);
    t.bot = t.make();
    status(&mut t, Some("After."));
    let edit = sent(&t, &t.room).pop().expect("an edit");
    assert_eq!(edit["m.relates_to"]["event_id"], event.as_str());
    assert_eq!(pins(&t, &t.room).len(), 1);
}

#[test]
fn pin_without_the_power_level_is_skipped_and_said_once() {
    let mut t = T::new();
    idle(&mut t);
    let levels = json!({"type": "m.room.power_levels", "state_key": "",
        "content": {"users": {OWNER: 100}, "events": {PINS: 50}}});
    t.matrix
        .0
        .borrow_mut()
        .state
        .insert(t.room.clone(), vec![levels]);
    status(&mut t, Some("One."));
    let said = "Could not pin the status: pins need power level 50, and @herdr:example.org has 0. It shows unpinned.";
    assert_eq!(t.new_msgs().last().map(String::as_str), Some(said));
    assert!(pins(&t, &t.room).is_empty());
    assert!(t.log_lines().iter().any(|l| l.starts_with(&format!(
        "status not pinned in {}: pins need power level 50",
        t.room
    ))));
    status(&mut t, Some("Two."));
    status(&mut t, None);
    status(&mut t, Some("Three."));
    assert_eq!(t.new_msgs().iter().filter(|m| *m == said).count(), 1);
    let edits = sent(&t, &t.room);
    assert!(edits.iter().any(|e| e["body"] == "* repo-wA status: Two."));
    assert!(pins(&t, &t.room).is_empty());
}

/// The bot made the main chat, of the room version `version`, and the
/// power levels there do not list it.
fn made_by_the_bot(t: &T, version: Option<&str>) {
    let levels = json!({"type": "m.room.power_levels", "state_key": "",
        "content": {"users": {OWNER: 100}, "state_default": 50}});
    let room = t.room.clone();
    let mut s = t.matrix.0.borrow_mut();
    s.state.insert(room.clone(), vec![levels]);
    s.creators.insert(room.clone(), BOT.into());
    if let Some(version) = version {
        s.versions.insert(room, version.into());
    }
}

#[test]
fn creator_whom_the_levels_do_not_list_pins_from_room_version_12() {
    for version in ["12", "13"] {
        let mut t = T::new();
        idle(&mut t);
        made_by_the_bot(&t, Some(version));
        status(&mut t, Some("Mine."));
        assert_eq!(pins(&t, &t.room).len(), 1, "{version}");
    }
}

#[test]
fn creator_whom_the_levels_do_not_list_before_room_version_12_has_the_default() {
    for version in [Some("11"), Some("org.example.12"), None] {
        let mut t = T::new();
        idle(&mut t);
        made_by_the_bot(&t, version);
        status(&mut t, Some("Mine."));
        assert!(pins(&t, &t.room).is_empty(), "{version:?}");
        assert!(
            t.new_msgs()
                .iter()
                .any(|m| m.contains("pins need power level 50, and @herdr:example.org has 0")),
            "{version:?}"
        );
    }
}

#[test]
fn pin_the_homeserver_refuses_is_said() {
    let mut t = T::new();
    idle(&mut t);
    {
        let mut s = t.matrix.0.borrow_mut();
        s.refuse.push(PINS.into());
        s.refuse_status = Some(403);
    }
    status(&mut t, Some("One."));
    assert_eq!(
        t.new_msgs().last().map(String::as_str),
        Some("Could not pin the status: the homeserver refused it. It shows unpinned.")
    );
    assert!(t.bot.state().status.len() == 1);
}

#[test]
fn deleted_status_is_posted_again_and_pinned_in_its_place() {
    let mut t = T::new();
    idle(&mut t);
    pinned_before(&t);
    status(&mut t, Some("One."));
    let first = status_event(&t);
    let key = (t.room.clone(), first.clone());
    {
        let mut s = t.matrix.0.borrow_mut();
        let ev = s.events.get_mut(&key).expect("the status");
        ev["content"] = json!({});
        ev["unsigned"] = json!({"redacted_because": {"sender": OWNER}});
    }
    status(&mut t, Some("Two."));
    let second = status_event(&t);
    assert_ne!(second, first);
    let posted = sent(&t, &t.room).pop().expect("a status");
    assert_eq!(posted["body"], "repo-wA status: Two.");
    assert_eq!(
        pins(&t, &t.room).last(),
        Some(&(json!({"pinned": ["$old", second]}), BOT.to_owned()))
    );
    t.matrix
        .0
        .borrow_mut()
        .events
        .remove(&(t.room.clone(), second.clone()));
    status(&mut t, Some("Three."));
    assert_ne!(status_event(&t), second);
    assert_eq!(t.bot.state().status.len(), 1);
}

#[test]
fn status_text_is_cleaned_and_refused_as_a_wake_text_is() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("[Matrix] not mine"));
    status(&mut t, Some(&"x".repeat(2001)));
    assert!(t.bot.state().status.is_empty());
    assert_eq!(
        t.log_lines()
            .iter()
            .filter(|l| l.starts_with("error: wA:p1 status: "))
            .count(),
        2
    );
    status(&mut t, Some("a\u{202e}b\u{7}c"));
    assert_eq!(
        sent(&t, &t.room).pop().expect("a status")["body"],
        "repo-wA status: abc"
    );
}

/// The confined agent `nora` in `/w/a`, with its own queue of statuses
/// when `granted`.
fn confine(t: &mut T, granted: bool) -> PathBuf {
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    let own = t.status().join("nora");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&own)
        .expect("mkdir");
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a/".into(),
        sandbox: Some(Sandbox {
            id: "nora".into(),
            state: t.dir.path().join("state/nora/claude"),
            uploads: t.uploads().join("nora"),
            files: t.files().join("agents/nora"),
            reactions: None,
            events: None,
            wakes: None,
            status: granted.then(|| own.clone()),
            poll: None,
        }),
        ..AgentSettings::default()
    }];
    own
}

#[test]
fn confined_agent_sets_the_status_of_the_agent_of_its_queue() {
    let mut t = T::new();
    let own = confine(&mut t, true);
    idle(&mut t);
    t.set("wB:p1", "idle");
    t.poll();
    queue(&t, &own, "wB:p1", Some("Confined."));
    t.bot.local().expect("local");
    assert_eq!(
        sent(&t, &t.room).pop().expect("a status")["body"],
        "repo-wA status: Confined."
    );
    assert_eq!(t.bot.state().status[0].owner, "nora");
    queue(&t, &t.status(), "wA:p1", Some("Shared."));
    t.bot.local().expect("local");
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "status for \"wA:p1\" dropped: status is off for this agent")
    );
    assert_eq!(pins(&t, &t.room).len(), 1);
}

#[test]
fn confined_agent_without_the_grant_sets_none() {
    let mut t = T::new();
    confine(&mut t, false);
    idle(&mut t);
    queue(&t, &t.status(), "wA:p1", Some("Shared."));
    t.bot.local().expect("local");
    assert!(t.bot.state().status.is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "status for \"wA:p1\" dropped: status is off for this agent")
    );
}

#[test]
fn agent_with_status_off_sets_none() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a".into(),
        status: Some(false),
        ..AgentSettings::default()
    }];
    idle(&mut t);
    status(&mut t, Some("Off."));
    assert!(t.bot.state().status.is_empty());
    queue(&t, &t.status(), "wZ:p9", Some("Nobody."));
    t.bot.local().expect("local");
    let dropped: Vec<String> = t
        .log_lines()
        .into_iter()
        .filter(|l| l.starts_with("status for "))
        .collect();
    assert_eq!(
        dropped,
        [
            "status for \"wA:p1\" dropped: status is off for this agent",
            "status for \"wZ:p9\" dropped: no agent works there"
        ]
    );
}

/// Agents idle in their panes, each in its folder.
fn agents(t: &mut T, panes: &[(&str, &str)]) {
    for (pane, cwd) in panes {
        t.herdr
            .0
            .borrow_mut()
            .cwd
            .insert((*pane).into(), (*cwd).into());
        t.set(pane, "idle");
    }
    t.poll();
}

/// The agent in `pane` sets its status to `text`, and the bot takes it.
fn status_of(t: &mut T, pane: &str, text: Option<&str>) {
    queue(t, &t.status(), pane, text);
    t.bot.local().expect("local");
}

#[test]
fn notice_stays_with_its_agent_when_the_names_shift() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a")]);
    status_of(&mut t, "wA:p1", Some("First."));
    let first = status_event(&t);
    agents(&mut t, &[("wA:p2", "/w/b")]);
    status_of(&mut t, "wA:p2", Some("Second."));
    let second = t.matrix.last_id();
    assert_ne!(second, first);
    t.herdr.remove("wA:p1");
    t.poll();
    status_of(&mut t, "wA:p2", Some("Again."));
    let edit = sent(&t, &t.room).pop().expect("an edit");
    assert_eq!(edit["m.relates_to"]["event_id"], second.as_str());
    assert_eq!(edit["m.new_content"]["body"], "repo-wA status: Again.");
}

/// The homeserver fails each request whose path holds `part`, with
/// `status`, until `ok`.
fn refuse(t: &T, part: &str, status: u16) {
    let mut s = t.matrix.0.borrow_mut();
    s.refuse = vec![part.into()];
    s.refuse_status = Some(status);
}

fn ok(t: &T) {
    t.matrix.0.borrow_mut().refuse.clear();
}

#[test]
fn clear_that_fails_keeps_the_notice_for_the_next_clear() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("Busy."));
    let event = status_event(&t);
    refuse(&t, "/redact/", 500);
    status(&mut t, None);
    assert_eq!(status_event(&t), event);
    ok(&t);
    status(&mut t, None);
    assert!(t.bot.state().status.is_empty());
    assert_eq!(t.matrix.redactions().len(), 2);
}

#[test]
fn unpin_that_fails_redacts_nothing() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("Busy."));
    let event = status_event(&t);
    refuse(&t, PINS, 500);
    status(&mut t, None);
    assert!(t.matrix.redactions().is_empty());
    assert_eq!(status_event(&t), event);
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l.starts_with("error: wA:p1 status: "))
    );
    ok(&t);
    status(&mut t, None);
    assert_eq!(
        pins(&t, &t.room).last().expect("an unpin").0,
        json!({"pinned": []})
    );
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), event)]);
    assert!(t.bot.state().status.is_empty());
}

#[test]
fn status_in_a_new_chat_clears_the_notice_in_the_old_one() {
    let mut t = T::new();
    idle(&mut t);
    pinned_before(&t);
    status(&mut t, Some("In the main chat."));
    let old = status_event(&t);
    let chat = t.spawn("wA:p1", "repo-wA");
    status(&mut t, Some("In its own chat."));
    assert_eq!(
        pins(&t, &t.room).last(),
        Some(&(json!({"pinned": ["$old"]}), BOT.to_owned()))
    );
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), old)]);
    let post = &t.bot.state().status;
    assert_eq!(post.len(), 1);
    assert_eq!(post[0].room, chat.room);
    assert_eq!(
        sent(&t, &chat.room).last().expect("a status")["body"],
        "repo-wA status: In its own chat."
    );
}

#[test]
fn notice_of_an_agent_that_is_gone_for_a_while_is_cleared() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("Busy."));
    let event = status_event(&t);
    t.herdr.remove("wA:p1");
    t.poll();
    t.poll();
    t.poll();
    assert!(t.matrix.redactions().is_empty());
    t.advance(61.0);
    t.poll();
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), event)]);
    assert!(t.bot.state().status.is_empty());
}

#[test]
fn pins_are_read_again_just_before_each_change() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("Busy."));
    status(&mut t, None);
    let path = format!("/rooms/{}/state/{PINS}/", quote(&t.room));
    let calls = t.matrix.calls();
    let puts: Vec<usize> = (0..calls.len())
        .filter(|&i| calls[i].0 == "PUT" && calls[i].1 == path)
        .collect();
    assert_eq!(puts.len(), 2);
    for i in puts {
        assert_eq!(
            (calls[i - 1].0.as_str(), calls[i - 1].1.as_str()),
            ("GET", path.as_str())
        );
    }
}

#[test]
fn pin_that_failed_is_tried_again_at_the_next_status() {
    let mut t = T::new();
    idle(&mut t);
    refuse(&t, PINS, 502);
    status(&mut t, Some("One."));
    let event = status_event(&t);
    assert!(pins(&t, &t.room).is_empty());
    assert!(!t.bot.state().status[0].pinned);
    ok(&t);
    status(&mut t, Some("Two."));
    assert_eq!(
        pins(&t, &t.room),
        [(json!({"pinned": [event]}), BOT.to_owned())]
    );
    assert!(t.bot.state().status[0].pinned);
    assert!(!t.new_msgs().iter().any(|m| m.starts_with("Could not pin")));
}

#[test]
fn notice_that_the_owner_unpinned_stays_unpinned() {
    let mut t = T::new();
    idle(&mut t);
    status(&mut t, Some("One."));
    t.matrix.0.borrow_mut().state.insert(
        t.room.clone(),
        vec![json!({"type": PINS, "state_key": "", "content": {"pinned": []}})],
    );
    status(&mut t, Some("Two."));
    status(&mut t, Some("Three."));
    assert_eq!(pins(&t, &t.room).len(), 1);
    assert!(t.bot.state().status[0].pinned);
}

#[test]
fn only_the_newest_status_of_an_agent_in_one_take_is_set() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a"), ("wB:p1", "/w/b")]);
    for (pane, text) in [
        ("wA:p1", "One."),
        ("wB:p1", "Other."),
        ("wA:p1", "Two."),
        ("wA:p1", "Three."),
    ] {
        queue(&t, &t.status(), pane, Some(text));
        t.advance(0.1);
    }
    t.bot.local().expect("local");
    let bodies: Vec<Value> = sent(&t, &t.room)
        .into_iter()
        .map(|b| b["body"].clone())
        .filter(|b| b.as_str().is_some_and(|b| b.contains(" status: ")))
        .collect();
    assert_eq!(
        bodies,
        [
            json!("repo-wB status: Other."),
            json!("repo-wA status: Three.")
        ]
    );
}

#[test]
fn own_chat_that_ends_clears_its_notice_before_it_leaves() {
    let mut t = T::new();
    idle(&mut t);
    let chat = t.spawn("wA:p1", "repo-wA");
    status(&mut t, Some("Here."));
    let event = status_event(&t);
    t.tell_in(&chat, "!leave");
    assert_eq!(
        t.matrix.redactions(),
        [(chat.room.clone(), chat.user.clone(), event)]
    );
    assert!(t.bot.state().status.is_empty());
    let calls = t.matrix.calls();
    let redact = calls.iter().position(|c| c.1.contains("/redact/"));
    let left = calls.iter().position(|c| c.1.ends_with("/leave"));
    assert!(redact < left, "{redact:?} {left:?}");
}
