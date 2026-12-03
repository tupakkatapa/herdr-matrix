//! Keyword mode: in a call, the bot hears the owner only after the keyword
//! of the call's agent.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use super::{Rtc, SERVICE, calls_on, element, fixture, hear, heard, in_call, member, texts, voice};
use crate::fakes::{T, answers, ready};
use herdr_matrix::bot::{AgentSettings, Keyword};
use herdr_matrix::state::Listen;
use serde_json::{Value, json};

const TOKENS: &str = "▁HE Y ▁NO RA";

/// The agent in `wA:p1` works in `/w/a` and has the keyword "Hey Nora";
/// the one in `wB:p1`, in `/w/b`, has none.
fn keyworded(t: &mut T) {
    {
        let cwd = &mut t.herdr.0.borrow_mut().cwd;
        cwd.insert("wA:p1".into(), "/w/a".into());
        cwd.insert("wB:p1".into(), "/w/b".into());
    }
    let tokens = t.dir.path().join("tokens");
    fs::write(&tokens, TOKENS).expect("write");
    t.bot.deps_mut().agents = vec![
        AgentSettings {
            cwd: "/w/a".into(),
            keyword: Some(Keyword {
                text: "Hey Nora".into(),
                tokens,
            }),
            ..AgentSettings::default()
        },
        AgentSettings {
            cwd: "/w/b".into(),
            ..AgentSettings::default()
        },
    ];
}

/// The calls have a keyword model.
fn model(t: &mut T) {
    let calls = t.bot.deps_mut().calls.as_mut().expect("calls");
    calls.keyword_model = Some("/m".into());
}

/// Calls on, with a keyword model.
fn keyword_calls(t: &mut T) -> Rc<RefCell<Rtc>> {
    let rtc = calls_on(t, SERVICE);
    model(t);
    rtc
}

/// The lines to the helper that set its mode.
fn listens(sent: &[Value]) -> Vec<Value> {
    sent.iter()
        .filter(|line| line.get("listen").is_some())
        .cloned()
        .collect()
}

#[test]
fn listen_mode_is_kept_shown_and_said() {
    let mut t = T::new();
    t.tell("!listen keyword");
    assert_eq!(t.last_msg(), "Calls are not set up: set call.enable.");
    calls_on(&mut t, SERVICE);
    t.tell("!listen keyword");
    assert_eq!(
        t.last_msg(),
        "Keyword mode is not set up: set the call.keyword of an agent."
    );
    t.tell("!agents");
    assert!(!t.last_msg().contains("listen"), "{}", t.last_msg());
    model(&mut t);
    t.tell("!listen");
    assert_eq!(
        t.last_msg(),
        "The microphone is open: in a call, I hear all you say. !listen keyword hears you only \
         after the keyword of the call's agent."
    );
    t.tell("!listen keyword");
    assert_eq!(
        t.last_msg(),
        "Keyword mode is on: in a call, I hear you only after the keyword of the call's agent. \
         !listen open hears all you say."
    );
    assert_eq!(t.bot.state().listen, Listen::Keyword);
    t.tell("!listen keyword");
    assert_eq!(t.last_msg(), "Keyword mode is on already.");
    t.tell("!agents");
    assert!(
        t.last_msg().ends_with("· listen keyword"),
        "{}",
        t.last_msg()
    );
    t.tell("!help");
    assert!(
        t.last_msg().contains("!listen [open|keyword] - "),
        "{}",
        t.last_msg()
    );
    t.tell("!listen open");
    assert_eq!(
        t.last_msg(),
        "The microphone is open: in a call, I hear all you say."
    );
    assert_eq!(t.bot.state().listen, Listen::Open);
}

