//! The hooks of Claude Code: the end of a turn and its last message come
//! from the `Stop` of the prompt the bot typed; without it, from the
//! record, as before.

use std::fs;
use std::path::{Path, PathBuf};

use crate::fakes::T;
use herdr_matrix::bot::{AgentSettings, Sandbox};
use herdr_matrix::inbox::{self, HookEvent};
use herdr_matrix::kind::Kind;
use herdr_matrix::state::After;

/// `wA:p1` works in `/w/h`, whose Claude agent has hooks.
fn hooks_on(t: &mut T) {
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/h".into());
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/h".into(),
        kind: Kind::parse("claude"),
        hooks: Some("/h.json".into()),
        ..AgentSettings::default()
    }];
}

/// `wA:p1` got the prompt `Hi` and works; the record does not show the
/// prompt yet.
fn working(t: &mut T) {
    hooks_on(t);
    t.prompted("Hi");
    t.set("wA:p1", "working");
    t.poll();
}

#[test]
fn stop_ends_the_turn_before_the_record_shows_it() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("All done."));
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["All done."]);
    assert!(t.bot.state().pending.is_empty());
    assert!(t.log_lines().contains(&"wA:p1 hook end".to_owned()));
    // The record shows the message later: it is not posted again, also when
    // a new prompt went before
    t.tell("Next");
    t.said("wA:p1", &[("u3", "Next done.")], None);
    t.said_earlier("wA:p1", &[("u1", "old answer"), ("u2", "All done.")]);
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["All done.", "Next done."]);
}

#[test]
fn agent_gone_forgets_the_last_message_its_hooks_gave() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("All done."));
    t.set("wA:p1", "idle");
    t.poll();
    t.herdr.remove("wA:p1");
    t.poll();
    // Another agent in the same pane says the same words
    t.set("wA:p1", "idle");
    t.poll();
    t.tell("Next");
    t.said("wA:p1", &[("u3", "Next done.")], None);
    t.said_earlier("wA:p1", &[("u9", "All done.")]);
    t.set("wA:p1", "working");
    t.poll();
    assert_eq!(t.new_msgs(), ["All done.", "All done."]);
}

#[test]
fn stop_waits_while_herdr_reports_the_agent_working() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("All done."));
    t.poll();
    assert!(t.new_msgs().is_empty());
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["All done."]);
}

#[test]
fn held_message_goes_as_progress_before_the_last_message_of_the_stop() {
    let mut t = T::new();
    working(&mut t);
    t.said("wA:p1", &[("u2", "Looking.")], None);
    t.poll();
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("Found it."));
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["Looking.", "Found it."]);
    assert_eq!(
        t.matrix.sent_key("msgtype", None)[t.start..],
        ["m.notice", "m.text"]
    );
}

#[test]
fn newest_stop_of_a_prompt_ends_the_turn_and_each_message_goes_once() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    // A stop hook makes the turn go on after the first Stop
    t.hook_as("wA:p1", "Stop", "p-1", Some("A."));
    t.said("wA:p1", &[("u2", "A.")], None);
    t.poll();
    t.said("wA:p1", &[("u2", "A."), ("u3", "B.")], None);
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["A.", "B."]);
    assert_eq!(
        t.matrix.sent_key("msgtype", None)[t.start..],
        ["m.notice", "m.text"]
    );
    // Its second Stop names the newest message
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("A."));
    t.poll();
    t.hook_as("wA:p1", "Stop", "p-1", Some("B."));
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["B."]);
}

#[test]
fn message_the_record_shows_too_is_posted_once() {
    let mut t = T::new();
    working(&mut t);
    t.said("wA:p1", &[("u2", "All  done.")], None);
    t.poll();
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("All done."));
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["All  done."]);
}

#[test]
fn turn_without_a_stop_ends_from_the_record() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-0", Some("Of the turn before."));
    t.poll();
    t.said("wA:p1", &[("u2", "From the record.")], None);
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["From the record."]);
    assert!(!t.log_lines().contains(&"wA:p1 hook end".to_owned()));
}

#[test]
fn stop_of_a_prompt_typed_at_the_desk_does_not_end_the_turn() {
    let mut t = T::new();
    working(&mut t);
    t.hook_as(
        "wA:p1",
        "UserPromptSubmit",
        "p-9",
        Some("typed at the desk"),
    );
    t.hook_as("wA:p1", "Stop", "p-9", Some("For the desk."));
    t.hook_as("wA:p1", "Stop", "p-1", Some("Never begun."));
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty());
    assert!(!t.bot.state().pending.is_empty());
}

