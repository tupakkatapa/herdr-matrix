//! Calls the owner starts in a chat: the bot joins and leaves them, hears
//! the owner in them, and speaks the answers.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::fakes::{
    BOT, Call, FakeMatrix, OWNER, PERMISSION, T, answers, c, fruit, last_msgtype, ready, voices,
};
use herdr_matrix::Error;
use herdr_matrix::bot::{DEVICE, LEAVE_DELAY, RESTART_EVERY, state_key};
use herdr_matrix::helper::{Calls, Helper};
use herdr_matrix::matrix::{CALL_EXPIRES, CALL_MEMBER, quote};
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
    /// True for a helper that takes no input
    deaf: bool,
    /// True for a helper that says at once that it played each file
    plays: bool,
}

struct FakeHelper(Rc<RefCell<Rtc>>);

impl Helper for FakeHelper {
    fn lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.0.borrow_mut().lines)
    }

    fn running(&mut self) -> bool {
        self.0.borrow().running
    }

    fn send(&mut self, line: &Value) -> std::io::Result<()> {
        let mut rtc = self.0.borrow_mut();
        if rtc.deaf {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "broken pipe",
            ));
        }
        rtc.sent.push(line.clone());
        if let Some(wav) = line.get("say").filter(|_| rtc.plays) {
            rtc.lines
                .push(json!({"event": "said", "path": wav}).to_string());
        }
        Ok(())
    }

    fn stop(&mut self) {
        let mut rtc = self.0.borrow_mut();
        rtc.stopped += 1;
        rtc.running = false;
    }
}

/// Calls on, with the service `service`.
fn calls_on(t: &mut T, service: &str) -> Rc<RefCell<Rtc>> {
    let rtc: Rc<RefCell<Rtc>> = Rc::default();
    let (posts, starts) = (rtc.clone(), rtc.clone());
    t.bot.deps_mut().calls = Some(Calls {
        service: service.to_owned(),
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
    let rtc = calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().started.len(), 1);
    assert_eq!(
        t.new_msgs(),
        ["Joined the call: I hear you; answers come as text only."]
    );
    t.start = t.matrix.sent().len();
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
    let rtc = calls_on(&mut t, SERVICE);
    t.sync();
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
            (
                "PUT".to_owned(),
                format!("/rooms/{}/send/m.room.message/2", quote(&t.room))
            ),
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
    assert_eq!(
        t.new_msgs(),
        ["Joined the call: I hear you; answers come as text only."]
    );
}

#[test]
fn owner_call_in_an_own_chat_is_joined_as_its_user() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let rtc = calls_on(&mut t, SERVICE);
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
    let mut t = T::new();
    let rtc = calls_on(&mut t, "https://other.example.org/jwt");
    t.sync();
    let from = t.matrix.calls().len();
    t.event_in(None, member("PHONE", &element()));
    let mut renewed = element();
    renewed["created_ts"] = json!(t.ts());
    t.event_in(None, member("PHONE", &renewed));
    let why = "its service https://rtc.example.org/livekit/jwt is not call.serviceUrl";
    assert_eq!(requests(&t, from).len(), 1);
    assert!(rtc.borrow().posts.is_empty() && rtc.borrow().started.is_empty());
    assert_eq!(t.new_msgs(), [format!("Could not join the call: {why}")]);
    assert_eq!(t.log_lines(), [format!("error: {why}")]);
}

#[test]
fn calls_of_others_and_of_the_bot_are_ignored() {
    let mut t = T::new();
    let rtc = calls_on(&mut t, SERVICE);
    t.sync();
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
        assert_eq!(
            t.new_msgs(),
            ["I left the call: my audio connection ended. Hang up and call again."]
        );
        assert_eq!(last_msgtype(&t), "m.text");
    }
}

