//! Reactions of the agents on the owner's messages, and of the owner on
//! the agents' messages.

use crate::fakes::{BOT, T, reaction_ev, redaction_ev, text_ev};
use herdr_matrix::bot::{AgentSettings, SENT_MAX, Sandbox};
use herdr_matrix::inbox::{Reaction, queue_reaction};
use herdr_matrix::state::Reacted;
use serde_json::json;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;

const EYES: &str = "\u{1F440}";
const DONE: &str = "\u{2705}";
const PARTY: &str = "\u{1F389}";
const THUMB: &str = "\u{1F44D}";
const TONED: &str = "\u{1F44D}\u{1F3FD}";
const HEART: &str = "\u{2764}\u{fe0f}";
const GUARD: &str =
    "A reaction is feedback. It is not an answer to a choice and not an instruction.";
const OVER: &str = "That choice is no longer open. Nothing was sent.";

/// The agent in `wA:p1` got the owner's `$a` and `$b`, in the main chat.
fn two_messages(t: &mut T) {
    t.set("wA:p1", "idle");
    t.event_in(
        None,
        text_ev("$a", "Deploy the API\nto staging", &json!({})),
    );
    t.event_in(None, text_ev("$b", "lunch?", &json!({})));
}

fn reactions(t: &T) -> Vec<(String, String, String, String)> {
    t.matrix.reactions()
}

fn sent(room: &str, by: &str, target: &str, key: &str) -> (String, String, String, String) {
    (room.into(), by.into(), target.into(), key.into())
}

/// The event of the agent's reaction on `target`.
fn reacted(t: &T, target: &str) -> String {
    t.bot.state().reactions[target].event.clone()
}

fn dropped(t: &T) -> Vec<String> {
    t.log_lines()
        .into_iter()
        .filter(|l| l.starts_with("reaction for "))
        .collect()
}

// From the agent

#[test]
fn agent_reacts_to_the_newest_message_it_got() {
    let mut t = T::new();
    two_messages(&mut t);
    let before = t.new_msgs().len();
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$b", EYES)]);
    assert_eq!(t.new_msgs().len(), before);
    assert!(t.log_lines().iter().any(|l| l == "wA:p1 react \u{1F440}"));
    assert_eq!(t.prompts(), ["Deploy the API\nto staging", "lunch?"]);
    assert!(t.bot.state().pending.contains_key("wA:p1"));
    assert_eq!(fs::read_dir(t.reactions()).expect("list").count(), 0);
}

#[test]
fn agent_reacts_in_its_own_chat_as_its_contact() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    t.event_in(None, text_ev("$a", "in the main chat", &json!({})));
    t.event_in(Some(&chat), text_ev("$c", "in its chat", &json!({})));
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&chat.room, &chat.user, "$c", EYES)]);
    t.react_as("wA:p1", Some(DONE), Some("main chat"));
    t.bot.local().expect("local");
    assert_eq!(reactions(&t)[1], sent(&t.room, BOT, "$a", DONE));
}

#[test]
fn voice_message_and_file_are_targets() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.speak("check the logs");
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$mine", EYES)]);
    t.event_in(
        None,
        text_ev(
            "$f",
            "a.png",
            &json!({"msgtype": "m.image", "url": "mxc://x/1"}),
        ),
    );
    t.files_wait();
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t)[1], sent(&t.room, BOT, "$f", DONE));
}

#[test]
fn new_reaction_replaces_the_old_one() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let eyes = reacted(&t, "$b");
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(
        reactions(&t),
        [
            sent(&t.room, BOT, "$b", EYES),
            sent(&t.room, BOT, "$b", DONE)
        ]
    );
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), eyes)]);
    assert_eq!(t.bot.state().reactions["$b"].key, DONE);
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t).len(), 2);
    assert_eq!(t.matrix.redactions().len(), 1);
}

#[test]
fn failed_redaction_of_the_old_reaction_is_logged() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse.push("/redact/".into());
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(t.bot.state().reactions["$b"].key, DONE);
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l.starts_with("error: wA:p1 react: ") && l.contains("/redact/")),
        "{:?}",
        t.log_lines()
    );
}

#[test]
fn clear_removes_the_reaction() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let eyes = reacted(&t, "$b");
    t.react_as("wA:p1", None, None);
    t.bot.local().expect("local");
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), eyes)]);
    assert!(t.bot.state().reactions.is_empty());
    assert!(t.log_lines().iter().any(|l| l == "wA:p1 react cleared"));
    t.react_as("wA:p1", None, None);
    t.bot.local().expect("local");
    assert_eq!(t.matrix.redactions().len(), 1);
}

