//! Choices an agent waits on: questions, permission prompts, keys and
//! reactions.

use crate::fakes::{
    BOT, OWNER, PERMISSION, T, c, contents, fruit, last_msgtype, push, react, reaction_ev, text_ev,
};
use herdr_matrix::commands::KEY_HINT;
use serde_json::json;

const THUMB: &str = "\u{1F44D}";
const CLOSED: &str = "That choice is no longer open. Nothing was sent.";

#[test]
fn permission_prompt_is_listed() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.working_then("blocked", "wA:p1");
    let note = t.last_msg();
    let (block, choice) = note
        .split_once("\n\nDo you want to proceed?")
        .expect("the question");
    assert!(block.contains("rm -r build"), "{note}");
    assert_eq!(
        choice,
        "\n1. Yes\n\
         2. Yes, and don't ask again for rm commands\n\
         3. No, and tell Claude what to do differently (esc)\n\n\
         Tap a number, or write y, n or esc."
    );
    assert!(!note.contains("Esc to cancel"));
    let notice = t.matrix.last_id();
    t.queue(react(
        &t.room,
        &notice,
        "\u{1F44D}\u{fe0f}",
        crate::fakes::OWNER,
        1_000_000,
    ));
    t.sync();
    assert_eq!(
        t.herdr.did("send-keys").last().expect("a key"),
        &c(&["agent", "send-keys", "wA:p1", "1"])
    );
}

#[test]
fn reaction_of_a_stranger_or_elsewhere_is_ignored() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let id = t.matrix.last_id();
    t.react_from(&id, THUMB, "@x:evil");
    t.react("$unknown", THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn only_a_thumbs_up_answers() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let id = t.matrix.last_id();
    for key in ["\u{274c}", "\u{2705}", "\u{1F44E}", "2\u{fe0f}\u{20e3}"] {
        t.react(&id, key);
    }
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn reaction_answers_a_choice_once() {
    let mut t = T::new();
    let notice = t.permission("wA:p1");
    t.react(&notice, THUMB);
    t.react(&notice, THUMB);
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "1"])]
    );
}

#[test]
fn reaction_only_answers_the_choice_it_was_posted_for() {
    let mut t = T::new();
    t.said("wA:p1", &[("u1", "All tests pass.")], None);
    t.working_then("idle", "wA:p1");
    let answer = t.matrix.last_id();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "blocked");
    t.poll();
    let choice = t.matrix.last_id();
    t.react(&answer, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
    t.react(&choice, THUMB);
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "1"])]
    );
    t.react(&choice, THUMB);
    assert_eq!(t.herdr.did("send-keys").len(), 1);
}

#[test]
fn thumbs_up_on_a_choice_that_ended_sends_nothing() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let choice = t.matrix.last_id();
    t.set("wA:p1", "working");
    t.poll();
    t.react(&choice, THUMB);
    assert!(t.herdr.did("prompt").is_empty());
    t.set("wA:p1", "blocked");
    t.react(&choice, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
    assert!(t.herdr.did("prompt").is_empty());
}

#[test]
fn choice_that_changes_while_blocked_is_posted_again() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.working_then("blocked", "wA:p1");
    let first = t.matrix.last_id();
    t.poll();
    assert_eq!(t.new_msgs().len(), 1);
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), push());
    t.poll();
    assert_eq!(t.new_msgs().len(), 2);
    assert!(t.last_msg().contains("git push --force"));
    t.react(&first, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn reaction_to_a_choice_that_changed_is_refused() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.working_then("blocked", "wA:p1");
    let shown = t.matrix.last_id();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), push());
    t.react(&shown, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
    let new = t.new_msgs();
    assert!(new[new.len() - 2].contains("changed"));
    assert!(new[new.len() - 1].contains("git push --force"));
    let id = t.matrix.last_id();
    t.react(&id, THUMB);
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "1"])]
    );
}

#[test]
fn typed_key_for_a_choice_that_changed_is_refused() {
    let mut t = T::new();
    t.prompted("Hello");
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.set("wA:p1", "blocked");
    t.poll();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), push());
    t.tell("1");
    assert!(t.herdr.did("send-keys").is_empty());
    assert!(t.last_msg().contains("git push --force"));
    t.tell("1");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "1"])]
    );
}