#[test]
fn keyword_mode_joins_asleep_with_the_keyword_of_the_call_agent() {
    let mut t = T::new();
    keyworded(&mut t);
    ready(&mut t);
    let rtc = keyword_calls(&mut t);
    t.tell("!listen keyword");
    t.event_in(None, member("PHONE", &element()));
    let started = rtc.borrow().started[0].clone();
    assert_eq!(
        (
            &started["listen"],
            &started["keyword"],
            &started["keyword_model"],
            &started["keyword_threshold"],
            &started["follow_ms"],
        ),
        (
            &json!("keyword"),
            &json!(TOKENS),
            &json!("/m"),
            &json!(0.25),
            &json!(8000)
        )
    );
    assert_eq!(
        t.last_msg(),
        "Joined the call: I hear you; answers come as text only. Keyword mode: I hear you only \
         after \"Hey Nora\"."
    );
}

#[test]
fn keyword_mode_with_an_agent_without_a_keyword_hears_nothing_and_says_so() {
    let mut t = T::new();
    keyworded(&mut t);
    t.set("wB:p1", "idle");
    t.poll();
    t.tell("!attach repo-wB");
    let rtc = keyword_calls(&mut t);
    t.tell("!listen keyword");
    t.event_in(None, member("PHONE", &element()));
    let started = rtc.borrow().started[0].clone();
    assert_eq!(
        (&started["listen"], &started["keyword"]),
        (&json!("keyword"), &Value::Null)
    );
    assert_eq!(
        t.last_msg(),
        "Joined the call: I hear you; answers come as text only. Keyword mode, but repo-wB has \
         no keyword: I hear nothing. Type !listen open."
    );
}

#[test]
fn keyword_mode_is_refused_while_the_call_agent_has_no_keyword() {
    let mut t = T::new();
    keyworded(&mut t);
    t.set("wB:p1", "idle");
    t.poll();
    t.tell("!attach repo-wB");
    let rtc = keyword_calls(&mut t);
    t.event_in(None, member("PHONE", &element()));
    t.tell("!listen keyword");
    assert_eq!(
        t.last_msg(),
        "Not changed: repo-wB has no keyword. Set its call.keyword."
    );
    assert_eq!(t.bot.state().listen, Listen::Open);
    assert_eq!(listens(&rtc.borrow().sent), Vec::<Value>::new());
}

/// The owner calls in the main chat, where the agent in `wA:p1`, with the
/// keyword "Hey Nora", is idle; in keyword mode.
fn in_keyword_call() -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = in_call();
    keyworded(&mut t);
    model(&mut t);
    t.poll();
    t.tell("!listen keyword");
    t.start = t.matrix.sent().len();
    t.clear_log();
    (t, rtc)
}

#[test]
fn mode_change_goes_to_the_helper_of_each_call() {
    let (mut t, rtc) = in_keyword_call();
    t.tell("!listen open");
    assert_eq!(
        listens(&rtc.borrow().sent),
        [fixture_value("listen"), fixture_value("listen_open")]
    );
}

fn fixture_value(name: &str) -> Value {
    serde_json::from_str(&fixture(name)).expect("a line")
}

#[test]
fn spoken_mode_change_is_confirmed_in_the_call() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    rtc.borrow_mut().plays = true;
    heard(&mut t, &rtc, 1, "Hey Nora, open microphone.");
    assert_eq!(t.bot.state().listen, Listen::Open);
    assert_eq!(
        texts(&said.borrow()).join(" "),
        "Open microphone. I hear all you say."
    );
    said.borrow_mut().clear();
    t.sync();
    heard(&mut t, &rtc, 2, "Keyword mode, please.");
    assert_eq!(t.bot.state().listen, Listen::Keyword);
    assert_eq!(
        texts(&said.borrow()).join(" "),
        "Keyword mode. Say Hey Nora first."
    );
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
}

#[test]
fn spoken_mode_change_is_refused_while_the_call_plays() {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    answers(&mut t, &[("u2", "One. Two. Three.")]);
    heard(&mut t, &rtc, 2, "Hey Nora, open microphone.");
    assert_eq!(
        t.last_msg(),
        "Mode not changed: say it again when the call is quiet."
    );
    assert_eq!(t.bot.state().listen, Listen::Keyword);
}