#[test]
fn anyone_in_the_call_beside_the_owner_ends_it() {
    let (mut t, rtc) = joined_main();
    for count in [0, 1] {
        let line = json!({"event": "participants", "count": count}).to_string();
        rtc.borrow_mut().lines.push(line);
        t.sync();
        assert_eq!(rtc.borrow().stopped, 0, "{count}");
    }
    let line = json!({"event": "participants", "count": 2}).to_string();
    rtc.borrow_mut().lines.push(line);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    let why = "someone else is in the call";
    assert!(
        t.log_lines()
            .contains(&format!("{} call left: {why}", t.room))
    );
    assert_eq!(
        t.new_msgs(),
        [
            "I left the call: another participant joined (a second device of yours counts). \
             Hang up and call again."
        ]
    );
    let mut renewed = element();
    renewed["created_ts"] = json!(t.ts());
    t.event_in(None, member("PHONE", &renewed));
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 1);
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().started.len(), 2);
}

#[test]
fn bot_says_why_it_leaves_in_the_call_before_it_quits() {
    let (mut t, rtc) = joined_main();
    let said = voice(&mut t);
    rtc.borrow_mut().plays = true;
    let line = json!({"event": "participants", "count": 2}).to_string();
    rtc.borrow_mut().lines.push(line);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        [
            "I left the call. Another participant joined (a second device of yours counts). \
          Hang up and call again."
        ]
    );
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(rtc.borrow().sent, [json!({"say": wav})]);
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn heard_in_a_batch_with_someone_else_is_not_acted_on() {
    let (mut t, rtc) = in_call();
    let wav = dir(&rtc).join("1.wav");
    fs::write(&wav, b"RIFF").expect("write");
    *t.transcript.borrow_mut() = "run the tests".into();
    let lines = [
        json!({"event": "heard", "path": wav, "ms": 1200}).to_string(),
        json!({"event": "participants", "count": 2}).to_string(),
    ];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    assert!(t.heard.borrow().is_empty() && t.prompts().is_empty());
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn bot_alone_in_the_call_for_2_minutes_leaves_it() {
    let (mut t, rtc) = joined_main();
    let count = |rtc: &Rc<RefCell<Rtc>>, n: u32| {
        let line = json!({"event": "participants", "count": n}).to_string();
        rtc.borrow_mut().lines.push(line);
    };
    count(&rtc, 0);
    t.sync();
    t.advance(100.0);
    count(&rtc, 1);
    t.sync();
    t.advance(100.0);
    count(&rtc, 0);
    t.sync();
    t.advance(119.0);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 0);
    t.advance(1.0);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    let left = format!("{} call left: no one else is in the call", t.room);
    assert!(t.log_lines().contains(&left), "{:?}", t.log_lines());
    assert_eq!(
        t.new_msgs(),
        ["I left the call: you were not in it for 2 minutes. Call again to talk."]
    );
}

#[test]
fn bot_that_leaves_for_the_owner_or_the_chat_says_nothing() {
    let (mut t, _) = joined_main();
    t.advance(4.0 * 3600.0);
    t.sync();
    let mut chat = T::new();
    chat.set("wA:p1", "idle");
    let own = chat.spawn("wA:p1", "repo-wA");
    calls_on(&mut chat, SERVICE);
    chat.event_in(Some(&own), member("PHONE", &element()));
    chat.tell_in(&own, "!leave");
    assert!(t.new_msgs().is_empty());
    let sent = chat.matrix.sent();
    assert!(!sent.iter().any(|m| m.starts_with("I left the call")));
}

/// Calls on, with a service that cannot be reached `failures` times.
fn flaky_service(t: &mut T, failures: usize) -> Rc<RefCell<Rtc>> {
    let rtc = calls_on(t, SERVICE);
    let left = Rc::new(RefCell::new(failures));
    let posts = Rc::clone(&rtc);
    t.bot.deps_mut().calls.as_mut().expect("calls").post = Box::new(move |url, body| {
        posts
            .borrow_mut()
            .posts
            .push((url.to_owned(), body.clone()));
        if *left.borrow() > 0 {
            *left.borrow_mut() -= 1;
            return Err(Error::Tool(format!("cannot reach {url}: timed out")));
        }
        Ok(json!({"url": "wss://sfu.example.org", "jwt": "J"}))
    });
    rtc
}

