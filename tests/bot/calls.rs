//! Calls the owner starts in a chat: the bot joins and leaves them, hears
//! the owner in them, and speaks the answers.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::fakes::{BOT, OWNER, PERMISSION, T, c, fruit};
use herdr_matrix::Error;
use herdr_matrix::bot::{DEVICE, LEAVE_DELAY, RESTART_EVERY, state_key};
use herdr_matrix::call::{Calls, Helper};
use herdr_matrix::matrix::{CALL_MEMBER, quote};
use herdr_matrix::voice::Audio;
use serde_json::{Value, json};

const SERVICE: &str = "https://rtc.example.org/livekit/jwt";
const DELAYED: &str = "/_matrix/client/unstable/org.matrix.msc4140/delayed_events/";

/// What the call service and the helpers got, and how the helper is.
#[derive(Default)]
struct Rtc {
    posts: Vec<(String, Value)>,
    started: Vec<Value>,
    lines: Vec<String>,
    sent: Vec<Value>,
    running: bool,
    stopped: usize,
}

struct FakeHelper(Rc<RefCell<Rtc>>);

impl Helper for FakeHelper {
    fn lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.0.borrow_mut().lines)
    }

    fn running(&mut self) -> bool {
        self.0.borrow().running
    }

    fn send(&mut self, line: &Value) {
        self.0.borrow_mut().sent.push(line.clone());
    }

    fn stop(&mut self) {
        let mut rtc = self.0.borrow_mut();
        rtc.stopped += 1;
        rtc.running = false;
    }
}

/// Calls on, with the service `service` set.
fn calls_on(t: &mut T, service: Option<&str>) -> Rc<RefCell<Rtc>> {
    let rtc: Rc<RefCell<Rtc>> = Rc::default();
    let (posts, starts) = (rtc.clone(), rtc.clone());
    t.bot.deps_mut().calls = Some(Calls {
        service: service.map(str::to_owned),
        post: Box::new(move |url, body| {
            posts
                .borrow_mut()
                .posts
                .push((url.to_owned(), body.clone()));
            Ok(json!({"url": "wss://sfu.example.org", "jwt": "J"}))
        }),
        start: Box::new(move |first| {
            let mut rtc = starts.borrow_mut();
            rtc.started.push(first.clone());
            rtc.running = true;
            Ok(Box::new(FakeHelper(starts.clone())) as Box<dyn Helper>)
        }),
    });
    rtc
}

/// The content of a membership as Element Call sends it.
fn element() -> Value {
    json!({"application": "m.call", "call_id": "", "scope": "m.room", "device_id": "PHONE",
        "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
        "foci_preferred": [{"type": "livekit", "livekit_service_url": SERVICE,
            "livekit_alias": "!r1:example.org"}],
        "expires": 14_400_000, "m.call.intent": "audio"})
}

/// A membership of `device` of the owner, with `content`.
fn member(device: &str, content: &Value) -> Value {
    json!({"type": CALL_MEMBER, "state_key": format!("_{OWNER}_{device}_m.call"),
        "content": content})
}

/// What the bot puts as its membership for `user`.
fn bots(user: &str) -> Value {
    let mut mine = element();
    mine["device_id"] = json!(DEVICE);
    mine["membershipID"] = json!(format!("{user}:{DEVICE}"));
    mine
}

/// The path of the membership of `user` in `room`.
fn path(room: &str, user: &str) -> String {
    format!(
        "/rooms/{}/state/{CALL_MEMBER}/{}",
        quote(room),
        quote(&state_key(user, DEVICE))
    )
}

/// The requests to the homeserver, syncs aside, from `from` on.
fn requests(t: &T, from: usize) -> Vec<(String, String)> {
    t.matrix.calls()[from..]
        .iter()
        .filter(|c| c.1 != "/sync")
        .map(|c| (c.0.clone(), c.1.clone()))
        .collect()
}

/// The delayed events the bot acted on, as `<id>/<action>`.
fn delayed(t: &T) -> Vec<String> {
    t.matrix
        .calls()
        .iter()
        .filter_map(|c| c.1.strip_prefix(DELAYED).map(str::to_owned))
        .collect()
}