#[test]
fn written_answer_to_a_question_that_changed_is_refused() {
    let mut t = T::new();
    t.prompted("Hello");
    t.said("wA:p1", &[("u1", "old answer")], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    let mut veg = fruit();
    veg[0]["question"] = json!("Pick a vegetable?");
    t.said("wA:p1", &[("u1", "old answer")], Some(veg));
    t.tell("Banana");
    assert!(t.herdr.did("send-keys").is_empty());
    assert!(t.last_msg().contains("Pick a vegetable?"));
}

#[test]
fn answer_to_a_choice_never_shown_shows_it_first() {
    let mut t = T::new();
    t.set("wA:p1", "blocked");
    t.said("wA:p1", &[], Some(fruit()));
    t.tell("2");
    assert!(t.herdr.did("send-keys").is_empty());
    assert!(t.last_msg().contains("Pick a fruit?"));
    t.tell("2");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "2"])]
    );
}

#[test]
fn choice_after_a_prompt_shows_the_screen() {
    let mut t = T::new();
    t.prompted("Hello");
    t.set("wA:p1", "blocked");
    t.poll();
    assert!(t.last_msg().contains("screen of wA:p1"));
    t.tell("1");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "1"])]
    );
    t.tell("Down");
    assert_eq!(
        t.herdr.did("send-keys").last().expect("a key"),
        &c(&["agent", "send-keys", "wA:p1", "down"])
    );
    t.tell("do something else");
    assert!(t.last_msg().contains("one key"));
    assert_eq!(t.herdr.did("prompt").len(), 1);
}

#[test]
fn question_is_listed_and_takes_a_number_or_text() {
    let mut t = T::new();
    t.prompted("Hello");
    t.said("wA:p1", &[("u1", "old answer")], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    assert_eq!(
        t.last_msg(),
        "Pick a fruit?\n1. Apple - red\n2. Pear - green\n\nTap a number, or write your answer."
    );
    t.tell("2");
    assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "2"]));
    t.tell("Banana");
    let calls = t.herdr.calls();
    assert_eq!(
        calls[calls.len() - 3..],
        [
            c(&["agent", "send-keys", "wA:p1", "3"]),
            c(&["pane", "send-text", "wA:p1", "Banana"]),
            c(&["agent", "send-keys", "wA:p1", "enter"]),
        ]
    );
}

#[test]
fn several_questions_point_to_the_screen() {
    let mut t = T::new();
    t.prompted("Hello");
    let mut two = fruit();
    two.as_array_mut().expect("list").push(fruit()[0].clone());
    t.said("wA:p1", &[], Some(two));
    t.set("wA:p1", "blocked");
    t.poll();
    assert!(t.last_msg().contains(
        "Several answers are needed. Send one key at a time: up or down to move, \
         space to tick, enter to confirm. !screen shows where you are."
    ));
    t.tell("Banana");
    assert!(t.last_msg().contains("one key"));
}

#[test]
fn answer_that_fails_halfway_is_cancelled() {
    let mut t = T::new();
    t.prompted("Hello");
    t.said("wA:p1", &[("u1", "old answer")], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    t.herdr
        .0
        .borrow_mut()
        .broken
        .insert(("pane".into(), "send-text".into()));
    t.tell("Banana");
    let calls = t.herdr.calls();
    assert_eq!(
        calls[calls.len() - 3..],
        [
            c(&["agent", "send-keys", "wA:p1", "3"]),
            c(&["pane", "send-text", "wA:p1", "Banana"]),
            c(&["agent", "send-keys", "wA:p1", "esc"]),
        ]
    );
    assert!(t.last_msg().contains("send-text failed"));
}

#[test]
fn choice_of_a_pane_that_is_gone_is_dropped() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    t.herdr.remove("wA:p1");
    t.poll();
    assert!(t.bot.state().asked.is_empty());
}