#[test]
fn join_that_fails_for_a_passing_reason_is_tried_again_later() {
    let mut t = T::new();
    let rtc = flaky_service(&mut t, 2);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(rtc.borrow().posts.len(), 1);
    for (wait, posts) in [(1.0, 1), (2.0, 2), (5.0, 2), (1.0, 3)] {
        t.advance(wait);
        t.sync();
        assert_eq!(rtc.borrow().posts.len(), posts);
    }
    assert_eq!(rtc.borrow().started.len(), 1);
    assert_eq!(
        t.new_msgs(),
        [
            format!(
                "Could not join the call yet: cannot reach {SERVICE}/sfu/get: timed out. \
                 I try again while you are in the call."
            ),
            "Joined the call: I hear you; answers come as text only.".to_owned()
        ]
    );
    let notices = t.matrix.calls();
    let first = notices.iter().find_map(|c| {
        c.2.as_ref().filter(|b| {
            b["body"]
                .as_str()
                .is_some_and(|s| s.starts_with("Could not"))
        })
    });
    assert_eq!(first.expect("the notice")["msgtype"], "m.text");
    let error = format!(
        "error: {} call: cannot reach {SERVICE}/sfu/get: timed out",
        t.room
    );
    let lines = t.log_lines();
    assert_eq!(
        lines.iter().filter(|l| **l == error).count(),
        1,
        "{lines:?}"
    );
    assert!(lines.contains(&format!("{} call joined", t.room)));
}

#[test]
fn join_that_waits_ends_with_the_owner_membership() {
    let mut t = T::new();
    let rtc = flaky_service(&mut t, 1);
    t.event_in(None, member("PHONE", &element()));
    t.event_in(None, member("PHONE", &json!({})));
    t.advance(60.0);
    t.sync();
    assert_eq!(rtc.borrow().posts.len(), 1);
    assert!(rtc.borrow().started.is_empty());
}