/// The owner calls in the main chat, and the bot joins.
fn joined_main() -> (T, Rc<RefCell<Rtc>>) {
    let mut t = T::new();
    let rtc = calls_on(&mut t, Some(SERVICE));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().started.len(), 1);
    (t, rtc)
}

#[test]
fn call_is_left_alone_while_calls_are_off() {
    let mut t = T::new();
    let from = t.matrix.calls().len();
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(requests(&t, from), []);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(t.log_lines(), Vec::<String>::new());
}

#[test]
fn owner_call_in_the_main_chat_is_joined() {
    let mut t = T::new();
    let rtc = calls_on(&mut t, Some(SERVICE));
    let from = t.matrix.calls().len();
    t.event_in(None, member("PHONE", &element()));
    let path = path(&t.room, BOT);
    let openid = format!("/user/{}/openid/request_token", quote(BOT));
    assert_eq!(
        requests(&t, from),
        [
            ("POST".to_owned(), openid.clone()),
            ("PUT".to_owned(), path.clone()),
            ("PUT".to_owned(), path.clone()),
        ]
    );
    assert!(t.matrix.has("POST", &openid, Some(json!({})), &[]));
    let delay = LEAVE_DELAY.as_millis().to_string();
    assert!(t.matrix.has(
        "PUT",
        &path,
        Some(json!({})),
        &[("org.matrix.msc4140.delay", &delay)]
    ));
    assert!(t.matrix.has("PUT", &path, Some(bots(BOT)), &[]));
    let token = json!({"access_token": format!("oid-{BOT}"), "token_type": "Bearer",
        "matrix_server_name": "example.org", "expires_in": 3600});
    assert_eq!(
        rtc.borrow().posts,
        [(
            format!("{SERVICE}/sfu/get"),
            json!({"room": t.room, "openid_token": token, "device_id": DEVICE})
        )]
    );
    let dir = dir(&rtc);
    assert_eq!(
        rtc.borrow().started,
        [
            json!({"url": "wss://sfu.example.org", "token": "J", "owner": format!("{OWNER}:"),
            "dir": dir})
        ]
    );
    assert!(dir.is_dir() && dir.starts_with(t.files().join("calls")));
    assert_eq!(t.log_lines(), [format!("{} call joined", t.room)]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn owner_call_in_an_own_chat_is_joined_as_its_user() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let rtc = calls_on(&mut t, Some(SERVICE));
    t.clear_log();
    t.event_in(Some(&chat), member("PHONE", &element()));
    let user = [("user_id", chat.user.as_str())];
    let openid = format!("/user/{}/openid/request_token", quote(&chat.user));
    assert!(t.matrix.has("POST", &openid, Some(json!({})), &user));
    let path = path(&chat.room, &chat.user);
    assert!(t.matrix.has("PUT", &path, Some(bots(&chat.user)), &user));
    assert_eq!(rtc.borrow().posts[0].1["room"], json!(chat.room));
    assert_eq!(t.log_lines(), ["wA:p1 call joined"]);
    t.tell_in(&chat, "!leave");
    assert_eq!(rtc.borrow().stopped, 1);
    assert!(
        t.log_lines()
            .contains(&"wA:p1 call left: the chat ended".to_owned())
    );
    assert_eq!(
        delayed(&t).iter().filter(|d| d.ends_with("/send")).count(),
        1
    );
}

#[test]
fn call_of_another_service_is_refused_once() {
    for (service, why) in [
        (None, "no call service is set"),
        (
            Some("https://other.example.org/jwt"),
            "its service https://rtc.example.org/livekit/jwt is not the one set",
        ),
    ] {
        let mut t = T::new();
        let rtc = calls_on(&mut t, service);
        let from = t.matrix.calls().len();
        t.event_in(None, member("PHONE", &element()));
        let mut renewed = element();
        renewed["created_ts"] = json!(t.ts());
        t.event_in(None, member("PHONE", &renewed));
        assert_eq!(requests(&t, from).len(), 1, "{why}");
        assert!(rtc.borrow().posts.is_empty() && rtc.borrow().started.is_empty());
        assert_eq!(t.new_msgs(), [format!("Could not join the call: {why}.")]);
        assert_eq!(t.log_lines(), [format!("error: {} call: {why}", t.room)]);
    }
}

#[test]
fn calls_of_others_and_of_the_bot_are_ignored() {
    let mut t = T::new();
    let rtc = calls_on(&mut t, Some(SERVICE));
    let from = t.matrix.calls().len();
    for sender in ["@x:evil", "@x:evil", BOT] {
        let mut ev = member("PHONE", &element());
        ev["sender"] = json!(sender);
        ev["state_key"] = json!(format!("_{sender}_PHONE_m.call"));
        t.event_in(None, ev);
    }
    assert_eq!(requests(&t, from), []);
    assert!(rtc.borrow().started.is_empty());
    assert_eq!(
        t.log_lines(),
        [format!("{} call of someone else ignored", t.room)]
    );
}

#[test]
fn second_device_of_the_owner_starts_no_second_helper() {
    let (mut t, rtc) = joined_main();
    t.event_in(None, member("LAPTOP", &element()));
    t.event_in(None, member("LAPTOP", &json!({})));
    assert_eq!(rtc.borrow().started.len(), 1);
    assert_eq!(rtc.borrow().stopped, 0);
}

#[test]
fn owner_hangs_up_and_the_bot_leaves() {
    let (mut t, rtc) = joined_main();
    let from = t.matrix.calls().len();
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(rtc.borrow().stopped, 1);
    let sent = delayed(&t);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].ends_with("/send"), "{sent:?}");
    assert_eq!(requests(&t, from).len(), 1);
    assert!(
        t.log_lines()
            .contains(&format!("{} call left: the owner left", t.room))
    );
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn expired_membership_of_the_owner_ends_the_call() {
    let (mut t, rtc) = joined_main();
    let mut stale = element();
    stale["created_ts"] = json!(0);
    stale["expires"] = json!(60_000);
    t.event_in(None, member("PHONE", &stale));
    assert_eq!(rtc.borrow().stopped, 1);
    let left = format!("{} call left: the owner's membership expired", t.room);
    assert!(t.log_lines().contains(&left));
    let (mut t, rtc) = joined_main();
    t.advance(4.0 * 3600.0);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    assert!(t.log_lines().contains(&left));
}