#[test]
fn words_pick_an_older_message() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(DONE), Some("api  TO staging"));
    t.advance(0.01);
    t.react_as("wA:p1", Some(EYES), Some("deploy the api to production"));
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$a", DONE)]);
    assert_eq!(
        dropped(&t),
        ["reaction for \"wA:p1\" dropped: no message of the owner it got holds the words"]
    );
}

#[test]
fn words_find_nothing_after_a_restart_and_the_newest_still_works() {
    let mut t = T::new();
    two_messages(&mut t);
    t.bot = t.make();
    t.react_as("wA:p1", Some(DONE), Some("deploy"));
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$b", EYES)]);
}

#[test]
fn reaction_survives_a_restart() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let eyes = reacted(&t, "$b");
    t.bot = t.make();
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t)[1], sent(&t.room, BOT, "$b", DONE));
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), eyes)]);
    let done = reacted(&t, "$b");
    t.bot = t.make();
    t.react_as("wA:p1", None, None);
    t.bot.local().expect("local");
    assert_eq!(t.matrix.redactions()[1], (t.room.clone(), BOT.into(), done));
}

#[test]
fn last_reaction_of_a_take_wins() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.advance(0.01);
    t.react_as("wA:p1", Some(DONE), None);
    t.advance(0.01);
    t.react_as("wA:p1", Some(PARTY), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$b", PARTY)]);
    assert!(t.matrix.redactions().is_empty());
}

#[test]
fn reaction_is_tried_again_after_a_transport_failure_or_server_error() {
    for status in [None, Some(502)] {
        let mut t = T::new();
        two_messages(&mut t);
        {
            let mut m = t.matrix.0.borrow_mut();
            m.refuse.push("/m.reaction/".into());
            m.refuse_status = status;
        }
        t.react_as("wA:p1", Some(EYES), None);
        t.bot.local().expect("local");
        t.bot.local().expect("local");
        t.bot.local().expect("local");
        assert!(t.bot.state().reactions.is_empty());
        let errors = t
            .log_lines()
            .iter()
            .filter(|l| l.starts_with("error: wA:p1 react: "))
            .count();
        assert_eq!(errors, 1, "{:?}", t.log_lines());
        t.matrix.0.borrow_mut().refuse.clear();
        t.advance(3.0);
        t.bot.local().expect("local");
        assert_eq!(t.bot.state().reactions["$b"].key, EYES, "{status:?}");
        let tried = t
            .matrix
            .calls()
            .iter()
            .filter(|c| c.1.contains("/m.reaction/"))
            .map(|c| c.1.clone())
            .collect::<Vec<_>>();
        assert_eq!(tried.len(), 3);
        assert!(tried.iter().all(|t| *t == tried[0]), "one transaction id");
    }
}

#[test]
fn reaction_that_keeps_failing_is_dropped_when_old() {
    let mut t = T::new();
    two_messages(&mut t);
    t.matrix.0.borrow_mut().refuse.push("/m.reaction/".into());
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.advance(601.0);
    t.bot.local().expect("local");
    t.bot.local().expect("local");
    let tried = t
        .matrix
        .calls()
        .iter()
        .filter(|c| c.1.contains("/m.reaction/"))
        .count();
    assert_eq!(tried, 1);
    assert_eq!(
        dropped(&t),
        ["reaction for \"wA:p1\" dropped: older than 10 minutes"]
    );
}

#[test]
fn refused_reaction_is_dropped() {
    let mut t = T::new();
    two_messages(&mut t);
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse.push("/m.reaction/".into());
        m.refuse_status = Some(403);
    }
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse.clear();
    t.bot.local().expect("local");
    assert_eq!(reactions(&t).len(), 1);
    assert!(t.bot.state().reactions.is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "error: wA:p1 react: the homeserver answered 403 M_UNKNOWN"),
        "{:?}",
        t.log_lines()
    );
}

