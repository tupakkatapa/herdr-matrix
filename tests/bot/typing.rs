//! What the agents post waits while the owner types in their chat.

use std::time::Duration;

use crate::fakes::{OWNER, T, c, last_msgtype, ms, reply_to};
use herdr_matrix::state::Chat;
use serde_json::{Value, json};

const STRANGER: &str = "@mallory:example.org";

/// A sync of `room` in which `users` type.
fn typing(room: &str, users: &[&str]) -> Value {
    json!({"next_batch": "n9",
        "rooms": {"join": {room: {"timeline": {"prev_batch": "p0", "events": []},
            "ephemeral": {"events": [{"type": "m.typing", "content": {"user_ids": users}}]}}}}})
}

/// The owner types in the main chat, or stops.
fn types(t: &mut T, on: bool) {
    let users: &[&str] = if on { &[OWNER] } else { &[] };
    t.queue(typing(&t.room.clone(), users));
    t.sync();
}

/// The owner types in the own chat `chat`.
fn types_in(t: &mut T, chat: &Chat) {
    t.matrix
        .0
        .borrow_mut()
        .user_syncs
        .entry(chat.user.clone())
        .or_default()
        .push(typing(&chat.room, &[OWNER]));
    t.sync();
}

/// The agent in `pane` works, says `messages`, and ends its turn.
fn answers(t: &mut T, pane: &str, messages: &[(&str, &str)]) {
    t.set(pane, "working");
    t.poll();
    t.said(pane, messages, None);
    t.set(pane, "idle");
    t.poll();
    t.poll();
}

#[test]
fn answer_waits_while_the_owner_types_and_comes_when_he_stops() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert!(t.new_msgs().is_empty());
    assert!(t.bot.state().pending.is_empty());
    t.sync();
    assert!(t.new_msgs().is_empty());
    types(&mut t, false);
    assert_eq!(t.new_msgs(), ["Hi."]);
    t.sync();
    assert_eq!(t.new_msgs(), ["Hi."]);
}

#[test]
fn held_messages_come_once_the_hold_after_the_first_ends() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    t.advance(19.0);
    t.sync();
    assert!(t.new_msgs().is_empty());
    t.advance(1.0);
    t.sync();
    assert_eq!(t.new_msgs(), ["Hi."]);
}

#[test]
fn held_messages_come_in_the_order_they_were_made() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    t.set("wA:p1", "working");
    t.poll();
    t.said(
        "wA:p1",
        &[("u2", "Looking."), ("u3", "Still looking.")],
        None,
    );
    t.poll();
    t.tool_waits("wA:p1");
    t.poll();
    t.advance(10.0);
    t.said(
        "wA:p1",
        &[
            ("u2", "Looking."),
            ("u3", "Still looking."),
            ("u4", "Found it."),
        ],
        None,
    );
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty());
    t.advance(10.0);
    t.sync();
    assert_eq!(t.new_msgs(), ["Looking.", "Still looking.", "Found it."]);
    assert_eq!(
        t.matrix.sent_key("msgtype", None)[t.start..],
        ["m.notice", "m.notice", "m.text"]
    );
}

#[test]
fn reply_to_a_command_comes_at_once_after_what_was_held() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert!(t.new_msgs().is_empty());
    t.tell("!agents");
    let msgs = t.new_msgs();
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert_eq!(msgs[0], "Hi.");
    assert!(msgs[1].starts_with("Agents:"), "{msgs:?}");
}

#[test]
fn typing_of_someone_else_or_in_another_chat_holds_nothing() {
    let mut t = T::new();
    t.prompted("Hello");
    let room = t.room.clone();
    t.queue(typing(&room, &[STRANGER]));
    t.sync();
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert_eq!(t.new_msgs(), ["Hi."]);

    t.set("wB:p1", "idle");
    let chat = t.spawn("wB:p1", "repo-wB");
    types(&mut t, true);
    t.tell_in(&chat, "Hello");
    let before = t.in_chat(&chat).len();
    answers(&mut t, "wB:p1", &[("u2", "Hi there.")]);
    assert_eq!(t.in_chat(&chat)[before..], ["Hi there."]);
}