#[test]
fn helper_that_leaves_or_exits_ends_the_call() {
    for (line, why) in [
        (Some(r#"{"event": "left"}"#), "the helper left"),
        (None, "the helper exited"),
    ] {
        let (mut t, rtc) = joined_main();
        match line {
            Some(line) => rtc.borrow_mut().lines.push(line.to_owned()),
            None => rtc.borrow_mut().running = false,
        }
        t.sync();
        assert!(delayed(&t).iter().any(|d| d.ends_with("/send")), "{why}");
        assert!(
            t.log_lines()
                .contains(&format!("{} call left: {why}", t.room)),
            "{:?}",
            t.log_lines()
        );
    }
}

#[test]
fn homeserver_without_delayed_events_is_joined_all_the_same() {
    let mut t = T::new();
    t.matrix.0.borrow_mut().no_delays = true;
    let rtc = calls_on(&mut t, Some(SERVICE));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().started.len(), 1);
    let path = path(&t.room, BOT);
    assert!(t.matrix.has("PUT", &path, Some(bots(BOT)), &[]));
    let from = t.matrix.calls().len();
    t.advance(RESTART_EVERY.as_secs_f64());
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(delayed(&t), Vec::<String>::new());
    assert_eq!(requests(&t, from), [("PUT".to_owned(), path)]);
    assert_eq!(
        t.log_lines()
            .iter()
            .filter(|l| l.contains("no delayed events"))
            .count(),
        1
    );
}

#[test]
fn delayed_leave_is_put_off_on_its_period() {
    let (mut t, _) = joined_main();
    let restarts = |t: &T| {
        delayed(t)
            .iter()
            .filter(|d| d.ends_with("/restart"))
            .count()
    };
    t.sync();
    assert_eq!(restarts(&t), 0);
    let half = RESTART_EVERY.as_secs_f64() / 2.0;
    for want in [0, 1, 1, 2] {
        t.advance(half);
        t.sync();
        assert_eq!(restarts(&t), want);
    }
    assert!(RESTART_EVERY < LEAVE_DELAY / 2);
}

// Hearing and speaking

/// The directory of the first call's helper.
fn dir(rtc: &Rc<RefCell<Rtc>>) -> PathBuf {
    PathBuf::from(rtc.borrow().started[0]["dir"].as_str().expect("a dir"))
}

/// The helper says it heard the owner in the wav `path`, in which whisper
/// hears `transcript`.
fn heard_at(t: &mut T, rtc: &Rc<RefCell<Rtc>>, path: &Path, transcript: &str) {
    *t.transcript.borrow_mut() = transcript.into();
    let line = json!({"event": "heard", "path": path, "ms": 1200});
    rtc.borrow_mut().lines.push(line.to_string());
    t.sync();
}

/// The helper heard the owner say `transcript`, in the wav `<n>.wav` of
/// its directory; the wav.
fn heard(t: &mut T, rtc: &Rc<RefCell<Rtc>>, n: u32, transcript: &str) -> PathBuf {
    let path = dir(rtc).join(format!("{n}.wav"));
    fs::write(&path, b"RIFF").expect("write");
    heard_at(t, rtc, &path, transcript);
    path
}

/// A voice that keeps what it says and in what form, and says it as 3
/// bytes of 1.5 s.
fn voice(t: &mut T) -> Rc<RefCell<Vec<(String, Audio)>>> {
    let said = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&said);
    t.bot.deps_mut().speak = Some(Box::new(move |text, audio| {
        kept.borrow_mut().push((text.to_owned(), audio));
        Ok((b"wav".to_vec(), 1500))
    }));
    said
}