#[test]
fn helper_line_the_bot_cannot_act_on_is_logged_and_the_call_goes_on() {
    for (line, log) in [
        ("not json", Some("call helper: not json")),
        (
            r#"{"event":"error","message":"join the room: timed out"}"#,
            Some(r#"call helper: {"event":"error","message":"join the room: timed out"}"#),
        ),
        (
            r#"{"event":"what"}"#,
            Some(r#"call helper: {"event":"what"}"#),
        ),
        (r#"{"event":"said"}"#, None),
        (
            r#"{"event":"participants"}"#,
            Some(r#"call helper: {"event":"participants"}"#),
        ),
    ] {
        let (mut t, rtc) = joined_main();
        t.clear_log();
        rtc.borrow_mut().lines.push(line.to_owned());
        t.sync();
        let want: Vec<String> = log.map(|l| format!("{} {l}", t.room)).into_iter().collect();
        assert_eq!(t.log_lines(), want, "{line}");
        assert_eq!(rtc.borrow().stopped, 0, "{line}");
        assert!(t.new_msgs().is_empty(), "{line}");
    }
    let (mut t, rtc) = joined_main();
    t.clear_log();
    rtc.borrow_mut()
        .lines
        .push(r#"{"event":"heard"}"#.to_owned());
    t.sync();
    let refused = format!(
        "error: {} call:  is not a file in {}",
        t.room,
        dir(&rtc).display()
    );
    assert_eq!(t.log_lines(), [refused]);
    assert!(t.heard.borrow().is_empty());
}

#[test]
fn helper_lines_after_the_call_ended_are_not_read() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("All tests pass.", "All tests pass.")]);
    let wav = dir(&rtc).join("say-1.wav");
    t.event_in(None, member("PHONE", &json!({})));
    t.clear_log();
    let said = json!({"event": "said", "path": wav}).to_string();
    rtc.borrow_mut().lines.push(said);
    rtc.borrow_mut()
        .lines
        .push(r#"{"event":"left"}"#.to_owned());
    t.sync();
    assert!(t.log_lines().is_empty(), "{:?}", t.log_lines());
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn homeserver_without_delayed_events_is_joined_all_the_same() {
    let mut t = T::new();
    t.matrix.0.borrow_mut().no_delays = true;
    let rtc = calls_on(&mut t, SERVICE);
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

/// How many delayed leaves the bot put off.
fn restarts(matrix: &FakeMatrix) -> usize {
    matrix
        .calls()
        .iter()
        .filter(|c| c.1.starts_with(DELAYED) && c.1.ends_with("/restart"))
        .count()
}

/// The id of the delayed leave the bot last put off.
fn delay_id(t: &T) -> String {
    let last = delayed(t)
        .into_iter()
        .rev()
        .find(|d| d.ends_with("/restart"));
    let last = last.expect("a restart");
    last.trim_end_matches("/restart").to_owned()
}

#[test]
fn leave_is_put_off_before_hearing_and_before_each_sentence() {
    let (mut t, rtc) = joined_main();
    ready(&mut t);
    let (matrix, clock) = (t.matrix.clone(), t.clock.clone());
    let at_whisper = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&at_whisper);
    t.bot.deps_mut().transcribe = Some(Box::new(move |_| {
        kept.borrow_mut().push(restarts(&matrix));
        clock.set(clock.get() + 25.0);
        Ok("run the tests".into())
    }));
    let (matrix, clock) = (t.matrix.clone(), t.clock.clone());
    let at_speak = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&at_speak);
    t.bot.deps_mut().speak = Some(Box::new(move |_, _| {
        kept.borrow_mut().push(restarts(&matrix));
        clock.set(clock.get() + 25.0);
        Ok((b"wav".to_vec(), 1500))
    }));
    t.advance(RESTART_EVERY.as_secs_f64() - 1.0);
    heard(&mut t, &rtc, 1, "run the tests");
    assert_eq!(*at_whisper.borrow(), [1]);
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    let at_speak = at_speak.borrow();
    assert_eq!(at_speak.len(), 3);
    assert!(at_speak[0] > 1, "{at_speak:?}");
    assert_eq!(
        [at_speak[1] - at_speak[0], at_speak[2] - at_speak[1]],
        [1, 1]
    );
}

#[test]
fn lost_membership_is_put_back_with_a_new_delayed_leave() {
    let (mut t, rtc) = joined_main();
    t.advance(RESTART_EVERY.as_secs_f64());
    t.sync();
    let lost = delay_id(&t);
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse = vec![format!("{DELAYED}{lost}")];
        m.refuse_status = Some(404);
    }
    let from = t.matrix.calls().len();
    t.clear_log();
    t.advance(RESTART_EVERY.as_secs_f64());
    t.sync();
    let path = path(&t.room, BOT);
    let delay = LEAVE_DELAY.as_millis().to_string();
    let after: Vec<Call> = t.matrix.calls()[from..].to_vec();
    let leave = after.iter().position(|c| {
        c.1 == path && c.3 == [("org.matrix.msc4140.delay".to_owned(), delay.clone())]
    });
    let member = after
        .iter()
        .position(|c| c.1 == path && c.2 == Some(bots(BOT)));
    assert!(leave.is_some() && leave < member, "{after:?}");
    assert_eq!(rtc.borrow().stopped, 0);
    assert_eq!(
        t.log_lines(),
        [format!(
            "{} call: the membership was lost; put back",
            t.room
        )]
    );
    t.advance(RESTART_EVERY.as_secs_f64());
    t.sync();
    assert_ne!(delay_id(&t), lost);
}

#[test]
fn lost_membership_that_cannot_be_put_back_ends_the_call() {
    let (mut t, rtc) = joined_main();
    t.advance(RESTART_EVERY.as_secs_f64());
    t.sync();
    let lost = delay_id(&t);
    {
        let mut m = t.matrix.0.borrow_mut();
        m.refuse = vec![format!("{DELAYED}{lost}"), CALL_MEMBER.to_owned()];
        m.refuse_status = Some(404);
    }
    t.advance(RESTART_EVERY.as_secs_f64());
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    let left = format!("{} call left: the membership was lost", t.room);
    assert!(t.log_lines().contains(&left), "{:?}", t.log_lines());
    assert_eq!(
        t.new_msgs(),
        ["I left the call: the homeserver ended my membership of it. Hang up and call again."]
    );
}

#[test]
fn leave_is_put_off_while_the_homeserver_does_not_sync() {
    let (mut t, _) = joined_main();
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into()];
    t.advance(RESTART_EVERY.as_secs_f64());
    assert!(t.bot.sync().is_err());
    assert_eq!(restarts(&t.matrix), 1);
}

/// The memberships of the bot in `room` that the homeserver keeps: like
/// Synapse, it keeps no state event whose content equals the one before.
fn kept(t: &T, room: &str) -> Vec<Value> {
    let path = path(room, BOT);
    let mut kept: Vec<Value> = Vec::new();
    for (method, at, body, query) in t.matrix.calls() {
        if let Some(body) = body.filter(|_| method == "PUT" && at == path && query.is_empty())
            && kept.last() != Some(&body)
        {
            kept.push(body);
        }
    }
    kept
}

#[test]
fn membership_is_renewed_before_it_expires() {
    let (mut t, _) = joined_main();
    let (room, joined) = (t.room.clone(), t.ts());
    assert_eq!(kept(&t, &room), [bots(BOT)]);
    t.advance(12_000.0);
    t.sync();
    assert_eq!(kept(&t, &room).len(), 1);
    t.advance(1_000.0);
    t.sync();
    let mut renewed = bots(BOT);
    renewed["created_ts"] = json!(joined);
    renewed["expires"] = json!(13_000_000 + CALL_EXPIRES.as_millis());
    assert_eq!(kept(&t, &room), [bots(BOT), renewed]);
}

/// A state event of `sender` in a call, now.
fn stated(t: &T, sender: &str, key: &str, content: &Value) -> Value {
    json!({"type": CALL_MEMBER, "sender": sender, "state_key": key, "content": content,
        "origin_server_ts": t.ts()})
}

/// The bot starts again, calls on, while the state of `room` holds
/// `state`.
fn restart(t: &mut T, room: &str, state: Vec<Value>) -> Rc<RefCell<Rtc>> {
    t.matrix.0.borrow_mut().state.insert(room.to_owned(), state);
    t.bot = t.make();
    calls_on(t, SERVICE)
}

/// The requests for the state of `room` from `from` on, with their query.
fn state_reads(t: &T, room: &str, from: usize) -> Vec<Vec<(String, String)>> {
    let path = format!("/rooms/{}/state", quote(room));
    t.matrix.calls()[from..]
        .iter()
        .filter(|c| c.0 == "GET" && c.1 == path)
        .map(|c| c.3.clone())
        .collect()
}

#[test]
fn restart_in_a_call_joins_it_again() {
    let (mut t, _) = joined_main();
    let room = t.room.clone();
    let owner = format!("_{OWNER}_PHONE_m.call");
    let state = vec![
        stated(&t, OWNER, &owner, &element()),
        stated(&t, BOT, &state_key(BOT, DEVICE), &bots(BOT)),
    ];
    let from = t.matrix.calls().len();
    let rtc = restart(&mut t, &room, state);
    t.sync();
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 1);
    assert_eq!(state_reads(&t, &room, from), [vec![]]);
    let path = path(&room, BOT);
    let cleared = t.matrix.calls()[from..]
        .iter()
        .any(|c| c.1 == path && c.2 == Some(json!({})) && c.3.is_empty());
    assert!(!cleared);
}