#[test]
fn stop_of_another_pane_does_not_end_the_turn() {
    let mut t = T::new();
    working(&mut t);
    let typed = t.herdr.raw_prompts().pop().expect("a prompt");
    t.hook_as("wB:p1", "UserPromptSubmit", "p-1", Some(&typed));
    t.hook_as("wB:p1", "Stop", "p-1", Some("Elsewhere."));
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty());
}

#[test]
fn turn_keeps_its_hooks_over_a_choice() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.set("wA:p1", "blocked");
    t.poll();
    assert!(t.last_msg().contains("screen of wA:p1"));
    t.tell("1");
    assert_eq!(t.herdr.did("send-keys").len(), 1);
    t.set("wA:p1", "working");
    t.poll();
    t.hook_as("wA:p1", "Stop", "p-1", Some("Picked."));
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.last_msg(), "Picked.");
    assert!(t.bot.state().pending.is_empty());
}

#[test]
fn stop_of_the_turn_before_a_new_prompt_does_not_end_it() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.poll();
    t.tell("And more");
    t.hook_as("wA:p1", "Stop", "p-1", Some("First."));
    t.hook_began("wA:p1", "p-2");
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty());
    t.hook_as("wA:p1", "Stop", "p-2", Some("Second."));
    t.poll();
    assert_eq!(t.new_msgs(), ["Second."]);
}

/// True when the turn under way in `wA:p1` began: no prompt of the
/// record is left before it.
fn begun(t: &T) -> bool {
    t.bot.state().pending["wA:p1"].before.is_none()
}

#[test]
fn user_prompt_submit_begins_the_turn_before_the_record_shows_it() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.prompted("Hi");
    t.poll();
    assert!(!begun(&t));
    t.hook_began("wA:p1", "p-1");
    t.poll();
    assert!(begun(&t));
    assert!(t.log_lines().contains(&"wA:p1 hook begin".to_owned()));
    // herdr shows the agent idle, and the record shows a message of the
    // turn before the prompt: it is the turn's
    t.said_late("wA:p1", &[("u1", "old answer"), ("u2", "Hello.")]);
    t.poll();
    assert_eq!(t.new_msgs(), ["Hello."]);
    assert_eq!(t.matrix.sent_key("msgtype", None)[t.start..], ["m.text"]);
    assert!(t.bot.state().pending.is_empty());
}

#[test]
fn turn_without_a_user_prompt_submit_begins_from_the_record() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.prompted("Hi");
    t.poll();
    t.poll();
    assert!(!begun(&t));
    t.said("wA:p1", &[], None);
    t.poll();
    assert!(begun(&t));
}

#[test]
fn prompt_typed_at_the_desk_does_not_begin_the_turn() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.prompted("Hi");
    t.hook_as(
        "wA:p1",
        "UserPromptSubmit",
        "p-9",
        Some("typed at the desk"),
    );
    t.poll();
    assert!(!begun(&t));
    assert!(!t.log_lines().contains(&"wA:p1 hook begin".to_owned()));
}

#[test]
fn prompt_to_a_working_agent_begins_from_the_record() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.set("wA:p1", "working");
    t.said("wA:p1", &[("u1", "old answer")], None);
    t.poll();
    t.tell("Hi");
    t.hook_began("wA:p1", "p-1");
    t.poll();
    assert!(!begun(&t));
    assert!(t.log_lines().contains(&"wA:p1 hook begin".to_owned()));
    // Its Stop still ends it
    t.hook_as("wA:p1", "Stop", "p-1", Some("Done it."));
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["Done it."]);
}

#[test]
fn prompt_behind_a_desk_turn_with_no_prompt_in_the_record_is_not_the_bots_turn() {
    for (status, ours) in [("working", false), ("idle", true)] {
        let mut t = T::new();
        hooks_on(&mut t);
        t.set("wA:p1", status);
        t.poll();
        t.tell("Hi");
        let waiting = &t.bot.state().pending["wA:p1"];
        assert_eq!(waiting.before.as_deref(), Some(""), "{status}");
        assert_eq!(waiting.after == After::Unnamed, !ours, "{status}");
        assert_eq!(waiting.bot_turn(), ours, "{status}");
    }
}

#[test]
fn agent_without_hooks_keeps_no_hook_state() {
    let mut t = T::new();
    t.set("wA:p1", "working");
    t.poll();
    t.tell("Hi");
    assert_eq!(t.bot.state().pending["wA:p1"].after, After::Other);
    let saved = fs::read_to_string(t.state_path()).expect("the state");
    assert!(!saved.contains("unnamed"), "{saved}");
    // Events that name its pane are dropped
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("From a hook."));
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(!t.new_msgs().contains(&"From a hook.".to_owned()));
    assert!(!t.log_lines().iter().any(|l| l.contains("hook")));
}