/// What `said` holds, without the forms.
fn texts(said: &[(String, Audio)]) -> Vec<&str> {
    said.iter().map(|(text, _)| text.as_str()).collect()
}

/// The voice messages the bot sent.
fn voice_messages(t: &T) -> usize {
    t.files_sent(None)
        .iter()
        .filter(|b| b.get("org.matrix.msc3245.voice").is_some())
        .count()
}

/// The owner calls in the main chat, where the agent in `wA:p1` is idle
/// after an old answer.
fn in_call() -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = joined_main();
    t.set("wA:p1", "idle");
    t.said("wA:p1", &[("u1", "old answer")], None);
    t.poll();
    t.clear_log();
    (t, rtc)
}

/// The agent says `text` after the old answer, works, and ends.
fn answers(t: &mut T, text: &str) {
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), (text, text)], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
}

/// The agent waits on `question`, else on the permission prompt.
fn asks(t: &mut T, question: Option<Value>) {
    t.set("wA:p1", "working");
    t.poll();
    if question.is_none() {
        t.herdr
            .0
            .borrow_mut()
            .screens
            .insert("wA:p1".into(), PERMISSION.into());
    }
    t.said("wA:p1", &[("u1", "old answer")], question);
    t.set("wA:p1", "blocked");
    t.poll();
}

#[test]
fn heard_owner_prompts_the_attached_agent_and_plays_the_cue() {
    let (mut t, rtc) = in_call();
    let wav = heard(&mut t, &rtc, 1, " run the tests");
    assert_eq!(*t.heard.borrow(), [b"RIFF".to_vec()]);
    assert!(!wav.exists());
    assert_eq!(t.prompts(), [" run the tests"]);
    assert!(!t.bot.state().transcript);
    assert_eq!(t.new_msgs(), ["\u{1F5E3}\u{FE0F}  run the tests"]);
    let notice = t
        .matrix
        .calls()
        .into_iter()
        .rev()
        .find_map(|c| c.2.filter(|b| b.get("formatted_body").is_some()))
        .expect("a notice");
    assert_eq!(notice["msgtype"], "m.notice");
    assert_eq!(
        notice["formatted_body"],
        "\u{1F5E3}\u{FE0F} <em> run the tests</em>"
    );
    assert_eq!(notice.get("m.relates_to"), None);
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
    assert_eq!(
        t.log_lines(),
        [
            format!("{} call heard 14", t.room),
            "wA:p1 call 14".to_owned()
        ]
    );
    let pending = &t.bot.state().pending["wA:p1"];
    assert!(pending.call && !pending.spoken && pending.thread.is_none());
}