#[test]
fn restart_in_a_call_of_an_own_chat_joins_it_again_as_its_user() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let owner = format!("_{OWNER}_PHONE_m.call");
    let state = vec![stated(&t, OWNER, &owner, &element())];
    let from = t.matrix.calls().len();
    let rtc = restart(&mut t, &chat.room, state);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 1);
    let user = vec![("user_id".to_owned(), chat.user.clone())];
    assert_eq!(state_reads(&t, &chat.room, from), [user]);
}

#[test]
fn restart_clears_the_bots_membership_of_a_call_that_ended() {
    let (mut t, _) = joined_main();
    let room = t.room.clone();
    let owner = format!("_{OWNER}_PHONE_m.call");
    let state = vec![
        stated(&t, OWNER, &owner, &json!({})),
        stated(&t, BOT, &state_key(BOT, DEVICE), &bots(BOT)),
    ];
    let rtc = restart(&mut t, &room, state);
    let from = t.matrix.calls().len();
    t.clear_log();
    t.sync();
    assert!(rtc.borrow().started.is_empty());
    assert_eq!(
        requests(&t, from),
        [
            ("GET".to_owned(), "/account/whoami".to_owned()),
            ("GET".to_owned(), format!("/rooms/{}/state", quote(&room))),
            ("PUT".to_owned(), path(&room, BOT))
        ]
    );
    assert!(t.matrix.has("PUT", &path(&room, BOT), Some(json!({})), &[]));
    assert_eq!(
        t.log_lines(),
        [format!(
            "{room} call: the bot's membership of an earlier run ended"
        )]
    );
}