#[test]
fn reaction_without_a_target_is_ignored() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    t.bot
        .state_mut()
        .asked
        .get_mut("wA:p1")
        .expect("asked")
        .event = None;
    let mut batch = react(&t.room, "x", THUMB, crate::fakes::OWNER, 1_000_000);
    let room = t.room.clone();
    batch["rooms"]["join"][&room]["timeline"]["events"][0]["content"]["m.relates_to"]
        .as_object_mut()
        .expect("relation")
        .remove("event_id");
    t.queue(batch);
    t.sync();
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn typed_answer_to_a_choice_on_screen_is_read_as_a_key() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.prompted("Hello");
    t.set("wA:p1", "blocked");
    t.poll();
    for (typed, key) in [("2.", "2"), ("Yes!", "y"), ("y ", "y"), ("Cancel.", "esc")] {
        t.tell(typed);
        assert_eq!(
            t.herdr.last(),
            c(&["agent", "send-keys", "wA:p1", key]),
            "{typed}"
        );
    }
}

#[test]
fn typed_answer_to_a_question_stays_as_written() {
    let mut t = T::new();
    t.prompted("Hello");
    t.said("wA:p1", &[("u1", "old answer")], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    t.tell("2.");
    assert_eq!(
        t.herdr.did("send-keys")[0],
        c(&["agent", "send-keys", "wA:p1", "3"])
    );
    assert!(
        t.herdr
            .calls()
            .contains(&c(&["pane", "send-text", "wA:p1", "2."]))
    );
}

// Taps

/// The keycap of a number.
fn cap(n: usize) -> String {
    format!("{n}\u{fe0f}\u{20e3}")
}

/// The reactions put on `target`: room, who and key.
fn numbers_on(t: &T, target: &str) -> Vec<(String, String, String)> {
    t.matrix
        .reactions()
        .into_iter()
        .filter(|r| r.2 == target)
        .map(|(room, who, _, key)| (room, who, key))
        .collect()
}

/// The events of the reactions the homeserver took.
fn put(t: &T) -> Vec<String> {
    t.matrix.0.borrow().reacted.clone()
}

/// The events redacted, in order.
fn redacted(t: &T) -> Vec<String> {
    t.matrix.redactions().into_iter().map(|r| r.2).collect()
}

fn blocked_on(t: &mut T, screen: &str) -> String {
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), screen.into());
    t.working_then("blocked", "wA:p1");
    t.matrix.last_id()
}

fn asked(t: &mut T, question: serde_json::Value) -> String {
    t.prompted("Hello");
    t.said("wA:p1", &[("u1", "old answer")], Some(question));
    t.set("wA:p1", "blocked");
    t.poll();
    t.matrix.last_id()
}

fn by_bot(t: &T, keys: &[usize]) -> Vec<(String, String, String)> {
    keys.iter()
        .map(|n| (t.room.clone(), BOT.to_owned(), cap(*n)))
        .collect()
}

#[test]
fn choice_gets_its_numbers_in_order() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    assert_eq!(numbers_on(&t, &id), by_bot(&t, &[1, 2, 3]));
    assert!(t.last_msg().contains("Tap a number, or write y, n or esc."));
    assert!(!t.last_msg().contains("Answer with a number"));
}

#[test]
fn question_gets_a_number_for_each_option_up_to_nine() {
    let mut t = T::new();
    let id = asked(&mut t, fruit());
    assert_eq!(numbers_on(&t, &id), by_bot(&t, &[1, 2]));
    let mut many = fruit();
    many[0]["options"] = (1..=12)
        .map(|n| json!({"label": format!("Option {n}")}))
        .collect();
    t.said("wA:p1", &[("u1", "old answer")], Some(many));
    t.poll();
    let id = t.matrix.last_id();
    assert_eq!(
        numbers_on(&t, &id),
        by_bot(&t, &[1, 2, 3, 4, 5, 6, 7, 8, 9])
    );
}

#[test]
fn choice_without_numbered_options_gets_no_numbers() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    assert!(t.matrix.reactions().is_empty());
    let mut two = fruit();
    two.as_array_mut().expect("list").push(fruit()[0].clone());
    let mut tick = fruit();
    tick[0]["multiSelect"] = json!(true);
    for question in [two, tick] {
        t.said("wA:p1", &[], Some(question));
        t.poll();
        assert!(t.last_msg().contains("Several answers are needed"));
    }
    assert!(t.matrix.reactions().is_empty());
}