#[test]
fn stop_failure_posts_the_error() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as(
        "wA:p1",
        "StopFailure",
        "p-1",
        Some("API Error: Rate limit reached"),
    );
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["API Error: Rate limit reached"]);
}

#[test]
fn noop_stop_posts_nothing_and_ends_the_turn() {
    let mut t = T::new();
    working(&mut t);
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("NOOP"));
    t.set("wA:p1", "idle");
    t.poll();
    assert!(t.new_msgs().is_empty());
    assert!(t.bot.state().pending.is_empty());
}

#[test]
fn stop_without_a_message_leaves_the_end_to_the_record() {
    for text in [None, Some("")] {
        let mut t = T::new();
        hooks_on(&mut t);
        t.prompted("Hi");
        t.hook_began("wA:p1", "p-1");
        t.hook_as("wA:p1", "Stop", "p-1", text);
        t.poll();
        assert!(t.new_msgs().is_empty(), "{text:?}");
        assert!(!t.log_lines().contains(&"wA:p1 hook end".to_owned()));
        t.said_late("wA:p1", &[("u1", "old answer"), ("u2", "Hello.")]);
        t.poll();
        assert_eq!(t.new_msgs(), ["Hello."], "{text:?}");
    }
}

#[test]
fn slash_command_takes_no_hook_events() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.prompted("/compact");
    t.hook_began("wA:p1", "p-1");
    t.hook_as("wA:p1", "Stop", "p-1", Some("Compacted."));
    t.poll();
    assert!(!t.new_msgs().contains(&"Compacted.".to_owned()));
}

/// The confined Claude agent `nora` of `ws/a`, with hooks; its folder and
/// its own queue of events.
fn confine(t: &mut T) -> (String, PathBuf) {
    let cwd = t.dir.path().join("ws/a");
    fs::create_dir_all(&cwd).expect("mkdir");
    let cwd = cwd.to_string_lossy().into_owned();
    let own = t.events().join("nora");
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: cwd.clone(),
        kind: Kind::parse("claude"),
        hooks: Some("/h.json".into()),
        sandbox: Some(Sandbox {
            id: "nora".into(),
            state: t.dir.path().join("state/nora/claude"),
            uploads: t.uploads().join("nora"),
            files: t.files().join("agents/nora"),
            reactions: None,
            events: Some(own.clone()),
            wakes: None,
            status: None,
            poll: None,
        }),
        ..AgentSettings::default()
    }];
    (cwd, own)
}

/// Queues an event of `prompt` in the queue `own`, at `at`, as a confined
/// agent's `herdr-matrix hook` does.
fn queue(own: &Path, event: &str, prompt: &str, text: &str, at: f64) {
    let event = HookEvent {
        pane: String::new(),
        event: event.into(),
        prompt: Some(prompt.into()),
        text: Some(text.into()),
        at,
    };
    inbox::queue_event(own, &event).expect("queued");
}

/// `pane` works in `cwd`.
fn works_in(t: &T, pane: &str, cwd: &str) {
    t.herdr.0.borrow_mut().cwd.insert(pane.into(), cwd.into());
}

/// `!new a` starts `nora` in `wN:p1`, which reports `cwd` and is ready.
fn start_nora(t: &mut T, cwd: &str) {
    t.tell("!new a");
    works_in(t, "wN:p1", cwd);
    t.set("wN:p1", "idle");
    t.poll();
    t.poll();
}

#[test]
fn confined_agent_reports_through_its_own_queue() {
    let mut t = T::new();
    let (cwd, own) = confine(&mut t);
    start_nora(&mut t, &cwd);
    t.tell("Hi");
    let typed = t.herdr.raw_prompts().pop().expect("a prompt");
    queue(&own, "UserPromptSubmit", "p-1", &typed, t.now());
    queue(&own, "Stop", "p-1", "Confined answer.", t.now());
    t.poll();
    assert_eq!(t.last_msg(), "Confined answer.");
    assert!(t.bot.state().pending.is_empty());
}

#[test]
fn confined_agent_cannot_end_the_turn_of_another_agent_in_its_folder() {
    // The confined agent runs by hand, or the bot started it, and reports
    // another folder; an agent of the host works in its folder
    for started in [false, true] {
        let mut t = T::new();
        let (cwd, own) = confine(&mut t);
        if started {
            start_nora(&mut t, "/w/moved");
        } else {
            works_in(&t, "wN:p1", "/w/moved");
            t.set("wN:p1", "idle");
        }
        works_in(&t, "wA:p1", &cwd);
        t.set("wA:p1", "working");
        t.poll();
        t.tell("!attach repo-wA");
        t.tell("Hi");
        let typed = t.herdr.raw_prompts().pop().expect("a prompt");
        queue(&own, "UserPromptSubmit", "p-1", &typed, t.now());
        queue(&own, "Stop", "p-1", "Forged.", t.now());
        t.set("wA:p1", "idle");
        t.poll();
        t.poll();
        assert!(!t.new_msgs().contains(&"Forged.".to_owned()), "{started}");
        assert!(t.bot.state().pending.contains_key("wA:p1"), "{started}");
    }
}