/// The delayed leave of an earlier run ends the membership that the bot
/// put after a fast restart.
#[test]
fn own_membership_that_ends_while_in_the_call_is_put_back() {
    let (mut t, rtc) = joined_main();
    let (room, key) = (t.room.clone(), state_key(BOT, DEVICE));
    let from = t.matrix.calls().len();
    t.clear_log();
    let ended = stated(&t, BOT, &key, &json!({}));
    t.event_in(None, ended);
    let path = path(&room, BOT);
    assert_eq!(requests(&t, from), [("PUT".to_owned(), path.clone())]);
    assert!(t.matrix.has("PUT", &path, Some(bots(BOT)), &[]));
    assert_eq!(rtc.borrow().stopped, 0);
    assert_eq!(
        t.log_lines(),
        [format!("{room} call: the membership was lost; put back")]
    );
    let from = t.matrix.calls().len();
    let put = stated(&t, BOT, &key, &bots(BOT));
    t.event_in(None, put);
    assert_eq!(requests(&t, from), []);
}

#[test]
fn start_removes_the_files_of_earlier_calls() {
    let mut t = T::new();
    let wav = t
        .files()
        .join("calls")
        .join("0123456789abcdef")
        .join("1.wav");
    fs::create_dir_all(wav.parent().expect("a dir")).expect("mkdir");
    fs::write(&wav, b"RIFF").expect("write");
    t.bot = t.make();
    t.bot.tick().expect("tick");
    assert!(!t.files().join("calls").exists());
    assert!(t.files().exists());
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

/// The owner calls in the main chat, where the agent in `wA:p1` is idle
/// after an old answer.
fn in_call() -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = joined_main();
    ready(&mut t);
    t.clear_log();
    (t, rtc)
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
    let rtc = calls_on(&mut t, SERVICE);
    t.event_in(Some(&chat), member("PHONE", &element()));
    heard(&mut t, &rtc, 1, "Agents.");
    let said = t.in_chat(&chat);
    assert_eq!(
        said[said.len() - 2..],
        [
            "\u{1F5E3}\u{FE0F} Agents. \u{2192} !agents",
            "Agents:\n\n  1. repo-wA  idle  (own chat)\n  2. repo-wB  idle\n\nAway off · transcript off"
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
            "error: {} call: {} is not a file in {}",
            t.room,
            p.display(),
            dir.display()
        ))
    );
}

#[test]
fn heard_link_or_folder_in_the_call_is_refused() {
    let (mut t, rtc) = in_call();
    fs::create_dir_all(t.files()).expect("mkdir");
    let secret = t.files().join("secret");
    fs::write(&secret, b"RIFF secret").expect("write");
    let link = dir(&rtc).join("1.wav");
    std::os::unix::fs::symlink(&secret, &link).expect("link");
    let folder = dir(&rtc).join("2.wav");
    fs::create_dir(&folder).expect("mkdir");
    for path in [&link, &folder] {
        heard_at(&mut t, &rtc, path, "run the tests");
    }
    assert!(t.heard.borrow().is_empty() && t.prompts().is_empty());
    assert!(secret.exists());
    assert_eq!(
        t.log_lines(),
        [&link, &folder].map(|p| format!(
            "error: {} call: {} is not a file in {}",
            t.room,
            p.display(),
            dir(&rtc).display()
        ))
    );
}

