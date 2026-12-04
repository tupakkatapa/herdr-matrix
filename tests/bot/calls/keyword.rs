//! Keyword mode: in a call, the bot hears the owner only after the keyword
//! of the call's agent.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use super::{Rtc, SERVICE, calls_on, element, fixture, hear, heard, in_call, member, texts, voice};
use crate::fakes::{T, answers, last_msgtype, ready};
use herdr_matrix::bot::{AgentSettings, Keyword, SILENT};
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
fn answer_said_as_progress_opens_the_window_once_the_turn_ends() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    rtc.borrow_mut().plays = true;
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "All pass.")], None);
    t.poll();
    t.advance(25.0);
    t.poll();
    t.sync();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    t.sync();
    assert_eq!(texts(&said.borrow()), ["All pass."]);
    let follow = fixture_value("follow");
    assert!(
        rtc.borrow().sent.contains(&follow),
        "{:?}",
        rtc.borrow().sent
    );
}

#[test]
fn turn_of_the_window_that_ends_unsaid_opens_no_window_later() {
    // Stopped, or silent
    for stopped in [true, false] {
        let (mut t, rtc) = in_keyword_call();
        voice(&mut t);
        rtc.borrow_mut().plays = true;
        heard(&mut t, &rtc, 1, "Hey Nora, run the job.");
        if stopped {
            t.set("wA:p1", "working");
            t.poll();
            heard(&mut t, &rtc, 2, "Hey Nora, stop.");
            t.sync();
        } else {
            answers(&mut t, &[("u2", SILENT)]);
        }
        t.tell("and the docs");
        answers(&mut t, &[("u2", "One. Two."), ("u3", "Three. Four.")]);
        t.sync();
        t.sync();
        let follow = fixture_value("follow");
        assert!(
            !rtc.borrow().sent.contains(&follow),
            "{stopped}: {:?}",
            rtc.borrow().sent
        );
    }
}

#[test]
fn window_lines_go_to_the_journal() {
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().lines.push(woke_at(t.now()));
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

/// What the chat and the call say while keyword mode hears nothing, as
/// the call has no agent.
const NO_AGENT: [&str; 2] = [
    "Keyword mode, but the call has no agent: I hear nothing. Type !listen open.",
    "Keyword mode, but the call has no agent. I hear nothing now.",
];

#[test]
fn keyword_follows_each_change_of_the_call_agent() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    // A second agent: none is the only one, and none is attached
    t.set("wB:p1", "idle");
    t.poll();
    t.sync();
    assert_eq!(
        listens(&rtc.borrow().sent).last(),
        Some(&json!({"listen": "keyword", "keyword": null}))
    );
    let msgs = t.new_msgs();
    assert!(msgs.iter().any(|m| m == NO_AGENT[0]), "{msgs:?}");
    assert_eq!(texts(&said.borrow()), [NO_AGENT[1]]);
    // The only agent again
    t.herdr.remove("wB:p1");
    t.poll();
    t.sync();
    assert_eq!(
        listens(&rtc.borrow().sent).last(),
        Some(&json!({"listen": "keyword", "keyword": TOKENS}))
    );
    let sent = listens(&rtc.borrow().sent).len();
    t.sync();
    assert_eq!(listens(&rtc.borrow().sent).len(), sent);
}

#[test]
fn agent_missing_from_a_listing_keeps_its_keyword_until_it_is_gone() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    let sent = listens(&rtc.borrow().sent).len();
    t.herdr.remove("wA:p1");
    t.poll();
    t.sync();
    t.set("wA:p1", "idle");
    t.poll();
    t.sync();
    assert_eq!(listens(&rtc.borrow().sent).len(), sent);
    let msgs = t.new_msgs();
    assert!(!msgs.iter().any(|m| m == NO_AGENT[0]), "{msgs:?}");
    assert!(said.borrow().is_empty());
    // Gone for a minute and three looks
    t.herdr.remove("wA:p1");
    for _ in 0..3 {
        t.advance(30.0);
        t.poll();
        t.sync();
    }
    assert_eq!(
        listens(&rtc.borrow().sent).last(),
        Some(&json!({"listen": "keyword", "keyword": null}))
    );
    let msgs = t.new_msgs();
    assert!(msgs.iter().any(|m| m == NO_AGENT[0]), "{msgs:?}");
}