#[test]
fn keyword_is_taken_off_what_the_agent_and_the_record_get() {
    let (mut t, rtc) = in_keyword_call();
    heard(&mut t, &rtc, 1, "Hey Norah, run the tests.");
    heard(&mut t, &rtc, 2, "Hey Nora.");
    assert_eq!(t.prompts(), ["run the tests."]);
    // Where keyword mode is not set up, nothing is taken off, and the
    // words of a mode are words
    let (mut t, rtc) = in_call();
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    t.set("wA:p1", "idle");
    t.poll();
    heard(&mut t, &rtc, 2, "Open microphone.");
    assert_eq!(
        t.prompts(),
        ["Hey Nora, run the tests.", "Open microphone."]
    );
}

#[test]
fn end_phrase_closes_the_window_and_reaches_no_agent() {
    let (mut t, rtc) = in_keyword_call();
    heard(&mut t, &rtc, 1, "Hey Nora, that's all.");
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    assert!(rtc.borrow().sent.contains(&fixture_value("sleep")));
    let (mut t, rtc) = in_call();
    heard(&mut t, &rtc, 1, "That's all.");
    assert_eq!(t.prompts(), ["That's all."]);
    assert!(!rtc.borrow().sent.contains(&fixture_value("sleep")));
}

#[test]
fn answer_to_a_prompt_of_the_window_opens_it_again_and_a_typed_one_does_not() {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    rtc.borrow_mut().plays = true;
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    answers(&mut t, &[("u2", "One. Two.")]);
    t.sync();
    t.sync();
    let follow = fixture_value("follow");
    let follows = |rtc: &super::Rtc| rtc.sent.iter().filter(|l| **l == follow).count();
    assert_eq!(follows(&rtc.borrow()), 1, "{:?}", rtc.borrow().sent);
    t.tell("and the docs");
    answers(&mut t, &[("u2", "One. Two."), ("u3", "Three. Four.")]);
    t.sync();
    t.sync();
    assert_eq!(follows(&rtc.borrow()), 1, "{:?}", rtc.borrow().sent);
}

#[test]
fn window_lines_go_to_the_journal() {
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().lines.push(fixture("woke"));
    rtc.borrow_mut().lines.push(fixture("slept"));
    t.sync();
    let room = t.room.clone();
    assert!(t.log_lines().contains(&format!("{room} call woke")));
    assert!(t.log_lines().contains(&format!("{room} call slept quiet")));
}

#[test]
fn attach_sends_the_keyword_of_the_new_agent() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    t.set("wB:p1", "idle");
    t.poll();
    t.tell("!attach repo-wB");
    assert_eq!(
        listens(&rtc.borrow().sent).last(),
        Some(&json!({"listen": "keyword", "keyword": null}))
    );
    let deaf = "Keyword mode, but repo-wB has no keyword: I hear nothing. Type !listen open.";
    let msgs = t.new_msgs();
    assert!(msgs.iter().any(|m| m == deaf), "{msgs:?}");
    assert_eq!(
        texts(&said.borrow()).join(" "),
        "Keyword mode, but repo-wB has no keyword. I hear nothing now."
    );
}

#[test]
fn keyword_mode_without_a_model_is_the_open_microphone_and_can_be_left() {
    let mut t = T::new();
    keyworded(&mut t);
    ready(&mut t);
    let rtc = keyword_calls(&mut t);
    t.tell("!listen keyword");
    t.bot
        .deps_mut()
        .calls
        .as_mut()
        .expect("calls")
        .keyword_model = None;
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().started[0]["listen"], json!("open"));
    assert_eq!(
        t.last_msg(),
        "Joined the call: I hear you; answers come as text only."
    );
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    assert_eq!(t.prompts(), ["Hey Nora, run the tests."]);
    t.tell("!listen open");
    assert_eq!(
        t.last_msg(),
        "The microphone is open: in a call, I hear all you say."
    );
    assert_eq!(t.bot.state().listen, Listen::Open);
}