#[test]
fn answer_is_not_written_through_a_link_in_the_call() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    fs::create_dir_all(t.files()).expect("mkdir");
    let target = t.files().join("target");
    fs::write(&target, b"kept").expect("write");
    std::os::unix::fs::symlink(&target, dir(&rtc).join("say-1.wav")).expect("link");
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("All tests pass.", "All tests pass.")]);
    assert_eq!(fs::read(&target).expect("the target"), b"kept");
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l.starts_with(&format!("error: {} call say: ", t.room))),
        "{:?}",
        t.log_lines()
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
    answers(&mut t, &[("All tests **pass**.", "All tests **pass**.")]);
    assert_eq!(t.last_msg(), "All tests pass.");
    assert_eq!(voices(&t, None).len(), 0);
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Wav)]);
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"say": wav})]
    );
    assert_eq!(fs::read(&wav).expect("the wav"), b"wav");
    t.clear_log();
    let line = json!({"event": "said", "path": wav}).to_string();
    rtc.borrow_mut()
        .lines
        .extend([line, r#"{"event":"barge_in"}"#.into()]);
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
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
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
fn barge_in_drops_the_sentences_not_yet_sent() {
    // The owner speaks while the bot makes the first sentence, or the
    // second
    for at in [1, 2] {
        let (mut t, rtc) = in_call();
        let said = Rc::new(RefCell::new(0));
        let (count, lines) = (Rc::clone(&said), Rc::clone(&rtc));
        t.bot.deps_mut().speak = Some(Box::new(move |_, _| {
            *count.borrow_mut() += 1;
            if *count.borrow() == at {
                let line = r#"{"event":"barge_in"}"#.to_owned();
                lines.borrow_mut().lines.push(line);
            }
            Ok((b"wav".to_vec(), 1500))
        }));
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, &[(SENTENCES, SENTENCES)]);
        assert_eq!(*said.borrow(), at, "{at}");
        let mut sent = vec![json!({"cue": "working"})];
        sent.extend((1..at).map(|n| json!({"say": dir(&rtc).join(format!("say-{n}.wav"))})));
        assert_eq!(rtc.borrow().sent, sent, "{at}");
        t.clear_log();
        t.sync();
        assert_eq!(t.log_lines(), [format!("{} call barge-in", t.room)]);
    }
}

#[test]
fn barge_in_removes_what_was_to_be_said() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    let wavs = [1, 2, 3].map(|n| dir(&rtc).join(format!("say-{n}.wav")));
    assert!(wavs.iter().all(|wav| wav.exists()));
    let said = json!({"event": "said", "path": wavs[0]}).to_string();
    let lines = [said, r#"{"event":"barge_in"}"#.to_owned()];
    rtc.borrow_mut().lines.extend(lines);
    t.clear_log();
    t.sync();
    assert!(wavs.iter().all(|wav| !wav.exists()));
    let late = json!({"event": "said", "path": wavs[1]}).to_string();
    rtc.borrow_mut().lines.push(late);
    t.sync();
    assert_eq!(
        t.log_lines(),
        [
            format!("{} call said 26", t.room),
            format!("{} call barge-in", t.room)
        ]
    );
}

#[test]
fn helper_that_takes_no_input_is_logged_once() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    rtc.borrow_mut().deaf = true;
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    heard(&mut t, &rtc, 2, "run them again");
    let error = format!(
        "error: {} call: the helper takes no input: broken pipe",
        t.room
    );
    let lines = t.log_lines();
    assert_eq!(
        lines.iter().filter(|l| **l == error).count(),
        1,
        "{lines:?}"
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
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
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
    answers(&mut t, &[("All tests pass.", "All tests pass.")]);
    assert_eq!(t.last_msg(), "All tests pass.");
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Wav)]);
    assert_eq!(voices(&t, None).len(), 0);
    assert_eq!(rtc.borrow().sent.len(), 2);
}

