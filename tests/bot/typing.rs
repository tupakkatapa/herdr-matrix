//! What the agents post waits while the owner types in their chat.

use std::time::Duration;

use crate::fakes::{OWNER, T};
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