#[test]
fn owner_typing_in_an_own_chat_holds_its_answer() {
    let mut t = T::new();
    t.set("wB:p1", "idle");
    let chat = t.spawn("wB:p1", "repo-wB");
    t.tell_in(&chat, "Hello");
    types_in(&mut t, &chat);
    let before = t.in_chat(&chat).len();
    answers(&mut t, "wB:p1", &[("u2", "Hi there.")]);
    assert_eq!(t.in_chat(&chat).len(), before);
    t.advance(20.0);
    t.sync();
    assert_eq!(t.in_chat(&chat)[before..], ["Hi there."]);
}

#[test]
fn hold_of_0_holds_nothing() {
    let mut t = T::new();
    t.bot.deps_mut().typing_hold = Duration::ZERO;
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert_eq!(t.new_msgs(), ["Hi."]);
}

#[test]
fn held_messages_come_after_a_restart() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert!(t.new_msgs().is_empty());
    t.bot = t.make();
    t.sync();
    assert_eq!(t.new_msgs(), ["Hi."]);
}

/// The journal lines of failed held messages.
fn held_errors(t: &T) -> Vec<String> {
    t.log_lines()
        .into_iter()
        .filter(|l| l.starts_with("error: held message"))
        .collect()
}

#[test]
fn held_message_that_fails_waits_longer_after_each_failure_and_is_logged_once() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    t.clear_log();
    t.matrix.0.borrow_mut().fail_send = 2;
    types(&mut t, false);
    t.sync();
    assert_eq!(t.matrix.0.borrow().fail_send, 1);
    t.advance(60.0);
    t.sync();
    assert_eq!(t.matrix.0.borrow().fail_send, 0);
    t.advance(119.0);
    t.sync();
    assert!(t.new_msgs().is_empty());
    t.advance(1.0);
    t.sync();
    assert_eq!(t.new_msgs(), ["Hi."]);
    assert_eq!(
        held_errors(&t),
        ["error: held message: cannot reach the homeserver: send failed"]
    );
}

#[test]
fn message_not_held_tries_what_failed_first_and_comes_after_it() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Looking."), ("u3", "Found it.")]);
    t.matrix.0.borrow_mut().fail_send = 1;
    types(&mut t, false);
    assert!(t.new_msgs().is_empty());
    assert_eq!(t.bot.state().outbox.len(), 2);
    t.tell("!agents");
    let msgs = t.new_msgs();
    assert_eq!(msgs[..2], ["Looking.", "Found it."], "{msgs:?}");
    assert!(msgs[2].starts_with("Agents:"), "{msgs:?}");
}

#[test]
fn held_message_that_keeps_failing_is_kept_until_it_is_old_then_said() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse.push("/send/".into());
        m.refuse_status = Some(502);
    }
    types(&mut t, false);
    assert_eq!(t.bot.state().outbox.len(), 1);
    t.advance(300.0);
    t.sync();
    assert_eq!(t.bot.state().outbox.len(), 1);
    t.advance(301.0);
    t.matrix.0.borrow_mut().refuse.clear();
    t.sync();
    assert!(t.bot.state().outbox.is_empty());
    // The homeserver refused the tries at 0 s and at 300 s
    assert_eq!(
        t.new_msgs(),
        [
            "Hi.",
            "Hi.",
            "Could not send repo-wA's message: the homeserver answered 502 M_UNKNOWN"
        ]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
}

#[test]
fn held_message_the_homeserver_refuses_goes_at_once_and_blocks_nothing() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    t.matrix.0.borrow_mut().refuse_body = Some("Hi.".into());
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert_eq!(t.bot.state().outbox.len(), 1);
    t.tell("!agents");
    assert!(t.bot.state().outbox.is_empty());
    let msgs = t.new_msgs();
    assert!(msgs.iter().any(|m| m.starts_with("Agents:")), "{msgs:?}");
    assert!(
        msgs.iter()
            .any(|m| m.starts_with("Could not send repo-wA's message: ")),
        "{msgs:?}"
    );
}

#[test]
fn held_file_that_fails_is_said_as_a_queued_file_is() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    types(&mut t, true);
    t.send_file("wA:p1", "shot.png", b"shot", None);
    t.bot.local().expect("local");
    assert!(t.new_msgs().is_empty());
    t.matrix.0.borrow_mut().fail_send = 3;
    types(&mut t, false);
    t.advance(60.0);
    t.sync();
    assert!(t.new_msgs().is_empty());
    t.advance(60.0);
    t.sync();
    assert_eq!(
        t.new_msgs(),
        ["Could not send shot.png: cannot reach the homeserver: send failed"]
    );
    assert!(t.bot.state().outbox.is_empty());
}