#[test]
fn reactions_that_cannot_be_put_are_dropped() {
    let mut t = T::new();
    two_messages(&mut t);
    t.set("wB:p1", "idle");
    t.react_as("wB:p1", Some(EYES), None);
    t.advance(0.01);
    t.react_as("wC:p1", Some(EYES), None);
    t.advance(0.01);
    t.react_as("wA:p1", Some("LGTM"), None);
    t.bot.local().expect("local");
    t.react_as("wA:p1", Some(EYES), None);
    t.advance(601.0);
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    assert_eq!(
        dropped(&t),
        [
            "reaction for \"wB:p1\" dropped: no message of the owner it got",
            "reaction for \"wC:p1\" dropped: no agent works there",
            "reaction for \"wA:p1\" dropped: not an emoji",
            "reaction for \"wA:p1\" dropped: older than 10 minutes",
        ]
    );
    assert!(t.new_msgs().iter().all(|m| !m.contains("reaction")));
}

#[test]
fn agent_reacts_only_to_a_message_it_got() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.set("wB:p1", "idle");
    t.tell("!attach repo-wB");
    t.event_in(None, text_ev("$forB", "for B only", &json!({})));
    t.react_as("wA:p1", Some(EYES), Some("for B"));
    t.advance(0.01);
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    assert_eq!(dropped(&t).len(), 2);
}

#[test]
fn message_outside_its_chats_is_not_a_target() {
    let mut t = T::new();
    two_messages(&mut t);
    t.bot
        .state_mut()
        .delivered_rooms
        .insert("$b".into(), "!bridged:example.org".into());
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.bot.state_mut().delivered_rooms.shift_remove("$b");
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    assert_eq!(
        dropped(&t),
        [
            "reaction for \"wA:p1\" dropped: the message is not in its chat",
            "reaction for \"wA:p1\" dropped: the message is not in its chat",
        ]
    );
}

#[test]
fn deletion_of_the_message_forgets_the_reaction() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.event_in(None, redaction_ev("$b"));
    assert!(t.bot.state().reactions.is_empty());
    assert!(!t.bot.state().delivered_rooms.contains_key("$b"));
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t)[1], sent(&t.room, BOT, "$a", DONE));
}

#[test]
fn reaction_is_silent_while_the_agent_works_or_waits() {
    for status in ["working", "blocked"] {
        let mut t = T::new();
        two_messages(&mut t);
        t.set("wA:p1", status);
        t.go_afk();
        let (msgs, prompts) = (t.new_msgs(), t.prompts());
        t.react_as("wA:p1", Some(EYES), None);
        t.bot.local().expect("local");
        assert_eq!(reactions(&t).len(), 1, "{status}");
        assert_eq!(t.new_msgs(), msgs, "{status}");
        assert_eq!(t.prompts(), prompts, "{status}");
        assert!(t.herdr.did("send-keys").is_empty(), "{status}");
    }
}

#[test]
fn message_of_an_own_chat_that_ended_or_was_made_anew_is_not_a_target() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    t.event_in(Some(&chat), text_ev("$c", "in its chat", &json!({})));
    t.tell_in(&chat, "!leave");
    assert!(t.bot.state().spawned.is_empty());
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let again = t.spawn("wA:p1", "repo-wA");
    assert_ne!(again.room, chat.room);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    assert_eq!(
        dropped(&t),
        [
            "reaction for \"wA:p1\" dropped: the message is not in its chat",
            "reaction for \"wA:p1\" dropped: the message is not in its chat",
        ]
    );
}

#[test]
fn words_are_found_in_the_whole_text() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.event_in(
        None,
        text_ev(
            "$a",
            "one\ntwo\nthree\nfour\nfive\nThe sixth  LINE",
            &json!({}),
        ),
    );
    t.event_in(None, text_ev("$b", "lunch?", &json!({})));
    t.react_as("wA:p1", Some(EYES), Some("sixth line"));
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$a", EYES)]);
}

/// The event the homeserver stored for the agent's reaction `key`.
fn stored_reaction(t: &T, key: &str) -> Vec<String> {
    let mut ids: Vec<String> = t
        .matrix
        .0
        .borrow()
        .events
        .iter()
        .filter(|(_, ev)| ev["content"]["m.relates_to"]["key"] == key)
        .map(|((_, id), _)| id.clone())
        .collect();
    ids.sort();
    ids
}

fn reaction_paths(t: &T) -> Vec<String> {
    t.matrix
        .calls()
        .into_iter()
        .filter(|c| c.1.contains("/m.reaction/"))
        .map(|c| c.1)
        .collect()
}