#[test]
fn spoken_open_needs_the_keyword_in_the_same_utterance() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    rtc.borrow_mut().plays = true;
    heard(&mut t, &rtc, 1, "Open microphone.");
    assert_eq!(t.bot.state().listen, Listen::Keyword);
    assert_eq!(
        t.last_msg(),
        "Not changed: say Hey Nora first to open the microphone."
    );
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    said.borrow_mut().clear();
    t.sync();
    heard(&mut t, &rtc, 2, "Hey Nora, open microphone.");
    assert_eq!(t.bot.state().listen, Listen::Open);
}

#[test]
fn spoken_open_without_the_keyword_is_refused_at_the_hang_up() {
    // Kept, or still heard by whisper at the hang-up
    for late in [false, true] {
        let (mut t, rtc) = in_keyword_call();
        if late {
            t.hearing_takes(2.0);
        }
        hear(&mut t, &rtc, 1, "Open microphone.");
        t.event_in(None, member("PHONE", &json!({})));
        t.advance(3.0);
        t.bot.call_step();
        assert_eq!(t.bot.state().listen, Listen::Keyword, "{late}");
        let msgs = t.new_msgs();
        let refused = "Not changed: say Hey Nora first to open the microphone.";
        assert!(msgs.iter().any(|m| m == refused), "{late}: {msgs:?}");
    }
}

/// The owner hangs up; what whisper still hears goes once heard.
fn hang_up(t: &mut T) {
    t.event_in(None, member("PHONE", &json!({})));
    t.advance(3.0);
    t.bot.call_step();
}

#[test]
fn keyword_is_taken_off_words_heard_after_the_hang_up() {
    let (mut t, rtc) = in_keyword_call();
    t.hearing_takes(2.0);
    hear(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    hang_up(&mut t);
    assert_eq!(t.prompts(), ["run the tests."]);
    // The name alone right after the wake
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().lines.push(fixture("woke"));
    t.sync();
    t.hearing_takes(2.0);
    hear(&mut t, &rtc, 1, "Hi Nora, run the tests.");
    hang_up(&mut t);
    assert_eq!(t.prompts(), ["run the tests."]);
    // With the keyword, an open goes as in the call
    let (mut t, rtc) = in_keyword_call();
    t.hearing_takes(2.0);
    hear(&mut t, &rtc, 1, "Hey Nora, open microphone.");
    hang_up(&mut t);
    assert_eq!(t.bot.state().listen, Listen::Open);
}

#[test]
fn end_phrase_at_the_hang_up_reaches_no_agent() {
    // Kept, or still heard by whisper at the hang-up
    for late in [false, true] {
        let (mut t, rtc) = in_keyword_call();
        if late {
            t.hearing_takes(2.0);
        }
        hear(&mut t, &rtc, 1, "Hey Nora, that's all.");
        hang_up(&mut t);
        assert!(t.prompts().is_empty(), "{late}: {:?}", t.prompts());
        let end = format!("{} call heard the end", t.room);
        assert!(t.log_lines().contains(&end), "{late}: {:?}", t.log_lines());
    }
}

#[test]
fn misheard_keyword_right_after_the_wake_comes_off() {
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().lines.push(fixture("woke"));
    t.sync();
    heard(&mut t, &rtc, 1, "Hi Nora, run the tests.");
    // Only the first utterance after the wake
    heard(&mut t, &rtc, 2, "Hi Nora, and the docs.");
    assert_eq!(t.prompts(), ["run the tests.", "Hi Nora, and the docs."]);
}

#[test]
fn answer_that_the_call_dropped_opens_no_window_later() {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    answers(&mut t, &[("u2", "One. Two.")]);
    t.sync();
    let wav = super::said_wav(&rtc, 1);
    let failed = json!({"event": "failed", "path": wav}).to_string();
    rtc.borrow_mut().lines.push(failed);
    t.sync();
    rtc.borrow_mut().plays = true;
    t.tell("and the docs");
    answers(&mut t, &[("u2", "One. Two."), ("u3", "Three. Four.")]);
    t.sync();
    t.sync();
    let follow = fixture_value("follow");
    assert!(
        !rtc.borrow().sent.contains(&follow),
        "{:?}",
        rtc.borrow().sent
    );
}