#[test]
fn reply_to_a_held_message_reaches_its_agent() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.set("wB:p1", "idle");
    t.tell("!attach repo-wA");
    types(&mut t, true);
    t.working_then("idle", "wB:p1");
    assert!(!t.bot.state().outbox.is_empty());
    types(&mut t, false);
    let notice = t.matrix.last_id();
    assert_eq!(
        t.bot.state().sent.get(&notice).map(String::as_str),
        Some("wB:p1")
    );
    t.tell_with("ok", &reply_to(&notice));
    let prompts = t.herdr.did("prompt");
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0][..3], c(&["agent", "prompt", "wB:p1"]));
}

#[test]
fn held_messages_of_a_main_chat_with_a_stranger_never_go_there() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    let old = t.room.clone();
    t.queue(
        json!({"next_batch": "n5", "rooms": {"join": {&old: {"timeline": {"events": [
        {"type": "m.room.member", "sender": "@x:evil", "state_key": "@x:evil",
         "content": {"membership": "join"}, "origin_server_ts": ms(t.now())}]}}}}}),
    );
    t.sync();
    assert!(t.bot.state().outbox.is_empty());
    assert!(t.log_lines().contains(&format!(
        "held messages in {old} dropped: someone else is in it"
    )));
    t.advance(30.0);
    t.bot.tick().expect("tick");
    assert!(
        !t.matrix
            .sent_key("body", Some(&old))
            .contains(&"Hi.".to_owned())
    );
}

/// The agent in `wA:p1` sets its status to `text`, and the bot takes its
/// queues.
fn status(t: &mut T, text: Option<&str>) {
    let entry = herdr_matrix::inbox::StatusEntry {
        pane: "wA:p1".into(),
        text: text.map(str::to_owned),
        at: t.now(),
    };
    herdr_matrix::inbox::queue_status(&t.status(), &entry).expect("queued");
    t.bot.local().expect("local");
}

#[test]
fn new_status_waits_while_messages_wait_and_its_edit_holds_nothing_back() {
    let mut t = T::new();
    t.prompted("Hello");
    status(&mut t, Some("One."));
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    assert_eq!(t.new_msgs(), ["repo-wA status: One."]);
    status(&mut t, Some("Two."));
    let mut said = vec!["repo-wA status: One.", "* repo-wA status: Two."];
    assert_eq!(t.new_msgs(), said);
    status(&mut t, None);
    status(&mut t, Some("Three."));
    assert_eq!(t.new_msgs(), said);
    types(&mut t, false);
    t.bot.local().expect("local");
    said.extend(["Hi.", "repo-wA status: Three."]);
    assert_eq!(t.new_msgs(), said);
}

#[test]
fn new_status_waits_while_the_owner_types() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.poll();
    types(&mut t, true);
    status(&mut t, Some("One."));
    assert!(t.new_msgs().is_empty());
    assert!(t.bot.state().status.is_empty());
    t.bot.local().expect("local");
    assert!(t.new_msgs().is_empty());
    types(&mut t, false);
    t.bot.local().expect("local");
    assert_eq!(t.new_msgs(), ["repo-wA status: One."]);
}

/// The agent in `wA:p1` asks which of two, and the bot takes its queues.
fn poll(t: &mut T) {
    let entry = herdr_matrix::inbox::PollEntry {
        pane: "wA:p1".into(),
        question: "Which one?".into(),
        options: vec!["Red".into(), "Blue".into()],
        at: t.now(),
    };
    herdr_matrix::inbox::queue_poll(&t.polls(), &entry).expect("queued");
    t.bot.local().expect("local");
}

#[test]
fn poll_waits_while_the_owner_types_or_messages_wait() {
    let mut t = T::new();
    t.prompted("Hello");
    types(&mut t, true);
    answers(&mut t, "wA:p1", &[("u2", "Hi.")]);
    poll(&mut t);
    assert!(t.new_msgs().is_empty());
    assert!(t.bot.state().polls.is_empty());
    types(&mut t, false);
    t.bot.local().expect("local");
    assert_eq!(
        t.new_msgs(),
        ["Hi.", "repo-wA: Which one?\n1. Red\n2. Blue"]
    );
    assert_eq!(t.bot.state().polls.len(), 1);
}