#[test]
fn choice_in_an_own_chat_gets_numbers_from_its_contact() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    let (chat, _) = t.contact_turn();
    t.set("wA:p1", "blocked");
    t.poll();
    let id = t.bot.state().asked["wA:p1"]
        .event
        .clone()
        .expect("an event");
    let theirs = |n: usize| (chat.room.clone(), chat.user.clone(), cap(n));
    assert_eq!(numbers_on(&t, &id), [theirs(1), theirs(2), theirs(3)]);
    t.react_in(&chat, &id, &cap(3));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "3"])]
    );
}

#[test]
fn tap_answers_with_its_number() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.react(&id, &cap(2));
    t.react(&id, &cap(3));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "2"])]
    );
    assert!(t.log_lines().iter().any(|l| l == "wA:p1 reaction 2"));
    let id = asked(&mut t, fruit());
    t.react(&id, "2\u{20e3}");
    assert_eq!(
        t.herdr.did("send-keys").last().expect("a key"),
        &c(&["agent", "send-keys", "wA:p1", "2"])
    );
}

#[test]
fn tap_beyond_the_options_is_refused_quietly() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.react(&id, &cap(4));
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.last_msg(), "That choice has no option 4.");
    assert_eq!(
        t.matrix.sent_key("msgtype", None).last().expect("one"),
        "m.notice"
    );
    t.react(&id, &cap(3));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "3"])]
    );
}

#[test]
fn tap_on_a_choice_without_numbers_is_refused() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let id = t.matrix.last_id();
    t.react(&id, &cap(1));
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.last_msg(), "That choice has no option 1.");
    t.react(&id, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn tap_on_a_choice_that_changed_shows_the_new_one() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), push());
    t.react(&id, &cap(1));
    assert!(t.herdr.did("send-keys").is_empty());
    assert!(t.last_msg().contains("git push --force"));
    let new = t.matrix.last_id();
    assert_eq!(numbers_on(&t, &new), by_bot(&t, &[1, 2, 3]));
    let old: Vec<String> = put(&t)[..3].to_vec();
    assert_eq!(redacted(&t), old);
    t.react(&id, &cap(1));
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.last_msg(), CLOSED);
}

#[test]
fn other_reaction_on_a_choice_names_the_numbers() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.react(&id, "\u{2764}\u{fe0f}");
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(
        t.last_msg(),
        "Only a number or a \u{1F44D} answers a choice by reaction."
    );
}

#[test]
fn numbers_go_when_a_tap_answers() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.react(&id, &cap(2));
    assert_eq!(redacted(&t), put(&t));
    assert_eq!(put(&t).len(), 3);
    assert!(
        t.matrix
            .redactions()
            .iter()
            .all(|r| r.0 == t.room && r.1 == BOT)
    );
}

#[test]
fn numbers_go_when_a_written_answer_answers() {
    let mut t = T::new();
    asked(&mut t, fruit());
    assert!(redacted(&t).is_empty());
    t.tell("Banana");
    assert_eq!(redacted(&t), put(&t));
    assert_eq!(put(&t).len(), 2);
}

#[test]
fn numbers_go_when_the_terminal_answers() {
    let mut t = T::new();
    blocked_on(&mut t, PERMISSION);
    t.poll();
    assert!(redacted(&t).is_empty());
    t.set("wA:p1", "working");
    t.poll();
    assert_eq!(redacted(&t), put(&t));
    assert_eq!(put(&t).len(), 3);
}

#[test]
fn numbers_go_when_the_agent_ends() {
    let mut t = T::new();
    blocked_on(&mut t, PERMISSION);
    t.herdr.remove("wA:p1");
    t.poll();
    assert!(t.bot.state().asked.is_empty());
    assert_eq!(redacted(&t), put(&t));
    assert_eq!(put(&t).len(), 3);
}

#[test]
fn numbers_in_an_own_chat_go_as_its_contact() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    let (chat, _) = t.contact_turn();
    t.set("wA:p1", "blocked");
    t.poll();
    assert_eq!(put(&t).len(), 3);
    t.set("wA:p1", "working");
    t.poll();
    let theirs: Vec<(String, String, String)> = put(&t)
        .into_iter()
        .map(|e| (chat.room.clone(), chat.user.clone(), e))
        .collect();
    assert_eq!(t.matrix.redactions(), theirs);
}