#[test]
fn attach_while_the_agent_is_missing_sends_the_keyword_of_the_new_one_at_once() {
    let (mut t, rtc) = in_keyword_call();
    t.set("wB:p1", "idle");
    t.herdr.remove("wA:p1");
    t.poll();
    t.sync();
    let sent = listens(&rtc.borrow().sent).len();
    t.tell("!attach repo-wB");
    let listens = listens(&rtc.borrow().sent);
    assert_eq!(listens.len(), sent + 1, "{listens:?}");
    assert_eq!(
        listens.last(),
        Some(&json!({"listen": "keyword", "keyword": null}))
    );
}

#[test]
fn spotter_that_cannot_load_is_told_once_a_call() {
    let (mut t, rtc) = in_keyword_call();
    let said = voice(&mut t);
    for _ in 0..2 {
        rtc.borrow_mut().lines.push(fixture("spotter_failed"));
        t.sync();
    }
    let deaf = "Keyword mode, but the call cannot hear the keyword: I hear nothing. Type \
                !listen open.";
    let msgs = t.new_msgs();
    assert_eq!(msgs.iter().filter(|m| *m == deaf).count(), 1, "{msgs:?}");
    assert_eq!(
        texts(&said.borrow()),
        ["Keyword mode, but I cannot hear the keyword. I hear nothing now."]
    );
    let line = format!(
        "{} call spotter failed: the keyword spotter: the keyword has the token ▁XX, which the \
         model does not know",
        t.room
    );
    assert!(t.log_lines().contains(&line), "{:?}", t.log_lines());
}

#[test]
fn keyword_mode_join_without_an_agent_says_it_hears_nothing() {
    let mut t = T::new();
    keyworded(&mut t);
    let rtc = keyword_calls(&mut t);
    t.tell("!listen keyword");
    voice(&mut t);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().started[0]["keyword"], Value::Null);
    let msg = t.last_msg();
    assert!(msg.ends_with(NO_AGENT[0]), "{msg}");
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
    assert_eq!(texts(&said.borrow()), ["Say Hey Nora first."]);
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    said.borrow_mut().clear();
    t.sync();
    t.sync();
    // Once the call is quiet
    t.advance(8.0);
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

/// The refusal of a mode that a call heard over the bot.
const NOT_QUIET: &str = "Mode not changed: say it again when the call is quiet.";

/// The helper heard the owner say `transcript` in the wav `<n>.wav` of
/// `ms`, whose last sound was at `end` on the test's clock: the wav has
/// the 200 ms before his first sound and after his last, as the helper's.
fn spoke(t: &mut T, rtc: &Rc<RefCell<Rtc>>, n: u32, transcript: &str, end: f64, ms: u64) {
    let path = super::dir(rtc).join(format!("{n}.wav"));
    fs::write(&path, b"RIFF").expect("write");
    *t.transcript.borrow_mut() = transcript.into();
    let line = json!({"event": "heard", "path": path, "ms": ms, "end": end * 1000.0});
    rtc.borrow_mut().lines.push(line.to_string());
    t.sync();
}

/// The Say lines the helper got.
fn says(rtc: &Rc<RefCell<Rtc>>) -> usize {
    rtc.borrow()
        .sent
        .iter()
        .filter(|line| line.get("say").is_some())
        .count()
}

/// In a call in keyword mode, after 10 s of quiet, the agent answers the
/// owner with `answer`, which the call says at once. The owner's
/// microphone hears `heard` back: its first sound 0.1 s after the call
/// started to say it, its last 1.3 s after. whisper still hears it when
/// `late`.
fn played_back(answer: &str, heard: &str, late: bool) -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    rtc.borrow_mut().plays = true;
    super::heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    t.advance(10.0);
    t.sync();
    answers(&mut t, &[("u2", answer)]);
    assert_eq!(says(&rtc), 1, "the call says the answer");
    let said = t.now();
    t.advance(2.0);
    if late {
        t.hearing_takes(2.0);
    }
    spoke(&mut t, &rtc, 2, heard, said + 1.3, 1600);
    (t, rtc)
}