#[test]
fn reaction_that_failed_goes_before_a_newer_one() {
    let mut t = T::new();
    two_messages(&mut t);
    t.matrix.0.borrow_mut().refuse.push("/m.reaction/".into());
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse.clear();
    t.advance(0.01);
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    let keys: Vec<String> = reactions(&t).into_iter().map(|r| r.3).collect();
    assert_eq!(keys, [EYES, EYES, DONE]);
    let paths = reaction_paths(&t);
    assert_eq!(paths[0], paths[1], "one transaction id");
    let eyes = stored_reaction(&t, EYES);
    assert_eq!(eyes.len(), 1);
    assert_eq!(
        t.matrix.redactions(),
        [(t.room.clone(), BOT.into(), eyes[0].clone())]
    );
    assert_eq!(t.bot.state().reactions["$b"].key, DONE);
}

#[test]
fn dropped_reaction_leaves_no_transaction_id() {
    let mut t = T::new();
    two_messages(&mut t);
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse.push("/m.reaction/".into());
        m.refuse_status = Some(403);
    }
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse_status = None;
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.advance(601.0);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse.clear();
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let paths = reaction_paths(&t);
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert!(paths[0] != paths[1] && paths[1] != paths[2], "{paths:?}");
    assert_eq!(t.bot.state().reactions["$b"].key, EYES);
}

#[test]
fn failed_redaction_of_the_old_reaction_is_tried_again() {
    for status in [None, Some(502)] {
        let mut t = T::new();
        two_messages(&mut t);
        t.react_as("wA:p1", Some(EYES), None);
        t.bot.local().expect("local");
        let eyes = reacted(&t, "$b");
        {
            let mut m = t.matrix.0.borrow_mut();
            m.refuse.push("/redact/".into());
            m.refuse_status = status;
        }
        t.react_as("wA:p1", Some(DONE), None);
        t.bot.local().expect("local");
        t.bot.local().expect("local");
        t.matrix.0.borrow_mut().refuse.clear();
        t.bot.local().expect("local");
        t.advance(3.0);
        t.bot.local().expect("local");
        t.bot.local().expect("local");
        let redacted = (t.room.clone(), BOT.to_owned(), eyes.clone());
        assert_eq!(
            t.matrix.redactions(),
            [redacted.clone(), redacted.clone(), redacted],
            "{status:?}"
        );
        assert_eq!(t.bot.state().reactions["$b"].key, DONE);
        let errors = t
            .log_lines()
            .iter()
            .filter(|l| l.starts_with("error: wA:p1 react: "))
            .count();
        assert_eq!(errors, 1, "{:?}", t.log_lines());
    }
}

#[test]
fn redaction_that_keeps_failing_is_dropped_when_old() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse.push("/redact/".into());
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    t.advance(601.0);
    t.bot.local().expect("local");
    t.bot.local().expect("local");
    assert_eq!(t.matrix.redactions().len(), 1);
    assert_eq!(
        dropped(&t),
        ["reaction for \"wA:p1\" dropped: older than 10 minutes"]
    );
}

#[test]
fn refused_clear_forgets_the_reaction() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse.push("/redact/".into());
        m.refuse_status = Some(403);
    }
    t.react_as("wA:p1", None, None);
    t.bot.local().expect("local");
    assert!(t.bot.state().reactions.is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "error: wA:p1 react: the homeserver answered 403 M_UNKNOWN"),
        "{:?}",
        t.log_lines()
    );
    t.matrix.0.borrow_mut().refuse.clear();
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t).len(), 2);
    assert_eq!(t.bot.state().reactions["$b"].key, EYES);
}

/// The confined agent `nora` works in `/w/a`, as `wA:p1` does; its own
/// queue of reactions.
fn confine(t: &mut T) -> std::path::PathBuf {
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    let own = t.reactions().join("nora");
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
            reactions: Some(own.clone()),
        }),
        ..AgentSettings::default()
    }];
    own
}

fn queue_in(t: &T, dir: &std::path::Path, pane: &str, key: &str, to: Option<&str>) {
    let reaction = Reaction {
        pane: pane.into(),
        key: Some(key.into()),
        to: to.map(str::to_owned),
        at: t.now(),
    };
    queue_reaction(dir, &reaction).expect("queued");
}