fn mentioned(t: &T) -> Vec<String> {
    contents(t)
        .into_iter()
        .filter(|b| b.get("m.mentions").is_some())
        .map(|b| {
            assert_eq!(b["m.mentions"], json!({"user_ids": [OWNER]}));
            b["body"].as_str().unwrap_or_default().to_owned()
        })
        .collect()
}

#[test]
fn choice_mentions_the_owner_and_nothing_else_does() {
    let mut t = T::new();
    t.said("wA:p1", &[("u1", "All tests pass.")], None);
    t.working_then("idle", "wA:p1");
    assert!(mentioned(&t).is_empty());
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "blocked");
    t.poll();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.poll();
    t.said("wA:p1", &[("u1", "All tests pass.")], Some(fruit()));
    t.poll();
    let shown = mentioned(&t);
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert!(shown[0].starts_with("Waits on a choice"), "{shown:?}");
    assert!(shown[1].contains("Do you want to proceed?"));
    assert!(shown[2].contains("Pick a fruit?"));
    assert!(!shown.iter().any(|s| s.contains(OWNER)));
    t.tell("2");
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(mentioned(&t).len(), 3);
}

#[test]
fn choice_in_an_own_chat_mentions_the_owner() {
    let mut t = T::new();
    let (chat, _) = t.contact_turn();
    t.set("wA:p1", "blocked");
    t.poll();
    let shown = mentioned(&t);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(
        t.in_chat(&chat).last().expect("one"),
        shown.last().expect("one")
    );
}

#[test]
fn failed_number_leaves_the_choice_and_its_answer_alone() {
    let mut t = T::new();
    t.matrix.0.borrow_mut().refuse.push("m.reaction".into());
    let id = blocked_on(&mut t, PERMISSION);
    assert!(t.last_msg().contains("Do you want to proceed?"));
    assert_eq!(
        t.bot.state().asked["wA:p1"].event.as_deref(),
        Some(id.as_str())
    );
    assert!(put(&t).is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l.starts_with("error: wA:p1 react: "))
    );
    t.react(&id, &cap(2));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "2"])]
    );
    t.matrix.0.borrow_mut().refuse.clear();
    t.bot.local().expect("local");
    assert!(put(&t).is_empty());
}

#[test]
fn failed_number_is_put_again_while_the_choice_is_open() {
    let mut t = T::new();
    t.matrix.0.borrow_mut().refuse.push("m.reaction".into());
    let id = blocked_on(&mut t, PERMISSION);
    t.bot.local().expect("local");
    let errors = |t: &T| {
        t.log_lines()
            .iter()
            .filter(|l| l.starts_with("error: wA:p1 react: "))
            .count()
    };
    assert_eq!(errors(&t), 1);
    t.matrix.0.borrow_mut().refuse.clear();
    t.bot.local().expect("local");
    assert!(put(&t).is_empty());
    t.advance(3.0);
    t.bot.local().expect("local");
    assert_eq!(put(&t).len(), 3);
    let taken: Vec<(String, String, String)> = numbers_on(&t, &id)[2..].to_vec();
    assert_eq!(taken, by_bot(&t, &[1, 2, 3]));
    t.bot.local().expect("local");
    assert_eq!(put(&t).len(), 3);
}

#[test]
fn failed_removal_is_tried_again() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.matrix.0.borrow_mut().refuse.push("/redact/".into());
    t.react(&id, &cap(1));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "1"])]
    );
    assert_eq!(redacted(&t).len(), 3);
    t.matrix.0.borrow_mut().refuse.clear();
    t.bot.local().expect("local");
    assert_eq!(redacted(&t)[3..], put(&t));
}