#[test]
fn own_voice_that_says_open_opens_no_microphone() {
    for (answer, heard) in [
        // The first sentence after quiet: its echo seems to start before it
        ("Hey Nora, open micro-phone.", "Hey Nora, open microphone."),
        (
            "Hey , Nora, open micro-phone.",
            "Hey Nora, open microphone.",
        ),
        (
            "Done. Hey Nora, open micro-phone.",
            "Hey Nora, open microphone.",
        ),
        ("Done. Now say: open micro-phone.", "Open microphone."),
    ] {
        let (mut t, _rtc) = played_back(answer, heard, false);
        t.advance(3.0);
        t.sync();
        assert_eq!(t.bot.state().listen, Listen::Keyword, "{answer}");
        let msgs = t.new_msgs();
        assert!(msgs.iter().any(|m| m == NOT_QUIET), "{answer}: {msgs:?}");
    }
}

#[test]
fn own_voice_that_says_open_opens_no_microphone_after_the_hang_up() {
    // Kept, or still heard by whisper at the hang-up
    for late in [false, true] {
        let (mut t, _rtc) = played_back(
            "Hey Nora, open micro-phone.",
            "Hey Nora, open microphone.",
            late,
        );
        hang_up(&mut t);
        assert_eq!(t.bot.state().listen, Listen::Keyword, "{late}");
        let msgs = t.new_msgs();
        assert!(msgs.iter().any(|m| m == NOT_QUIET), "{late}: {msgs:?}");
    }
}

/// In a call in keyword mode, the call said an answer, and the owner says
/// "Hey Nora, open microphone" 1.2 s long, his first sound `after` s
/// after the call started to say it.
fn open_after(after: f64) -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    rtc.borrow_mut().plays = true;
    super::heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    t.advance(10.0);
    t.sync();
    answers(&mut t, &[("u2", "Done.")]);
    let said = t.now();
    t.sync();
    t.advance(after + 1.9);
    t.sync();
    spoke(
        &mut t,
        &rtc,
        2,
        "Hey Nora, open microphone.",
        said + after + 1.2,
        1600,
    );
    t.advance(3.0);
    t.sync();
    (t, rtc)
}

#[test]
fn open_needs_3_s_of_quiet_before_it() {
    let (t, _) = open_after(3.5);
    assert_eq!(t.bot.state().listen, Listen::Keyword);
    assert!(t.new_msgs().iter().any(|m| m == NOT_QUIET));
    let (t, _) = open_after(6.0);
    assert_eq!(t.bot.state().listen, Listen::Open);
}

#[test]
fn open_refused_as_the_call_played_plays_the_failure_tone_which_is_output_too() {
    let (mut t, rtc) = open_after(3.5);
    let failed = json!({"cue": "failed"});
    let tones = |rtc: &Rtc| rtc.sent.iter().filter(|l| **l == failed).count();
    assert_eq!(tones(&rtc.borrow()), 1, "{:?}", rtc.borrow().sent);
    // Said again, his first sound 2.5 s after the tone
    let tone = t.now();
    t.advance(4.5);
    t.sync();
    spoke(
        &mut t,
        &rtc,
        3,
        "Hey Nora, open microphone.",
        tone + 3.9,
        1600,
    );
    t.advance(3.0);
    t.sync();
    assert_eq!(t.bot.state().listen, Listen::Keyword);
    assert_eq!(tones(&rtc.borrow()), 2);
}

#[test]
fn open_that_ends_as_the_call_plays_is_refused() {
    // The call starts to say an answer as he speaks, or 0.6 s after his
    // last sound: 0.4 s after the tail of the wav
    for say_at in [0.8, 2.1] {
        let (mut t, rtc) = in_keyword_call();
        voice(&mut t);
        rtc.borrow_mut().plays = true;
        t.tell("and the docs");
        t.advance(10.0);
        t.sync();
        let start = t.now();
        t.advance(say_at);
        answers(&mut t, &[("u2", "Done.")]);
        assert_eq!(says(&rtc), 1, "{say_at}: the call says the answer");
        t.advance(2.5 - say_at);
        spoke(
            &mut t,
            &rtc,
            1,
            "Hey Nora, open microphone.",
            start + 1.5,
            1900,
        );
        t.advance(3.0);
        t.sync();
        assert_eq!(t.bot.state().listen, Listen::Keyword, "{say_at}");
        let msgs = t.new_msgs();
        assert!(msgs.iter().any(|m| m == NOT_QUIET), "{say_at}: {msgs:?}");
    }
}