#[test]
fn heard_owner_in_an_own_chat_prompts_its_agent() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.set("wB:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let rtc = calls_on(&mut t, Some(SERVICE));
    t.event_in(Some(&chat), member("PHONE", &element()));
    heard(&mut t, &rtc, 1, "Agents.");
    let said = t.in_chat(&chat);
    assert_eq!(
        said[said.len() - 2..],
        [
            "\u{1F5E3}\u{FE0F} Agents. \u{2192} !agents",
            "!agents works in the main chat only."
        ]
    );
    heard(&mut t, &rtc, 2, "check the logs");
    assert_eq!(t.prompts(), ["check the logs"]);
    assert_eq!(
        t.in_chat(&chat).last().expect("a notice"),
        "\u{1F5E3}\u{FE0F} check the logs"
    );
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
    assert!(t.bot.state().pending["wA:p1"].call);
}

#[test]
fn heard_file_outside_the_call_is_refused() {
    let (mut t, rtc) = in_call();
    fs::create_dir_all(t.files()).expect("mkdir");
    let outside = t.files().join("1.wav");
    fs::write(&outside, b"RIFF").expect("write");
    let sneaky = dir(&rtc).join("..").join("1.wav");
    for path in [&outside, &sneaky] {
        heard_at(&mut t, &rtc, path, "run the tests");
    }
    assert!(outside.exists());
    assert!(t.heard.borrow().is_empty() && t.prompts().is_empty());
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    let dir = dir(&rtc);
    assert_eq!(
        t.log_lines(),
        [outside, sneaky].map(|p| format!(
            "error: {} call: {} is not in {}",
            t.room,
            p.display(),
            dir.display()
        ))
    );
}

#[test]
fn heard_noise_is_dropped() {
    let (mut t, rtc) = in_call();
    for (n, noise) in ["", "  ", "(silence)", "[MUSIC] \u{2026} (wind blowing)"]
        .into_iter()
        .enumerate()
    {
        let wav = heard(&mut t, &rtc, u32::try_from(n).expect("small"), noise);
        assert!(!wav.exists());
    }
    assert_eq!(t.heard.borrow().len(), 4);
    assert!(t.prompts().is_empty() && rtc.borrow().sent.is_empty());
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(t.log_lines(), Vec::<String>::new());
}

#[test]
fn call_without_a_transcriber_is_not_heard_and_says_so_once() {
    let (mut t, rtc) = in_call();
    t.bot.deps_mut().transcribe = None;
    let wavs = [1, 2].map(|n| heard(&mut t, &rtc, n, "run the tests"));
    assert!(wavs.iter().all(|w| !w.exists()));
    assert!(t.prompts().is_empty());
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(
        t.log_lines(),
        [format!(
            "{} call: no transcriber; nothing said in it is heard",
            t.room
        )]
    );
}

#[test]
fn answer_to_the_call_is_posted_then_said_in_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, "All tests **pass**.");
    assert_eq!(t.last_msg(), "All tests pass.");
    assert_eq!(voice_messages(&t), 0);
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Wav)]);
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"say": wav})]
    );
    assert_eq!(fs::read(&wav).expect("the wav"), b"wav");
    t.clear_log();
    let line = json!({"event": "said", "path": wav}).to_string();
    rtc.borrow_mut().lines.extend([
        line,
        r#"{"event":"idle"}"#.into(),
        r#"{"event":"barge_in"}"#.into(),
    ]);
    t.sync();
    assert!(!wav.exists());
    assert_eq!(
        t.log_lines(),
        [
            format!("{} call said 15", t.room),
            format!("{} call barge-in", t.room)
        ]
    );
}