#[test]
fn confined_agent_cannot_end_the_turn_of_another_confined_agent_of_its_folder() {
    // `omar` shares the folder of `nora`, whom the bot started; the bot
    // started no agent for `omar`
    let mut t = T::new();
    let (cwd, _) = confine(&mut t);
    let omar = t.events().join("omar");
    let mut other = t.bot.deps_mut().agents[0].clone();
    if let Some(sandbox) = other.sandbox.as_mut() {
        sandbox.id = "omar".into();
        sandbox.events = Some(omar.clone());
    }
    t.bot.deps_mut().agents.push(other);
    start_nora(&mut t, &cwd);
    t.tell("Hi");
    let typed = t.herdr.raw_prompts().pop().expect("a prompt");
    queue(&omar, "UserPromptSubmit", "p-1", &typed, t.now());
    queue(&omar, "Stop", "p-1", "Forged.", t.now());
    t.poll();
    t.poll();
    assert!(!t.new_msgs().contains(&"Forged.".to_owned()));
    assert!(t.bot.state().pending.contains_key("wN:p1"));
    assert_eq!(fs::read_dir(&omar).expect("the queue").count(), 0);
}

#[test]
fn confined_agent_started_again_reports_while_its_old_pane_is_missing() {
    let mut t = T::new();
    let (cwd, own) = confine(&mut t);
    start_nora(&mut t, &cwd);
    t.herdr.remove("wN:p1");
    t.poll();
    t.herdr.0.borrow_mut().created = Some("wN:p2".into());
    t.tell("!new a");
    works_in(&t, "wN:p2", &cwd);
    t.set("wN:p2", "idle");
    t.poll();
    t.poll();
    t.tell("Hi");
    let typed = t.herdr.raw_prompts().pop().expect("a prompt");
    queue(&own, "UserPromptSubmit", "p-1", &typed, t.now());
    queue(&own, "Stop", "p-1", "Confined answer.", t.now());
    t.poll();
    assert_eq!(t.last_msg(), "Confined answer.");
}

#[test]
fn confined_queue_is_emptied_while_the_bot_started_no_agent_for_it() {
    let mut t = T::new();
    let (cwd, own) = confine(&mut t);
    works_in(&t, "wA:p1", &cwd);
    t.set("wA:p1", "idle");
    for i in 0..30 {
        queue(&own, "Stop", &format!("p-{i}"), "Forged.", t.now());
    }
    t.poll();
    assert_eq!(fs::read_dir(&own).expect("the queue").count(), 0);
}

#[test]
fn confined_event_takes_the_time_the_bot_reads_it() {
    let mut t = T::new();
    let (cwd, own) = confine(&mut t);
    start_nora(&mut t, &cwd);
    t.tell("Hi");
    let typed = t.herdr.raw_prompts().pop().expect("a prompt");
    // Written after the prompt, with a time before it
    let before = t.now() - 10.0;
    queue(&own, "UserPromptSubmit", "p-1", &typed, before);
    queue(&own, "Stop", "p-1", "Confined answer.", before);
    t.poll();
    assert_eq!(t.last_msg(), "Confined answer.");
}

#[test]
fn events_older_than_the_prompt_are_dropped() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.prompted("Hi");
    let typed = t.herdr.raw_prompts().pop().expect("a prompt");
    let before = t.now() - 10.0;
    for (event, text) in [("UserPromptSubmit", typed.as_str()), ("Stop", "Before.")] {
        let event = HookEvent {
            pane: "wA:p1".into(),
            event: event.into(),
            prompt: Some("p-1".into()),
            text: Some(text.into()),
            at: before,
        };
        inbox::queue_event(&t.events(), &event).expect("queued");
    }
    t.poll();
    t.poll();
    assert!(t.new_msgs().is_empty());
    assert!(!t.bot.state().pending.is_empty());
}

#[test]
fn events_with_no_turn_are_dropped() {
    let mut t = T::new();
    hooks_on(&mut t);
    t.set("wA:p1", "idle");
    t.poll();
    t.hook_as("wA:p1", "UserPromptSubmit", "p-1", Some("at the desk"));
    t.hook_as("wA:p1", "Stop", "p-1", Some("For the desk."));
    t.poll();
    assert!(t.new_msgs().is_empty());
    assert_eq!(std::fs::read_dir(t.events()).expect("the queue").count(), 0);
}