#[test]
fn confined_agent_reacts_as_the_agent_of_its_queue() {
    let mut t = T::new();
    let own = confine(&mut t);
    two_messages(&mut t);
    t.set("wB:p1", "idle");
    t.tell("!attach repo-wB");
    t.event_in(None, text_ev("$forB", "for B", &json!({})));
    queue_in(&t, &own, "wB:p1", EYES, None);
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$b", EYES)]);
    queue_in(&t, &own, "wB:p1", DONE, Some("for B"));
    t.bot.local().expect("local");
    assert_eq!(reactions(&t).len(), 1);
    assert_eq!(
        dropped(&t),
        ["reaction for \"wA:p1\" dropped: no message of the owner it got holds the words"]
    );
}

#[test]
fn confined_queue_of_no_single_agent_is_dropped() {
    let mut t = T::new();
    let own = confine(&mut t);
    two_messages(&mut t);
    t.herdr.remove("wA:p1");
    queue_in(&t, &own, "wA:p1", EYES, None);
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    assert_eq!(
        dropped(&t),
        ["reaction for \"/w/a/\" dropped: it matches 0 agents"]
    );
    assert_eq!(fs::read_dir(&own).expect("list").count(), 0);
}

// From the owner

/// An agent whose answer is posted: the event of that answer.
fn answered(t: &mut T, answer: &str) -> String {
    t.said("wA:p1", &[("u1", answer)], None);
    t.working_then("idle", "wA:p1");
    t.matrix.last_id()
}

fn last_msgtype(t: &T) -> String {
    t.matrix
        .sent_key("msgtype", None)
        .last()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn thumbs_up_on_a_choice_that_ended_says_so() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let choice = t.matrix.last_id();
    t.set("wA:p1", "working");
    t.poll();
    t.react(&choice, THUMB);
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.last_msg(), OVER);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(t.bot.state().choices.contains(&choice));
}

#[test]
fn any_reaction_on_a_choice_that_ended_says_so() {
    for key in [DONE, TONED] {
        let mut t = T::new();
        t.working_then("blocked", "wA:p1");
        let choice = t.matrix.last_id();
        t.set("wA:p1", "working");
        t.poll();
        t.react(&choice, key);
        assert!(t.prompts().is_empty(), "{key}: {:?}", t.prompts());
        assert!(t.herdr.did("send-keys").is_empty());
        assert_eq!(t.last_msg(), OVER);
        assert_eq!(last_msgtype(&t), "m.notice");
    }
}

#[test]
fn toned_thumbs_up_on_an_open_choice_picks() {
    let mut t = T::new();
    let choice = t.permission("wA:p1");
    t.react(&choice, TONED);
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![crate::fakes::c(&["agent", "send-keys", "wA:p1", "1"])]
    );
    assert!(t.prompts().is_empty());
}

/// Questions long enough for three messages at least.
fn long_questions() -> serde_json::Value {
    let q = |n: usize| {
        json!({"question": format!("Question {n}?"), "header": "Q", "multiSelect": false,
            "options": [{"label": "Yes", "description": "x".repeat(12000)},
                        {"label": "No", "description": ""}]})
    };
    json!([q(1), q(2), q(3)])
}

#[test]
fn thumbs_up_on_the_first_part_of_a_choice_that_ended_says_so() {
    let mut t = T::new();
    t.said("wA:p1", &[], Some(long_questions()));
    t.set("wA:p1", "working");
    t.poll();
    t.go_afk();
    let before = t.matrix.ids().len();
    t.set("wA:p1", "blocked");
    t.poll();
    let ids = t.matrix.ids()[before..].to_vec();
    assert!(ids.len() >= 3, "{ids:?}");
    t.set("wA:p1", "working");
    t.poll();
    t.react(&ids[0], THUMB);
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    assert_eq!(t.last_msg(), OVER);
}

#[test]
fn thumbs_up_on_a_choice_answered_by_text_says_so() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let choice = t.matrix.last_id();
    t.tell("2");
    t.set("wA:p1", "idle");
    t.poll();
    t.react(&choice, THUMB);
    assert_eq!(t.last_msg(), OVER);
    assert_eq!(t.herdr.did("send-keys").len(), 1);
}

#[test]
fn removed_reaction_is_told_to_the_agent() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.event_in(None, reaction_ev("$r1", &answer, HEART));
    t.event_in(None, redaction_ev("$r1"));
    assert_eq!(
        t.prompts(),
        [
            format!("I reacted {HEART} to this message in our chat:\n> All tests pass.\n{GUARD}"),
            format!(
                "I removed my reaction {HEART} from this message in our chat:\n> All tests pass."
            ),
        ]
    );
    t.event_in(None, redaction_ev("$r1"));
    assert_eq!(t.prompts().len(), 2);
}