#[test]
fn open_said_when_the_call_is_quiet_again_opens_the_microphone() {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    rtc.borrow_mut().plays = true;
    heard(&mut t, &rtc, 1, "Hey Nora, open microphone.");
    assert_eq!(t.bot.state().listen, Listen::Open);
}

#[test]
fn sleep_tone_and_music_that_ended_are_output_of_the_bot() {
    // The sleep tone, or the music that ended
    for music in [false, true] {
        let (mut t, rtc) = in_keyword_call();
        if music {
            rtc.borrow_mut().sent.clear();
            let wav = super::music::playing(&mut t, &rtc);
            let ended = json!({"event": "music_ended", "path": wav});
            rtc.borrow_mut().lines.push(ended.to_string());
        } else {
            rtc.borrow_mut().lines.push(fixture("slept"));
        }
        t.sync();
        let ended = t.now();
        // His first sound 2.5 s after
        t.advance(4.5);
        spoke(
            &mut t,
            &rtc,
            1,
            "Hey Nora, open microphone.",
            ended + 3.7,
            1600,
        );
        t.advance(3.0);
        t.sync();
        assert_eq!(t.bot.state().listen, Listen::Keyword, "{music}");
        let msgs = t.new_msgs();
        assert!(msgs.iter().any(|m| m == NOT_QUIET), "{music}: {msgs:?}");
    }
}

#[test]
fn quieted_asleep_sends_the_rest_to_the_chat_at_once_with_no_cut_note() {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    answers(&mut t, &[("u2", "One. Two. Three.")]);
    t.start = t.matrix.sent().len();
    let prompts = t.prompts();
    rtc.borrow_mut().lines.push(fixture("quieted"));
    t.sync();
    assert_eq!(t.new_msgs(), ["One. Two. Three."]);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(t.prompts(), prompts, "nothing was heard");
    let line = format!(
        "{} call quieted 610 coupling=-15.0 gate=-17.0 level=-12.0",
        t.room
    );
    assert!(t.log_lines().contains(&line), "{:?}", t.log_lines());
    t.advance(10.0);
    heard(&mut t, &rtc, 2, "Hey Nora, and the docs.");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs.");
}

#[test]
fn quieted_asleep_marks_the_music_paused() {
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().sent.clear();
    super::music::playing(&mut t, &rtc);
    rtc.borrow_mut().lines.push(fixture("quieted"));
    t.sync();
    let paused = format!("{} call music paused", t.room);
    assert!(t.log_lines().contains(&paused), "{:?}", t.log_lines());
    t.advance(10.0);
    heard(&mut t, &rtc, 1, "Hey Nora, resume the music.");
    assert!(rtc.borrow().sent.contains(&json!({"music": "resume"})));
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
    rtc.borrow_mut().lines.push(woke_at(t.now()));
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
    rtc.borrow_mut().lines.push(woke_at(t.now()));
    t.sync();
    heard(&mut t, &rtc, 1, "Hi Nora, run the tests.");
    // Only the first utterance after the wake
    heard(&mut t, &rtc, 2, "Hi Nora, and the docs.");
    assert_eq!(t.prompts(), ["run the tests.", "Hi Nora, and the docs."]);
}