#[test]
fn question_shown_on_attach_is_a_choice_with_numbers() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.set("wB:p1", "blocked");
    t.said("wB:p1", &[], Some(fruit()));
    t.tell("!attach repo-wB");
    let id = t.matrix.last_id();
    assert_eq!(numbers_on(&t, &id), by_bot(&t, &[1, 2]));
    assert_eq!(mentioned(&t), [t.last_msg()]);
    t.react(&id, &cap(2));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wB:p1", "2"])]
    );
    assert_eq!(redacted(&t), put(&t));
}

#[test]
fn tap_after_a_typed_key_in_one_batch_sends_nothing() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.events_in(
        None,
        vec![
            text_ev("$k", "2", &json!({})),
            reaction_ev("$r", &id, &cap(1)),
        ],
    );
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "2"])]
    );
    assert_eq!(t.last_msg(), CLOSED);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(redacted(&t), put(&t));
}

#[test]
fn tap_after_a_typed_key_before_the_next_poll_sends_nothing() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.tell("2");
    t.react(&id, &cap(1));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "2"])]
    );
    assert_eq!(t.last_msg(), CLOSED);
}

#[test]
fn keys_walk_a_question_of_several_parts() {
    let mut t = T::new();
    t.prompted("Hello");
    let mut two = fruit();
    two.as_array_mut().expect("list").push(fruit()[0].clone());
    t.said("wA:p1", &[], Some(two));
    t.set("wA:p1", "blocked");
    t.poll();
    let shown = t.matrix.last_id();
    t.tell("down");
    t.tell("space");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![
            c(&["agent", "send-keys", "wA:p1", "down"]),
            c(&["agent", "send-keys", "wA:p1", "space"]),
        ]
    );
    t.poll();
    assert_eq!(t.matrix.last_id(), shown);
    t.advance(2.0);
    t.poll();
    assert!(t.last_msg().contains("Several answers are needed"));
    assert_ne!(t.matrix.last_id(), shown);
    t.tell("enter");
    assert_eq!(
        t.herdr.did("send-keys").last().expect("a key"),
        &c(&["agent", "send-keys", "wA:p1", "enter"])
    );
}

#[test]
fn thumbs_up_on_a_choice_without_numbered_options_sends_nothing() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let id = t.matrix.last_id();
    t.react(&id, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(
        t.last_msg(),
        format!("That choice has no numbered options. Answer with one key: {KEY_HINT}.")
    );
    assert_eq!(last_msgtype(&t), "m.notice");
}

#[test]
fn thumbs_up_on_an_unreadable_choice_does_not_answer_the_next() {
    let mut t = T::new();
    let id = blocked_on(&mut t, "some unknown dialog A\n> proceed");
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), "a different dialog B: delete all?".into());
    t.poll();
    t.react(&id, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn thumbs_up_on_an_old_choice_does_not_answer_an_equal_new_one() {
    let mut t = T::new();
    let id = blocked_on(&mut t, PERMISSION);
    t.tell("1");
    t.react(&id, THUMB);
    assert_eq!(t.herdr.did("send-keys").len(), 1);
    assert_eq!(t.last_msg(), CLOSED);
}

#[test]
fn failed_numbers_are_put_again_further_apart() {
    let mut t = T::new();
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse.push("/send/m.reaction/".into());
        m.refuse_status = Some(502);
    }
    blocked_on(&mut t, PERMISSION);
    let tries = |t: &T| {
        t.matrix
            .calls()
            .iter()
            .filter(|c| c.1.contains("/send/m.reaction/"))
            .count()
    };
    let first = tries(&t);
    for _ in 0..20 {
        t.advance(0.5);
        t.bot.local().expect("local");
    }
    assert_eq!(tries(&t), first + 3);
}

#[test]
fn each_number_is_a_new_transaction() {
    let mut t = T::new();
    let first = blocked_on(&mut t, PERMISSION);
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), push());
    t.poll();
    let second = t.matrix.last_id();
    assert_ne!(first, second);
    let paths: Vec<String> = t
        .matrix
        .calls()
        .into_iter()
        .filter(|c| c.1.contains("/send/m.reaction/"))
        .map(|c| c.1)
        .collect();
    let distinct: std::collections::HashSet<&String> = paths.iter().collect();
    assert_eq!((paths.len(), distinct.len()), (6, 6));
    assert_eq!(put(&t).len(), 6);
    assert_eq!(numbers_on(&t, &second), by_bot(&t, &[1, 2, 3]));
}