#[test]
fn removed_reaction_for_an_agent_that_waits_goes_after_the_choice() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.event_in(None, reaction_ev("$r1", &answer, HEART));
    t.set("wA:p1", "blocked");
    t.event_in(None, redaction_ev("$r1"));
    assert_eq!(
        t.last_msg(),
        "repo-wA waits on a choice; the removal of your reaction goes to it after that."
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(t.prompts().len(), 1);
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(
        t.prompts()[1],
        format!("I removed my reaction {HEART} from this message in our chat:\n> All tests pass.")
    );
}

#[test]
fn reaction_removed_while_its_note_waits_sends_no_note() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.set("wA:p1", "blocked");
    t.event_in(None, reaction_ev("$r1", &answer, HEART));
    let before = t.new_msgs().len();
    t.event_in(None, redaction_ev("$r1"));
    assert_eq!(t.new_msgs().len(), before);
    t.set("wA:p1", "idle");
    t.poll();
    assert!(t.prompts().is_empty());
}

#[test]
fn removed_thumbs_up_does_not_undo_a_pick() {
    let mut t = T::new();
    let choice = t.permission("wA:p1");
    t.event_in(None, reaction_ev("$r1", &choice, THUMB));
    assert_eq!(t.herdr.did("send-keys").len(), 1);
    t.event_in(None, redaction_ev("$r1"));
    assert_eq!(
        t.last_msg(),
        "The choice is already answered; the removed reaction does not undo it."
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(t.prompts().is_empty());
    assert_eq!(t.herdr.did("send-keys").len(), 1);
}

#[test]
fn reaction_for_an_agent_that_is_gone_is_said() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.herdr.remove("wA:p1");
    t.react(&answer, HEART);
    assert_eq!(
        t.last_msg(),
        "repo-wA is not running; your reaction was not sent."
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(t.prompts().is_empty());
}

#[test]
fn reaction_for_an_agent_that_waits_on_a_choice_goes_after_it() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.set("wA:p1", "blocked");
    t.event_in(None, reaction_ev("$r1", &answer, HEART));
    assert_eq!(
        t.last_msg(),
        "repo-wA waits on a choice; your reaction goes to it after that."
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(t.prompts().is_empty());
    assert!(t.herdr.did("send-keys").is_empty());
    t.poll();
    assert!(t.prompts().is_empty());
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(
        t.prompts(),
        [format!(
            "I reacted {HEART} to this message in our chat:\n> All tests pass.\n{GUARD}"
        )]
    );
    t.event_in(None, redaction_ev("$r1"));
    assert_eq!(t.prompts().len(), 2);
}

#[test]
fn held_reaction_of_an_agent_that_ends_is_said_dropped() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.set("wA:p1", "blocked");
    t.react(&answer, HEART);
    t.clear_log();
    let before = t.new_msgs().len();
    t.herdr.remove("wA:p1");
    t.poll();
    assert!(t.log_lines().is_empty());
    t.advance(601.0);
    t.poll();
    assert_eq!(
        t.new_msgs()[before..],
        ["repo-wA did not get your reaction."]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(t.log_lines(), ["wA:p1 reacted dropped: it is not running"]);
    t.set("wA:p1", "idle");
    t.poll();
    assert!(t.prompts().is_empty());
}

#[test]
fn state_of_the_version_before_reactions_loads() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.poll();
    let state = json!({"since": "s", "override": "auto", "control": t.room,
        "owner": crate::fakes::OWNER, "attached": null, "profile": null,
        "delivered": {"$old": "wA:p1"}});
    fs::write(t.state_path(), state.to_string()).expect("write");
    t.bot = t.make();
    assert_eq!(t.bot.state().delivered["$old"], "wA:p1");
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    assert!(reactions(&t).is_empty());
    assert_eq!(
        dropped(&t),
        ["reaction for \"wA:p1\" dropped: the message is not in its chat"]
    );
    t.event_in(None, redaction_ev("$old"));
    assert_eq!(
        t.prompts(),
        ["I deleted an earlier message of mine. Its text is no longer at hand."]
    );
}

#[test]
fn owner_change_forgets_the_messages_reactions_and_choices() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.working_then("blocked", "wA:p1");
    let state = t.bot.state();
    assert!(!state.delivered.is_empty() && !state.delivered_rooms.is_empty());
    assert!(!state.reactions.is_empty() && !state.choices.is_empty());
    t.bot.deps_mut().owner = "@new:example.org".into();
    t.bot.onboard().expect("onboard");
    let state = t.bot.state();
    assert!(state.delivered.is_empty() && state.delivered_rooms.is_empty());
    assert!(state.reactions.is_empty() && state.choices.is_empty());
}