const SENTENCES: &str =
    "First, the build is green. Then the tests pass too!\nAll done here: ready to ship.";

#[test]
fn answer_is_said_a_sentence_at_a_time() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, SENTENCES);
    assert_eq!(
        texts(&said.borrow()),
        [
            "First, the build is green.",
            "Then the tests pass too!",
            "All done here. Ready to ship."
        ]
    );
    let wavs = [1, 2, 3].map(|n| dir(&rtc).join(format!("say-{n}.wav")));
    let mut sent = vec![json!({"cue": "working"})];
    sent.extend(wavs.iter().map(|wav| json!({"say": wav})));
    assert_eq!(rtc.borrow().sent, sent);
    t.clear_log();
    for wav in &wavs {
        let line = json!({"event": "said", "path": wav}).to_string();
        rtc.borrow_mut().lines.push(line);
    }
    t.sync();
    assert!(wavs.iter().all(|wav| !wav.exists()));
    assert_eq!(
        t.log_lines(),
        [26, 24, 29].map(|n| format!("{} call said {n}", t.room))
    );
}

#[test]
fn barge_in_after_the_first_sentence_drops_the_rest() {
    let (mut t, rtc) = in_call();
    let said = Rc::new(RefCell::new(0));
    let (count, lines) = (Rc::clone(&said), Rc::clone(&rtc));
    t.bot.deps_mut().speak = Some(Box::new(move |_, _| {
        *count.borrow_mut() += 1;
        // The owner speaks while the bot makes the first sentence, over
        // something else, and while it makes the second, over the first
        if *count.borrow() <= 2 {
            let line = r#"{"event":"barge_in"}"#.to_owned();
            lines.borrow_mut().lines.push(line);
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, SENTENCES);
    assert_eq!(*said.borrow(), 2);
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"say": wav})]
    );
    t.clear_log();
    t.sync();
    assert_eq!(
        t.log_lines(),
        [
            format!("{} call barge-in", t.room),
            format!("{} call barge-in", t.room)
        ]
    );
}

#[test]
fn failed_sentence_drops_the_rest() {
    let (mut t, rtc) = in_call();
    let said = Rc::new(RefCell::new(0));
    let count = Rc::clone(&said);
    t.bot.deps_mut().speak = Some(Box::new(move |_, _| {
        *count.borrow_mut() += 1;
        if *count.borrow() == 2 {
            return Err(Error::Tool("the voice server timed out".into()));
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, SENTENCES);
    assert_eq!(*said.borrow(), 2);
    assert_eq!(rtc.borrow().sent.len(), 2);
    let error = format!("error: {} call say: the voice server timed out", t.room);
    assert!(t.log_lines().contains(&error), "{:?}", t.log_lines());
}

#[test]
fn file_the_bot_did_not_give_is_not_removed_when_said() {
    let (mut t, rtc) = in_call();
    let other = dir(&rtc).join("1.wav");
    fs::write(&other, b"RIFF").expect("write");
    let line = json!({"event": "said", "path": other}).to_string();
    rtc.borrow_mut().lines.push(line);
    t.sync();
    assert!(other.exists());
}

#[test]
fn speak_off_still_speaks_in_the_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!speak off");
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, "All tests pass.");
    assert_eq!(t.last_msg(), "All tests pass.");
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Wav)]);
    assert_eq!(voice_messages(&t), 0);
    assert_eq!(rtc.borrow().sent.len(), 2);
}

#[test]
fn speak_on_or_voice_says_a_call_turn_in_the_call() {
    for mode in ["on", "voice"] {
        let (mut t, rtc) = in_call();
        let said = voice(&mut t);
        t.tell(&format!("!speak {mode}"));
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, "All tests pass.");
        assert_eq!(said.borrow().len(), 1, "{mode}");
        assert_eq!(voice_messages(&t), 0, "{mode}");
        assert_eq!(rtc.borrow().sent.len(), 2, "{mode}");
    }
}