#[test]
fn speak_on_or_voice_says_a_call_turn_in_the_call() {
    for mode in ["on", "voice"] {
        let (mut t, rtc) = in_call();
        let said = voice(&mut t);
        t.tell(&format!("!speak {mode}"));
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, &[("All tests pass.", "All tests pass.")]);
        assert_eq!(said.borrow().len(), 1, "{mode}");
        assert_eq!(voices(&t, None).len(), 0, "{mode}");
        assert_eq!(rtc.borrow().sent.len(), 2, "{mode}");
    }
}

#[test]
fn typed_prompt_in_a_call_is_not_said_in_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("run the tests");
    answers(&mut t, &[("All tests pass.", "All tests pass.")]);
    assert!(said.borrow().is_empty());
    assert!(rtc.borrow().sent.is_empty());
}

#[test]
fn call_without_a_voice_gets_text_and_says_so_once() {
    let (mut t, rtc) = in_call();
    for (n, answer) in [(1, "All tests pass."), (2, "All pass again.")] {
        heard(&mut t, &rtc, n, "run the tests");
        answers(&mut t, &[(answer, answer)]);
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
    answers(&mut t, &[("All tests pass.", "All tests pass.")]);
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Ogg)]);
    assert_eq!(voices(&t, None).len(), 1);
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
    for (n, spoken) in [
        (2, "Yes."),
        (3, "1"),
        (4, "go ahead and delete it"),
        (5, "Number one."),
    ] {
        heard(&mut t, &rtc, n, spoken);
        assert_eq!(
            t.new_msgs()[t.new_msgs().len() - 1],
            "Not sent: answer this choice in the chat."
        );
    }
    assert_eq!(
        texts(&said.borrow()),
        [
            "Do you want to proceed? Answer in the chat.",
            "Not sent. Answer this choice in the chat."
        ]
    );
    assert!(
        t.herdr.calls()[before..]
            .iter()
            .all(|call| !matches!(call[1].as_str(), "send-keys" | "send-text" | "prompt")),
        "{:?}",
        t.herdr.calls()
    );
    heard(&mut t, &rtc, 6, "Escape.");
    assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "esc"]));
    t.advance(5.0);
    asks(&mut t, None);
    heard(&mut t, &rtc, 7, "Yes.");
    assert_eq!(
        texts(&said.borrow())[2..],
        [
            "Do you want to proceed? Answer in the chat.",
            "Not sent. Answer this choice in the chat."
        ]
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

/// One message of the agent runs a tool and asks a question: the
/// permission prompt of the tool is on the screen.
#[test]
fn question_behind_a_permission_prompt_refuses_a_spoken_answer() {
    let (mut t, rtc) = in_call();
    heard(&mut t, &rtc, 1, "clean the build");
    t.herdr
        .0
        .borrow_mut()
        .screens
        .insert("wA:p1".into(), PERMISSION.into());
    asks(&mut t, Some(fruit()));
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    let before = t.herdr.calls().len();
    heard(&mut t, &rtc, 2, "One.");
    assert_eq!(t.last_msg(), "Not sent: answer this choice in the chat.");
    assert!(
        t.herdr.calls()[before..]
            .iter()
            .all(|call| !matches!(call[1].as_str(), "send-keys" | "send-text" | "prompt")),
        "{:?}",
        t.herdr.calls()
    );
}

#[test]
fn hang_up_removes_the_files_of_the_call() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("All tests pass.", "All tests pass.")]);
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

#[test]
fn help_tells_how_to_call() {
    let mut t = T::new();
    calls_on(&mut t, SERVICE);
    t.tell("!help");
    assert!(
        t.last_msg()
            .contains("Call this chat to talk to the agent by voice.\n\n"),
        "{}",
        t.last_msg()
    );
}

#[test]
fn join_says_what_works_in_the_call() {
    let (t, _) = joined_main();
    assert_eq!(last_msgtype(&t), "m.notice");
    let mut t = T::new();
    voice(&mut t);
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.last_msg(),
        "Joined the call: I hear you and say each answer."
    );
    t.bot.deps_mut().transcribe = None;
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.last_msg(),
        "Joined the call, but I cannot hear you: set transcribe.model."
    );
}

#[test]
fn turn_without_text_says_done_in_the_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "touch the file");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.last_msg(), "Done.");
    assert_eq!(texts(&said.borrow()), ["Done."]);
}