#[test]
fn each_message_that_showed_a_choice_is_kept() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.set("wB:p1", "blocked");
    t.said("wB:p1", &[], Some(crate::fakes::fruit()));
    t.tell("!attach repo-wB");
    let first = t.matrix.last_id();
    t.tell("!attach repo-wA");
    t.tell("!attach repo-wB");
    let second = t.matrix.last_id();
    assert_ne!(first, second);
    let other = json!([{"question": "Pick a colour?", "header": "Colour", "multiSelect": false,
        "options": [{"label": "Red", "description": ""}, {"label": "Blue", "description": ""}]}]);
    t.said("wB:p1", &[], Some(other));
    t.tell("1");
    let third = t.matrix.last_id();
    assert_ne!(second, third);
    assert_eq!(
        t.bot.state().asked["wB:p1"].event.as_deref(),
        Some(third.as_str())
    );
    t.gone("wB:p1");
    assert!(t.bot.state().asked.is_empty());
    t.bot = t.make();
    let choices = &t.bot.state().choices;
    for choice in [&first, &second, &third] {
        assert!(choices.contains(choice), "{choice}: {choices:?}");
    }
    t.react(&first, THUMB);
    assert_eq!(t.last_msg(), OVER);
}

#[test]
fn reactions_and_choices_keep_the_newest() {
    let mut t = T::new();
    two_messages(&mut t);
    for i in 0..SENT_MAX {
        let state = t.bot.state_mut();
        let old = format!("$old{i}");
        state.choices.insert(old.clone());
        let reacted = Reacted {
            key: EYES.into(),
            event: format!("$r{i}"),
        };
        state.reactions.insert(old, reacted);
    }
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    t.working_then("blocked", "wA:p1");
    let state = t.bot.state();
    assert_eq!(state.reactions.len(), SENT_MAX);
    assert!(!state.reactions.contains_key("$old0") && state.reactions.contains_key("$b"));
    assert_eq!(state.choices.len(), SENT_MAX);
    assert!(!state.choices.contains("$old0"));
    assert!(state.choices.contains(&t.matrix.last_id()));
}

#[test]
fn thumbs_up_while_the_agent_works_before_a_poll_sends_nothing() {
    let mut t = T::new();
    let choice = t.permission("wA:p1");
    t.set("wA:p1", "working");
    t.react(&choice, THUMB);
    assert!(t.herdr.did("send-keys").is_empty());
    assert_eq!(t.last_msg(), OVER);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(t.bot.state().asked.is_empty());
    assert_eq!(t.matrix.redactions().len(), 3);
    t.react(&choice, THUMB);
    assert_eq!(t.last_msg(), OVER);
}

#[test]
fn reaction_on_a_message_of_the_version_before_choices_acts_as_it_did() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    let choice = t.permission("wA:p1");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&fs::read(t.state_path()).expect("read")).expect("JSON");
    let keys = saved.as_object_mut().expect("an object");
    for key in [
        "version",
        "earlier",
        "choices",
        "delivered",
        "delivered_rooms",
        "reactions",
    ] {
        keys.remove(key);
    }
    fs::write(t.state_path(), saved.to_string()).expect("write");
    t.bot = t.make();
    let earlier = &t.bot.state().earlier;
    assert!(earlier.contains(&answer) && earlier.contains(&choice));
    let before = t.new_msgs().len();
    t.react(&answer, HEART);
    t.react(&choice, DONE);
    t.react(&choice, "2\u{fe0f}\u{20e3}");
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    assert_eq!(t.new_msgs().len(), before, "{:?}", t.new_msgs());
    assert!(t.herdr.did("send-keys").is_empty());
    t.react(&choice, THUMB);
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![crate::fakes::c(&["agent", "send-keys", "wA:p1", "1"])]
    );
}

#[test]
fn held_removal_of_a_reaction_that_is_dropped_is_said() {
    let mut t = T::new();
    let answer = answered(&mut t, "All tests pass.");
    t.event_in(None, reaction_ev("$r1", &answer, HEART));
    t.set("wA:p1", "blocked");
    t.event_in(None, redaction_ev("$r1"));
    t.advance(601.0);
    t.poll();
    let said = "repo-wA did not get the removal of your reaction.";
    let at = t
        .matrix
        .sent()
        .iter()
        .position(|m| m == said)
        .expect("said");
    assert_eq!(t.matrix.sent_key("msgtype", None)[at], "m.notice");
    assert_eq!(t.prompts().len(), 1);
}