#[test]
fn last_message_after_an_answer_is_posted_when_herdr_is_late() {
    for tap in [true, false] {
        for answered in [true, false] {
            let mut t = T::new();
            let id = asked(&mut t, fruit());
            if tap {
                t.react(&id, &cap(1));
            } else {
                t.tell("1");
            }
            let before = t.new_msgs().len();
            if answered {
                t.said("wA:p1", &[("u1", "old answer")], None);
            }
            t.poll();
            assert_eq!(t.new_msgs().len(), before, "tap {tap}, answered {answered}");
            t.said(
                "wA:p1",
                &[("u1", "old answer"), ("u2", "Apple it is.")],
                None,
            );
            t.set("wA:p1", "working");
            t.poll();
            t.set("wA:p1", "idle");
            t.poll();
            t.poll();
            assert_eq!(
                t.new_msgs()[before..],
                ["Apple it is."],
                "tap {tap}, answered {answered}"
            );
        }
    }
}

#[test]
fn choice_that_stays_after_an_answer_shows_again() {
    let mut t = T::new();
    let id = asked(&mut t, fruit());
    t.react(&id, &cap(1));
    t.poll();
    assert_eq!(t.matrix.last_id(), id);
    t.advance(2.0);
    t.poll();
    assert_ne!(t.matrix.last_id(), id);
    assert!(t.last_msg().contains("Pick a fruit?"));
}

const DIALOG: &str =
    " Settings\n\n Apply the change for this session?\n\n Enter to confirm · Esc to cancel\n";
const LISTED: &str = " Settings\n\n Pick a level:\n ❯ 1. Low\n   2. High\n\n Esc to cancel\n";
const ON_SCREEN: &str = "Keys work on this screen: write esc or enter.";

/// The owner's slash command leaves `screen` up while its agent is idle,
/// and the bot posts that screen.
fn dialog(t: &mut T, screen: &str) {
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), screen.into());
    t.prompted("/settings");
    t.poll();
    t.poll();
}

fn screens_posted(t: &T) -> usize {
    t.new_msgs()
        .iter()
        .filter(|m| m.contains("Settings"))
        .count()
}

#[test]
fn key_word_answers_the_screen_of_a_slash_command() {
    let mut t = T::new();
    dialog(&mut t, DIALOG);
    assert!(t.last_msg().contains("Apply the change"));
    assert!(t.last_msg().ends_with(ON_SCREEN), "{}", t.last_msg());
    t.tell("esc");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![c(&["agent", "send-keys", "wA:p1", "esc"])]
    );
    assert_eq!(t.herdr.raw_prompts(), ["/settings"]);
    assert!(t.log_lines().contains(&"wA:p1 key 3".to_owned()));
    t.poll();
    t.poll();
    assert_eq!(screens_posted(&t), 2);
    assert!(t.last_msg().ends_with(ON_SCREEN));
}

#[test]
fn enter_spoken_escape_and_stop_answer_the_screen() {
    let mut t = T::new();
    dialog(&mut t, DIALOG);
    t.tell("enter");
    t.speak("Escape.");
    t.tell("!stop");
    assert_eq!(t.last_msg(), "Interrupted repo-wA.");
    t.tell("esc");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![
            c(&["agent", "send-keys", "wA:p1", "enter"]),
            c(&["agent", "send-keys", "wA:p1", "esc"]),
            c(&["agent", "send-keys", "wA:p1", "esc"]),
        ]
    );
    assert_eq!(t.herdr.raw_prompts(), ["/settings", "[Matrix]\nesc"]);
}

#[test]
fn numbered_screen_of_a_slash_command_is_a_choice() {
    let mut t = T::new();
    dialog(&mut t, LISTED);
    let id = t.matrix.last_id();
    let note = t.last_msg();
    assert!(
        note.contains("Settings\n```\n\nPick a level:\n1. Low\n2. High"),
        "{note}"
    );
    assert!(note.ends_with("Keys work on this screen: write esc or enter, or a number."));
    assert_eq!(numbers_on(&t, &id), by_bot(&t, &[1, 2]));
    assert_eq!(mentioned(&t), [note]);
    t.tell("2");
    t.poll();
    t.poll();
    let id = t.matrix.last_id();
    t.react(&id, &cap(1));
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![
            c(&["agent", "send-keys", "wA:p1", "2"]),
            c(&["agent", "send-keys", "wA:p1", "1"]),
        ]
    );
    assert_eq!(t.herdr.raw_prompts(), ["/settings"]);
}