#[test]
fn wake_is_of_the_utterance_after_it_not_of_one_that_whisper_still_hears() {
    let (mut t, rtc) = in_keyword_call();
    t.hearing_takes(2.0);
    hear(&mut t, &rtc, 1, "Hi Nora, and the docs.");
    rtc.borrow_mut().lines.push(woke_at(t.now()));
    t.sync();
    hear(&mut t, &rtc, 2, "Hi Nora, run the tests.");
    for _ in 0..3 {
        t.advance(3.0);
        t.sync();
    }
    let prompts = t.prompts().join(" ");
    assert!(
        prompts.contains("Hi Nora, and the docs.") && !prompts.contains("Hi Nora, run"),
        "{prompts}"
    );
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

#[test]
fn answer_the_voice_failed_on_after_its_turn_opens_no_window_later() {
    let (mut t, rtc) = in_keyword_call();
    super::voice_thread_failing(&mut t, 0.4, Some(2));
    rtc.borrow_mut().plays = true;
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    answers(&mut t, &[("u2", super::SENTENCES)]);
    super::step(&mut t, 0.8);
    super::step(&mut t, 2.0);
    t.tell("and the docs");
    answers(&mut t, &[("u2", super::SENTENCES), ("u3", "Three. Four.")]);
    for _ in 0..4 {
        super::step(&mut t, 1.0);
    }
    assert!(
        says(&rtc) > 1,
        "the call says the answer to the typed prompt"
    );
    let follow = fixture_value("follow");
    assert!(
        !rtc.borrow().sent.contains(&follow),
        "{:?}",
        rtc.borrow().sent
    );
}

/// In a call in keyword mode in the main chat, the owner calls in the own
/// chat of its agent too: the helper of that call is the second one.
fn in_two_keyword_calls() -> (T, Rc<RefCell<Rtc>>, herdr_matrix::state::Chat) {
    let (mut t, rtc) = in_keyword_call();
    let chat = t.spawn("wA:p1", "repo-wA");
    t.event_in(Some(&chat), member("PHONE", &element()));
    t.sync();
    (t, rtc, chat)
}

/// The helper of the `n`th call heard the owner say `transcript` in the
/// wav `<wav>.wav` of the last call's directory.
fn heard_by(t: &mut T, rtc: &Rc<RefCell<Rtc>>, n: usize, wav: u32, transcript: &str) {
    let path = super::dir(rtc).join(format!("{wav}.wav"));
    fs::write(&path, b"RIFF").expect("write");
    *t.transcript.borrow_mut() = transcript.into();
    let line = json!({"event": "heard", "path": path, "ms": 1200});
    rtc.borrow_mut().aside.push((n, line.to_string()));
    t.sync();
    t.advance(3.0);
    t.sync();
}

#[test]
fn open_said_in_one_call_is_refused_while_another_plays() {
    // The call in the main chat played the sleep, or nothing
    for played in [true, false] {
        let (mut t, rtc, chat) = in_two_keyword_calls();
        if played {
            rtc.borrow_mut().aside.push((1, fixture("slept")));
        }
        t.sync();
        t.advance(1.0);
        heard_by(&mut t, &rtc, 2, 1, "Hey Nora, open microphone.");
        let open = t.bot.state().listen == Listen::Open;
        assert_eq!(open, !played, "{played}");
        let refused = t.in_chat(&chat).iter().any(|m| m == NOT_QUIET);
        assert_eq!(refused, played, "{played}: {:?}", t.in_chat(&chat));
    }
}

/// The `woke` line of a wake at `at` on the test's clock.
fn woke_at(at: f64) -> String {
    json!({"event": "woke", "at": at * 1000.0}).to_string()
}

/// In a call in keyword mode, the call says the answer to a typed prompt,
/// which ends with the keyword; when it stopped.
fn said_answer(t: &mut T, rtc: &Rc<RefCell<Rtc>>) -> f64 {
    voice(t);
    rtc.borrow_mut().plays = true;
    t.tell("and the docs");
    t.advance(10.0);
    t.sync();
    answers(t, &[("u2", "Done. Ask Nora.")]);
    assert_eq!(says(rtc), 1, "the call says the answer");
    let stopped = t.now();
    t.sync();
    stopped
}

/// The call slept again on the line of the bot.
fn slept_for_the_bot(rtc: &Rc<RefCell<Rtc>>) {
    let line = json!({"event": "slept", "why": "bot"});
    rtc.borrow_mut().lines.push(line.to_string());
}

#[test]
fn wake_on_the_echo_of_the_call_sleeps_at_once_and_nothing_is_heard() {
    // 0.9 s or 1.4 s after the call stopped; the utterance of the wake
    // comes after the sleep went, or in the same look as the wake
    for (after, same_look) in [(0.9, false), (0.9, true), (1.4, false)] {
        let case = format!("{after} {same_look}");
        let (mut t, rtc) = in_keyword_call();
        let stopped = said_answer(&mut t, &rtc);
        t.advance(after);
        let (wavs, prompts) = (t.heard.borrow().len(), t.prompts());
        rtc.borrow_mut().lines.push(woke_at(stopped + after));
        if !same_look {
            t.sync();
            assert!(
                rtc.borrow().sent.contains(&fixture_value("sleep")),
                "{case}: {:?}",
                rtc.borrow().sent
            );
        }
        let wav = hear(&mut t, &rtc, 2, "Hey Nora, run the tests.");
        slept_for_the_bot(&rtc);
        t.advance(3.0);
        t.sync();
        assert!(
            rtc.borrow().sent.contains(&fixture_value("sleep")),
            "{case}"
        );
        assert!(!wav.exists(), "{case}");
        assert_eq!(t.heard.borrow().len(), wavs, "{case}");
        assert_eq!(t.prompts(), prompts, "{case}");
        let room = t.room.clone();
        let logged = t.log_lines();
        assert!(
            logged.contains(&format!("{room} call woke on its own output")),
            "{case}: {logged:?}"
        );
        assert!(!logged.contains(&format!("{room} call woke")), "{case}");
        // Once it slept, what it writes is heard: a window that an answer
        // opens has no wake
        heard(&mut t, &rtc, 3, "Hey Nora, run the tests.");
        let last = t.prompts().last().cloned().unwrap_or_default();
        assert!(last.ends_with(" run the tests."), "{case}: {last}");
    }
}

#[test]
fn mode_change_after_a_wake_on_the_echo_hears_again() {
    let (mut t, rtc) = in_keyword_call();
    let stopped = said_answer(&mut t, &rtc);
    t.advance(0.9);
    rtc.borrow_mut().lines.push(woke_at(stopped + 0.9));
    t.sync();
    t.tell("!listen open");
    heard(&mut t, &rtc, 2, "Run the tests.");
    let last = t.prompts().last().cloned().unwrap_or_default();
    assert!(last.ends_with(" Run the tests."), "{last}");
}

#[test]
fn wake_right_after_he_quieted_the_call_is_heard() {
    let (mut t, rtc) = in_keyword_call();
    voice(&mut t);
    t.tell("and the docs");
    t.advance(10.0);
    t.sync();
    answers(&mut t, &[("u2", "Done. Ask Nora.")]);
    assert_eq!(says(&rtc), 1, "the call says the answer");
    t.advance(0.5);
    rtc.borrow_mut().lines.push(fixture("quieted"));
    t.sync();
    let quieted = t.now();
    t.advance(0.8);
    rtc.borrow_mut().lines.push(woke_at(quieted + 0.8));
    heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    assert!(!rtc.borrow().sent.contains(&fixture_value("sleep")));
    let last = t.prompts().last().cloned().unwrap_or_default();
    assert!(last.ends_with(" run the tests."), "{last}");
}

#[test]
fn wake_right_after_he_quieted_the_call_is_heard_when_read_late_with_it() {
    for music in [false, true] {
        let (mut t, rtc) = in_keyword_call();
        rtc.borrow_mut().sent.clear();
        if music {
            super::music::playing(&mut t, &rtc);
        }
        voice(&mut t);
        t.tell("and the docs");
        t.advance(10.0);
        t.sync();
        answers(&mut t, &[("u2", "Done. Ask Nora.")]);
        assert_eq!(says(&rtc), 1, "{music}: the call says the answer");
        t.advance(0.5);
        let quieted = t.now();
        let mut line = fixture_value("quieted");
        line["at"] = json!(quieted * 1000.0);
        // The bot reads the cut and the wake in one look, 1 s later
        t.advance(1.0);
        rtc.borrow_mut()
            .lines
            .extend([line.to_string(), woke_at(quieted + 0.8)]);
        heard(&mut t, &rtc, 1, "Hey Nora, run the tests.");
        assert!(
            !rtc.borrow().sent.contains(&fixture_value("sleep")),
            "{music}"
        );
        let last = t.prompts().last().cloned().unwrap_or_default();
        assert!(last.ends_with(" run the tests."), "{music}: {last}");
    }
}

#[test]
fn wake_after_the_late_echo_of_a_sentence_is_heard() {
    let (mut t, rtc) = in_keyword_call();
    let stopped = said_answer(&mut t, &rtc);
    t.advance(1.6);
    rtc.borrow_mut().lines.push(woke_at(stopped + 1.6));
    heard(&mut t, &rtc, 2, "Hey Nora, run the tests.");
    assert!(!rtc.borrow().sent.contains(&fixture_value("sleep")));
}

#[test]
fn wake_without_a_time_it_can_use_sleeps_at_once() {
    // No time, or a time after the bot read it
    for line in [
        json!({"event": "woke"}),
        json!({"event": "woke", "at": 2e12}),
    ] {
        let (mut t, rtc) = in_keyword_call();
        rtc.borrow_mut().lines.push(line.to_string());
        hear(&mut t, &rtc, 1, "Hey Nora, run the tests.");
        assert!(
            rtc.borrow().sent.contains(&fixture_value("sleep")),
            "{line}"
        );
        slept_for_the_bot(&rtc);
        t.advance(3.0);
        t.sync();
        assert!(t.prompts().is_empty(), "{line}: {:?}", t.prompts());
    }
}

#[test]
fn wake_in_one_call_while_another_plays_sleeps_at_once() {
    let (mut t, rtc, _chat) = in_two_keyword_calls();
    // The call in the main chat plays its sleep
    rtc.borrow_mut().aside.push((1, fixture("slept")));
    t.sync();
    rtc.borrow_mut().aside.push((2, woke_at(t.now())));
    t.sync();
    assert!(rtc.borrow().sent.contains(&fixture_value("sleep")));
}

#[test]
fn wake_2_s_after_the_call_stopped_is_heard() {
    let (mut t, rtc) = in_keyword_call();
    let stopped = said_answer(&mut t, &rtc);
    t.advance(2.0);
    rtc.borrow_mut().lines.push(woke_at(stopped + 2.0));
    heard(&mut t, &rtc, 2, "Hey Nora, run the tests.");
    assert!(!rtc.borrow().sent.contains(&fixture_value("sleep")));
    assert!(
        t.prompts()
            .last()
            .is_some_and(|p| p.ends_with(" run the tests."))
    );
    let woke = format!("{} call woke", t.room);
    assert!(t.log_lines().contains(&woke), "{:?}", t.log_lines());
}

#[test]
fn wake_soon_after_a_choice_paused_the_music_sleeps_at_once() {
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().sent.clear();
    super::music::playing(&mut t, &rtc);
    t.advance(30.0);
    // A choice of the desk turn: nothing is read out after the pause
    t.go_away();
    super::asks(&mut t, Some(crate::fakes::fruit()));
    assert_eq!(rtc.borrow().sent, [json!({"music": "pause"})]);
    let paused = t.now();
    t.advance(1.2);
    rtc.borrow_mut().lines.push(woke_at(paused + 1.2));
    t.sync();
    assert!(rtc.borrow().sent.contains(&fixture_value("sleep")));
    let logged = format!("{} call woke on its own output", t.room);
    assert!(t.log_lines().contains(&logged), "{:?}", t.log_lines());
}

#[test]
fn wake_while_the_music_plays_sleeps_at_once() {
    let (mut t, rtc) = in_keyword_call();
    rtc.borrow_mut().sent.clear();
    super::music::playing(&mut t, &rtc);
    t.advance(30.0);
    rtc.borrow_mut().lines.push(woke_at(t.now()));
    hear(&mut t, &rtc, 1, "Hey Nora, run the tests.");
    assert!(rtc.borrow().sent.contains(&fixture_value("sleep")));
    slept_for_the_bot(&rtc);
    t.advance(3.0);
    t.sync();
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
}