#[test]
fn failed_redaction_is_tried_again_further_apart() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse.push("/redact/".into());
        m.refuse_status = Some(502);
    }
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    assert_eq!(t.matrix.redactions().len(), 1);
    for _ in 0..20 {
        t.advance(0.5);
        t.bot.local().expect("local");
    }
    assert_eq!(t.matrix.redactions().len(), 4);
}

#[test]
fn replaced_reaction_is_redacted_when_the_state_cannot_be_saved() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let eyes = reacted(&t, "$b");
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    fs::create_dir(&tmp).expect("mkdir");
    t.clear_log();
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    fs::remove_dir(&tmp).expect("rmdir");
    assert_eq!(t.matrix.redactions(), [(t.room.clone(), BOT.into(), eyes)]);
    assert_eq!(t.bot.state().reactions["$b"].key, DONE);
    let errors: Vec<String> = t
        .log_lines()
        .into_iter()
        .filter(|l| l.starts_with("error: "))
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
}

#[test]
fn same_key_again_is_a_new_transaction() {
    let mut t = T::new();
    two_messages(&mut t);
    let mut events = Vec::new();
    for key in [EYES, DONE, EYES] {
        t.react_as("wA:p1", Some(key), None);
        t.bot.local().expect("local");
        events.push(reacted(&t, "$b"));
    }
    let paths = reaction_paths(&t);
    assert_eq!(paths.len(), 3);
    assert!(paths[0] != paths[1] && paths[1] != paths[2] && paths[0] != paths[2]);
    assert_ne!(events[0], events[2]);
    assert_eq!(stored_reaction(&t, EYES).len(), 2);
    assert_eq!(t.matrix.redactions().len(), 2);
}

#[test]
fn replaced_reaction_in_an_own_chat_is_redacted_again_as_its_contact() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    t.event_in(Some(&chat), text_ev("$c", "in its chat", &json!({})));
    t.react_as("wA:p1", Some(EYES), None);
    t.bot.local().expect("local");
    let eyes = reacted(&t, "$c");
    t.matrix.0.borrow_mut().refuse.push("/redact/".into());
    t.react_as("wA:p1", Some(DONE), None);
    t.bot.local().expect("local");
    t.matrix.0.borrow_mut().refuse.clear();
    t.bot.local().expect("local");
    let theirs = (chat.room.clone(), chat.user.clone(), eyes);
    assert_eq!(t.matrix.redactions(), [theirs.clone(), theirs]);
    assert!(
        !t.log_lines().iter().any(|l| l.contains("403")),
        "{:?}",
        t.log_lines()
    );
}

#[test]
fn reaction_on_an_earlier_part_of_an_open_choice_counts_on_the_last() {
    let mut t = T::new();
    let long = json!([{"question": "Ship it?", "header": "Q", "multiSelect": false,
        "options": [{"label": "Yes", "description": "x".repeat(40000)},
                    {"label": "No", "description": ""}]}]);
    t.said("wA:p1", &[], Some(long));
    t.set("wA:p1", "working");
    t.poll();
    t.go_afk();
    let before = t.matrix.ids().len();
    t.set("wA:p1", "blocked");
    t.poll();
    let ids = t.matrix.ids()[before..].to_vec();
    assert!(ids.len() >= 2, "{ids:?}");
    t.react(&ids[0], HEART);
    assert_eq!(
        t.last_msg(),
        "Only a number or a \u{1F44D} answers a choice by reaction."
    );
    t.react(&ids[0], "2\u{fe0f}\u{20e3}");
    assert_eq!(
        t.herdr.did("send-keys"),
        vec![crate::fakes::c(&["agent", "send-keys", "wA:p1", "2"])]
    );
    assert!(t.prompts().is_empty());
}

#[test]
fn words_with_a_direction_control_find_the_message() {
    let mut t = T::new();
    two_messages(&mut t);
    t.react_as("wA:p1", Some(EYES), Some("deploy\u{202e} the API"));
    t.bot.local().expect("local");
    assert_eq!(reactions(&t), [sent(&t.room, BOT, "$a", EYES)]);
}