#[test]
fn number_without_numbered_options_is_a_prompt() {
    let mut t = T::new();
    dialog(&mut t, DIALOG);
    t.tell("1");
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.herdr.raw_prompts(), ["/settings", "[Matrix]\n1"]);
}

#[test]
fn text_after_a_slash_command_ends_its_screen() {
    let mut t = T::new();
    dialog(&mut t, DIALOG);
    t.tell("Hello");
    t.tell("esc");
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(
        t.herdr.raw_prompts(),
        ["/settings", "[Matrix]\nHello", "[Matrix]\nesc"]
    );
}

#[test]
fn work_ends_the_screen_of_a_slash_command() {
    let mut t = T::new();
    dialog(&mut t, LISTED);
    let id = t.matrix.last_id();
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("esc");
    t.react(&id, &cap(1));
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.herdr.raw_prompts(), ["/settings", "[Matrix]\nesc"]);
}

#[test]
fn key_word_without_a_slash_command_is_a_prompt() {
    let mut t = T::new();
    t.prompted("esc");
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.herdr.raw_prompts(), ["[Matrix]\nesc"]);
}

/// `wA:p1` works on a prompt from the chat and says it will ask, with a
/// permission prompt on its screen.
fn about_to_ask(t: &mut T) {
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("pick one");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "Let me ask.")], Some(fruit()));
}

#[test]
fn unread_record_while_a_question_waits_posts_nothing_new() {
    for unread in [1, 2] {
        let mut t = T::new();
        about_to_ask(&mut t);
        t.set("wA:p1", "blocked");
        t.poll();
        t.start = t.matrix.sent().len();
        t.unread.set(unread);
        t.advance(5.0);
        for _ in 0..=unread {
            t.poll();
        }
        assert_eq!(t.new_msgs(), Vec::<String>::new(), "unread {unread}");
    }
}

#[test]
fn record_is_read_once_a_poll() {
    let mut t = T::new();
    about_to_ask(&mut t);
    t.set("wA:p1", "blocked");
    t.poll();
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let (count, answers) = (reads.clone(), t.answers.clone());
    t.bot.deps_mut().answer = Box::new(move |ask| {
        count.set(count.get() + 1);
        Ok(answers.borrow().get(&ask.agent.pane_id).cloned())
    });
    let colour = json!([{"question": "Pick a colour?", "header": "Colour", "multiSelect": false,
        "options": [{"label": "Red", "description": "warm"},
                    {"label": "Blue", "description": "cold"}]}]);
    t.said("wA:p1", &[("u1", "Let me ask.")], Some(colour));
    t.advance(5.0);
    t.poll();
    assert!(t.last_msg().contains("Pick a colour?"), "{}", t.last_msg());
    assert_eq!(reads.get(), 1);
}

#[test]
fn unread_record_when_a_question_comes_up_waits_for_it() {
    let mut t = T::new();
    about_to_ask(&mut t);
    t.start = t.matrix.sent().len();
    t.set("wA:p1", "blocked");
    t.unread.set(1);
    t.poll();
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    t.poll();
    let asked = t.new_msgs().join("\n");
    assert!(
        asked.contains("Pick a fruit?") && !asked.contains("rm -r build"),
        "{asked}"
    );
}

#[test]
fn unread_record_while_away_reports_the_question_later() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    t.said("wA:p1", &[("u1", "Let me ask.")], Some(fruit()));
    t.set("wA:p1", "working");
    t.poll();
    t.go_away();
    t.set("wA:p1", "blocked");
    t.unread.set(1);
    t.poll();
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    t.poll();
    let asked = t.new_msgs().join("\n");
    assert!(
        asked.contains("Pick a fruit?") && !asked.contains("rm -r build"),
        "{asked}"
    );
}