#[test]
fn typed_prompt_in_a_call_is_not_said_in_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("run the tests");
    answers(&mut t, "All tests pass.");
    assert!(said.borrow().is_empty());
    assert!(rtc.borrow().sent.is_empty());
}

#[test]
fn call_without_a_voice_gets_text_and_says_so_once() {
    let (mut t, rtc) = in_call();
    for (n, answer) in [(1, "All tests pass."), (2, "All pass again.")] {
        heard(&mut t, &rtc, n, "run the tests");
        answers(&mut t, answer);
        assert_eq!(t.last_msg(), answer);
    }
    assert_eq!(rtc.borrow().sent, vec![json!({"cue": "working"}); 2]);
    let once = format!("{} call: no voice; answers come as text only", t.room);
    assert_eq!(t.log_lines().iter().filter(|l| **l == once).count(), 1);
}

#[test]
fn turn_that_outlives_its_call_follows_speak() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!speak voice");
    heard(&mut t, &rtc, 1, "run the tests");
    let dir = dir(&rtc);
    t.event_in(None, member("PHONE", &json!({})));
    assert!(!dir.exists());
    answers(&mut t, "All tests pass.");
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Ogg)]);
    assert_eq!(voice_messages(&t), 1);
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
}

#[test]
fn question_is_read_out_and_answered_by_a_spoken_number_or_label() {
    for (spoken, echo) in [
        ("Two.", "\u{1F5E3}\u{FE0F} Two. \u{2192} 2"),
        ("pear!", "\u{1F5E3}\u{FE0F} pear!"),
    ] {
        let (mut t, rtc) = in_call();
        let said = voice(&mut t);
        heard(&mut t, &rtc, 1, "pick a fruit");
        asks(&mut t, Some(fruit()));
        assert_eq!(
            texts(&said.borrow()),
            ["Pick a fruit? One. Apple. Two. Pear."]
        );
        heard(&mut t, &rtc, 2, spoken);
        assert_eq!(t.last_msg(), echo);
        assert_eq!(
            t.herdr.did("send-keys"),
            [c(&["agent", "send-keys", "wA:p1", "2"])],
            "{spoken}"
        );
        assert_eq!(rtc.borrow().sent.last(), Some(&json!({"cue": "working"})));
    }
}

#[test]
fn permission_prompt_is_read_out_and_refuses_a_spoken_answer() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "clean the build");
    asks(&mut t, None);
    assert_eq!(
        texts(&said.borrow()),
        ["Do you want to proceed? Answer in the chat."]
    );
    let before = t.herdr.calls().len();
    for (n, spoken) in [(2, "Yes."), (3, "1"), (4, "go ahead and delete it")] {
        heard(&mut t, &rtc, n, spoken);
        assert_eq!(
            t.new_msgs()[t.new_msgs().len() - 1],
            "Not sent: answer the permission prompt in the chat, not by voice."
        );
        assert_eq!(
            said.borrow().last().expect("refused").0,
            "Not by voice. Answer in the chat."
        );
    }
    assert!(
        t.herdr.calls()[before..]
            .iter()
            .all(|call| !matches!(call[1].as_str(), "send-keys" | "send-text" | "prompt")),
        "{:?}",
        t.herdr.calls()
    );
    t.tell("1");
    assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "1"]));
}

#[test]
fn voice_message_during_a_call_still_answers_a_permission_prompt() {
    let (mut t, rtc) = in_call();
    heard(&mut t, &rtc, 1, "clean the build");
    asks(&mut t, None);
    t.speak("Yes.");
    assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "y"]));
}

#[test]
fn hang_up_removes_the_files_of_the_call() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, "All tests pass.");
    let dir = dir(&rtc);
    assert!(dir.join("say-1.wav").exists());
    t.event_in(None, member("PHONE", &json!({})));
    assert!(!dir.exists());
}

#[test]
fn heard_prompt_is_marked_spoken_even_while_speak_is_off() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, " run the tests");
    assert_eq!(t.herdr.raw_prompts(), ["[Matrix] [spoken]  run the tests"]);
}
