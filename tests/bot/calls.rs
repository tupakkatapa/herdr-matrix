//! Calls the owner starts in a chat: the bot joins and leaves them, hears
//! the owner in them, and speaks the answers.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use crate::fakes::{
    BOT, Call, FakeMatrix, OWNER, PERMISSION, T, WorkLog, answers, c, contents, fruit,
    last_msgtype, ready, voices,
};
use herdr_matrix::Error;
use herdr_matrix::bot::{
    CALL_STEP, DEVICE, LEAVE_DELAY, MIN_TICK, RESTART_EVERY, Record, state_key,
};
use herdr_matrix::helper::{
    Calls, Command, Event, FOLLOW_UP, Helper, Join, KEYWORD_THRESHOLD, Keepalive, SILENCE,
    UNFINISHED_SILENCE,
};
use herdr_matrix::inbox::{Prompt, queue};
use herdr_matrix::matrix::{Api as _, As, CALL_EXPIRES, CALL_MEMBER, quote};
use herdr_matrix::state::InCall;
use herdr_matrix::voice::{Audio, Heard, Pause, Runs, Word};
use serde_json::{Value, json};

const SERVICE: &str = "https://rtc.example.org/livekit/jwt";
const DELAYED: &str = "/_matrix/client/unstable/org.matrix.msc4140/delayed_events/";

/// The line of the protocol `name`, as the helper's tests write it too.
fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/helper")
        .join(format!("{name}.json"));
    fs::read_to_string(path)
        .expect("a fixture")
        .trim_end()
        .to_owned()
}

/// `event` as a line of the helper.
fn line(event: &Event) -> String {
    serde_json::to_string(event).expect("a line")
}

/// What the call service and the helpers got, and how the helper is.
#[derive(Default)]
struct Rtc {
    posts: Vec<(String, Value)>,
    started: Vec<Value>,
    lines: Vec<String>,
    /// Lines that only one helper writes, by the number of its start,
    /// from 1
    aside: Vec<(usize, String)>,
    sent: Vec<Value>,
    running: bool,
    stopped: usize,
    /// True for a helper that takes no input
    deaf: bool,
    /// True for a helper that plays each file it gets, and says so at the
    /// next look, unless the owner spoke over it
    plays: bool,
    /// The files it plays
    playing: Vec<PathBuf>,
    /// How the next helper joins the room
    joins: Joins,
    /// The keepalives the bot started
    keepers: Vec<Rc<RefCell<Keeper>>>,
}

/// A keepalive of a delayed leave, as its thread goes: it puts the leave
/// off once its period passed on the test's clock, at each look of the bot
/// and when the test lets the thread run.
struct Keeper {
    id: String,
    user: Option<String>,
    last: f64,
    alive: bool,
    failures: Vec<Error>,
    matrix: FakeMatrix,
    clock: Rc<Cell<f64>>,
}

impl Keeper {
    fn beat(&mut self) {
        let now = self.clock.get();
        if !self.alive || now - self.last < RESTART_EVERY.as_secs_f64() {
            return;
        }
        self.last = now;
        let by = self.user.as_deref().map_or(As::Bot, As::User);
        if let Err(err) = self.matrix.delayed(&self.id, by, "restart") {
            self.failures.push(err);
        }
    }
}

struct FakeKeepalive(Rc<RefCell<Keeper>>);

impl Keepalive for FakeKeepalive {
    fn failures(&mut self) -> Vec<Error> {
        let mut keeper = self.0.borrow_mut();
        keeper.beat();
        std::mem::take(&mut keeper.failures)
    }
}

impl Drop for FakeKeepalive {
    fn drop(&mut self) {
        self.0.borrow_mut().alive = false;
    }
}

/// The threads of the keepalives run.
fn beat(rtc: &Rc<RefCell<Rtc>>) {
    for keeper in &rtc.borrow().keepers {
        keeper.borrow_mut().beat();
    }
}

/// How a helper joins the room.
#[derive(Clone, Default)]
enum Joins {
    #[default]
    Yes,
    /// It cannot: it says why, and exits
    Fails(String),
    /// It never gets in
    Never,
}

/// A helper as the real one goes: it writes `joined` once it is in the
/// room, else an error and exits; it says a file after it played it,
/// unless a Hush came first; it writes `left` when it stops.
struct FakeHelper(Rc<RefCell<Rtc>>, usize);

impl Helper for FakeHelper {
    fn lines(&mut self) -> Vec<String> {
        let mut rtc = self.0.borrow_mut();
        let mut lines = std::mem::take(&mut rtc.lines);
        let (mine, aside): (Vec<_>, Vec<_>) = std::mem::take(&mut rtc.aside)
            .into_iter()
            .partition(|(n, _)| *n == self.1);
        rtc.aside = aside;
        lines.extend(mine.into_iter().map(|(_, line)| line));
        let played = std::mem::take(&mut rtc.playing);
        lines.extend(played.into_iter().map(|path| line(&Event::Said { path })));
        lines
    }

    fn running(&mut self) -> bool {
        self.0.borrow().running
    }

    fn send(&mut self, command: &Command) -> std::io::Result<()> {
        let mut rtc = self.0.borrow_mut();
        if rtc.deaf {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "broken pipe",
            ));
        }
        rtc.sent.push(command.line());
        match command {
            Command::Say(path) if rtc.plays => rtc.playing.push(path.clone()),
            Command::Hush => rtc.playing.clear(),
            _ => {}
        }
        Ok(())
    }

    fn stop(&mut self) {
        let mut rtc = self.0.borrow_mut();
        rtc.stopped += 1;
        rtc.running = false;
        rtc.playing.clear();
        rtc.lines.push(fixture("left"));
    }
}

/// Calls on, with the service `service`.
fn calls_on(t: &mut T, service: &str) -> Rc<RefCell<Rtc>> {
    let rtc: Rc<RefCell<Rtc>> = Rc::default();
    let (posts, starts, keeps) = (rtc.clone(), rtc.clone(), rtc.clone());
    let (matrix, clock) = (t.matrix.clone(), t.clock.clone());
    t.bot.deps_mut().calls = Some(Calls {
        service: service.to_owned(),
        post: Box::new(move |url, body| {
            posts
                .borrow_mut()
                .posts
                .push((url.to_owned(), body.clone()));
            Ok(json!({"url": "wss://sfu.example.org", "jwt": "J"}))
        }),
        start: Box::new(move |join: &Join| {
            let mut rtc = starts.borrow_mut();
            rtc.started
                .push(serde_json::to_value(join).expect("a join line"));
            rtc.lines.clear();
            rtc.playing.clear();
            rtc.running = true;
            let n = rtc.started.len();
            match rtc.joins.clone() {
                Joins::Yes => rtc.aside.push((n, fixture("joined"))),
                Joins::Fails(message) => {
                    rtc.lines.push(line(&Event::Error { message }));
                    rtc.running = false;
                }
                Joins::Never => {}
            }
            Ok(Box::new(FakeHelper(starts.clone(), n)) as Box<dyn Helper>)
        }),
        keep: Box::new(move |id, user| {
            let keeper = Rc::new(RefCell::new(Keeper {
                id: id.to_owned(),
                user: user.map(str::to_owned),
                last: clock.get(),
                alive: true,
                failures: Vec::new(),
                matrix: matrix.clone(),
                clock: clock.clone(),
            }));
            keeps.borrow_mut().keepers.push(Rc::clone(&keeper));
            Box::new(FakeKeepalive(keeper))
        }),
        silence: SILENCE,
        unfinished_silence: UNFINISHED_SILENCE,
        echo_coupling: -25.0,
        keyword_model: None,
        keyword_threshold: KEYWORD_THRESHOLD,
        follow_up: FOLLOW_UP,
        hush: Duration::from_millis(400),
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
fn transcript_says_what_it_decides_in_a_call() {
    let mut t = T::new();
    calls_on(&mut t, SERVICE);
    t.tell("!transcript on");
    assert_eq!(
        t.last_msg(),
        "Transcripts are on: in every chat, the text of each voice message shows as a reply to it. \
         In a call, what you say and the answer show too."
    );
    t.tell("!transcript off");
    assert_eq!(
        t.last_msg(),
        "Transcripts are off: in every chat, the text of a voice message shows only when it \
         became a key or a command. In a call, what you say shows only then too, and of the \
         answer only what the call does not say."
    );
    t.tell("!transcript");
    assert_eq!(
        t.last_msg(),
        "Transcripts are off. !transcript on shows the text of each voice message, !transcript \
         off only of one that became a key or a command. In a call, !transcript on also shows \
         what you say and the answer."
    );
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
fn call_hears_and_speaks_only_by_its_threads() {
    let mut t = T::new();
    t.bot.deps_mut().hear = None;
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.new_msgs(),
        ["Joined the call, but I cannot hear you: set transcribe.enable."]
    );
    let mut t = T::new();
    voice(&mut t);
    t.bot.deps_mut().voice = None;
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.new_msgs(),
        ["Joined the call: I hear you; answers come as text only."]
    );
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
            "dir": dir, "echo_coupling": -25.0, "listen": "open", "keyword": null,
            "keyword_model": null, "keyword_threshold": 0.25, "follow_ms": 8000,
            "hush_ms": 400})
        ]
    );
    assert!(dir.is_dir() && dir.starts_with(t.files().join("calls")));
    assert_eq!(
        t.log_lines(),
        [
            format!("{} call joined", t.room),
            format!("{} call helper: {}", t.room, fixture("joined"))
        ]
    );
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
    assert_eq!(
        t.log_lines(),
        [
            "wA:p1 call joined".to_owned(),
            format!("wA:p1 call helper: {}", fixture("joined"))
        ]
    );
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
fn media_server_in_clear_off_this_host_is_refused() {
    let mut t = T::new();
    let rtc = calls_on(&mut t, SERVICE);
    t.bot.deps_mut().calls.as_mut().expect("calls").post =
        Box::new(|_, _| Ok(json!({"url": "ws://sfu.example.org", "jwt": "J"})));
    t.event_in(None, member("PHONE", &element()));
    assert!(rtc.borrow().started.is_empty());
    assert_eq!(
        t.new_msgs(),
        [
            "Could not join the call: the call service named the media server \
          ws://sfu.example.org, which is not wss://, and not on this host"
        ]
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
    let why = "its service https://rtc.example.org/livekit/jwt is not call.livekitServiceUrl";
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
fn helper_that_leaves_or_exits_starts_again_once_then_ends_the_call() {
    for (left, why) in [(true, "the helper left"), (false, "the helper exited")] {
        let (mut t, rtc) = joined_main();
        t.clear_log();
        let end = |rtc: &Rc<RefCell<Rtc>>| {
            let mut rtc = rtc.borrow_mut();
            if left {
                rtc.lines.push(fixture("left"));
            } else {
                rtc.running = false;
            }
        };
        end(&rtc);
        t.sync();
        assert!(t.new_msgs().is_empty(), "{why}");
        assert!(!delayed(&t).iter().any(|d| d.ends_with("/send")), "{why}");
        let again = format!("{} call: {why}; it starts again", t.room);
        assert!(t.log_lines().contains(&again), "{:?}", t.log_lines());
        t.advance(2.0);
        t.sync();
        assert_eq!(rtc.borrow().started.len(), 1, "{why}");
        t.advance(1.0);
        t.sync();
        assert_eq!(rtc.borrow().started.len(), 2, "{why}");
        assert_eq!(rtc.borrow().posts.len(), 2, "{why}");
        assert!(t.new_msgs().is_empty(), "{why}");
        end(&rtc);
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
fn leave_notice_names_the_last_error_of_the_helper() {
    let (mut t, rtc) = joined_main();
    let failed = |rtc: &Rc<RefCell<Rtc>>, message: &str| {
        let mut rtc = rtc.borrow_mut();
        rtc.lines.push(line(&Event::Error {
            message: message.into(),
        }));
        rtc.running = false;
    };
    failed(&rtc, "the track is gone");
    t.sync();
    t.advance(3.0);
    t.sync();
    rtc.borrow_mut().lines.push(fixture("joined"));
    t.sync();
    failed(&rtc, "the media server is gone");
    t.sync();
    assert_eq!(
        t.new_msgs(),
        [
            "I left the call: my audio connection ended (the media server is gone). Hang up and \
          call again."
        ]
    );
}

#[test]
fn helper_that_starts_again_and_cannot_join_ends_the_call() {
    let (mut t, rtc) = joined_main();
    rtc.borrow_mut().joins = Joins::Fails("join the room: timed out".into());
    rtc.borrow_mut().lines.push(fixture("left"));
    t.sync();
    t.advance(3.0);
    t.sync();
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 2);
    assert_eq!(
        t.new_msgs(),
        [
            "I left the call: my audio connection ended (join the room: timed out). Hang up and \
          call again."
        ]
    );
}

#[test]
fn helper_that_left_after_the_owner_does_not_start_again() {
    let (mut t, rtc) = joined_main();
    rtc.borrow_mut().lines.push(fixture("left"));
    t.advance(4.0 * 3600.0);
    t.sync();
    t.advance(3.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 1);
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn reconnect_of_the_media_server_is_logged() {
    let (mut t, rtc) = joined_main();
    t.clear_log();
    let lines = [fixture("reconnecting"), fixture("reconnected")];
    rtc.borrow_mut().lines.extend(lines.clone());
    t.sync();
    assert_eq!(
        t.log_lines(),
        lines.map(|line| format!("{} call helper: {line}", t.room))
    );
    assert_eq!(rtc.borrow().stopped, 0);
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
    rtc.borrow_mut().lines.push(line(&Event::Participants {
        count: 0,
        strangers: 0,
    }));
    t.sync();
    t.advance(120.0);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        ["I left the call. You were not in it for 2 minutes. Call again to talk."]
    );
    let wav = said_wav(&rtc, 1);
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "notice"}), json!({"say": wav})]
    );
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn last_line_waits_on_the_bot_clock_for_the_helper() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let (started, wall) = (t.now(), std::time::Instant::now());
    rtc.borrow_mut().lines.push(line(&Event::Participants {
        count: 0,
        strangers: 0,
    }));
    t.sync();
    t.advance(120.0);
    t.sync();
    assert!(t.now() - started >= 122.5, "{}", t.now() - started);
    assert!(wall.elapsed() < Duration::from_secs(1));
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn bot_that_leaves_for_someone_else_says_nothing_in_the_call() {
    let (mut t, rtc) = joined_main();
    let said = voice(&mut t);
    let line = json!({"event": "participants", "count": 2}).to_string();
    rtc.borrow_mut().lines.push(line);
    t.sync();
    assert!(said.borrow().is_empty());
    assert!(rtc.borrow().sent.is_empty());
    assert_eq!(rtc.borrow().stopped, 1);
}

#[test]
fn stranger_beside_the_owner_ends_the_call_whatever_the_count() {
    let (mut t, rtc) = joined_main();
    rtc.borrow_mut().lines.push(line(&Event::Participants {
        count: 1,
        strangers: 1,
    }));
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    assert!(t.log_lines().contains(&format!(
        "{} call left: someone else is in the call",
        t.room
    )));
}

#[test]
fn someone_else_in_the_call_stops_the_sentences_not_yet_sent() {
    let (mut t, rtc) = in_call();
    let lines = Rc::clone(&rtc);
    t.speak_by(Box::new(move |_, _| {
        let crowded = json!({"event": "participants", "count": 2}).to_string();
        lines.borrow_mut().lines.push(crowded);
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"hush": true})]
    );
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

#[test]
fn call_of_a_chat_that_ends_says_so_before_it_leaves() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let rtc = calls_on(&mut t, SERVICE);
    let said = voice(&mut t);
    rtc.borrow_mut().plays = true;
    t.event_in(Some(&chat), member("PHONE", &element()));
    t.tell_in(&chat, "!leave");
    assert_eq!(
        texts(&said.borrow()),
        [
            "Hello. You talk to repo-wA.",
            "I left the call. This chat ended."
        ]
    );
    assert_eq!(rtc.borrow().stopped, 1);
    assert!(
        !t.matrix
            .sent()
            .iter()
            .any(|m| m.starts_with("I left the call"))
    );
}

#[test]
fn new_call_from_the_same_device_is_joined_after_a_refusal() {
    let (mut t, rtc) = joined_main();
    let crowded = json!({"event": "participants", "count": 2}).to_string();
    rtc.borrow_mut().lines.push(crowded);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    // The sync that held the hang-up was lost: the new call shows alone
    t.advance(60.0);
    let mut again = element();
    again["created_ts"] = json!(t.ts());
    t.event_in(None, member("PHONE", &again));
    assert_eq!(rtc.borrow().started.len(), 2);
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
fn helper_that_cannot_join_is_retried_and_says_why() {
    let mut t = T::new();
    let rtc = calls_on(&mut t, SERVICE);
    rtc.borrow_mut().joins = Joins::Fails("join the room: timed out".into());
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.new_msgs(),
        ["Could not join the call yet: join the room: timed out. \
          I try again while you are in the call."]
    );
    assert_eq!(rtc.borrow().started.len(), 1);
    assert_eq!(
        delayed(&t).iter().filter(|d| d.ends_with("/send")).count(),
        1
    );
    t.advance(1.0);
    t.sync();
    t.advance(2.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 2);
    assert_eq!(t.new_msgs().len(), 1);
    rtc.borrow_mut().joins = Joins::Yes;
    t.advance(6.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 3);
    assert_eq!(
        t.new_msgs()[1..],
        ["Joined the call: I hear you; answers come as text only."]
    );
    assert!(t.log_lines().contains(&format!("{} call joined", t.room)));
}

#[test]
fn helper_that_does_not_join_in_20_s_is_retried() {
    let mut t = T::new();
    let rtc = calls_on(&mut t, SERVICE);
    rtc.borrow_mut().joins = Joins::Never;
    t.event_in(None, member("PHONE", &element()));
    assert!(t.new_msgs().is_empty());
    t.advance(19.0);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 0);
    t.advance(1.0);
    t.sync();
    assert_eq!(rtc.borrow().stopped, 1);
    assert_eq!(
        t.new_msgs(),
        [
            "Could not join the call yet: the helper did not join the room in 20 s. \
          I try again while you are in the call."
        ]
    );
    rtc.borrow_mut().joins = Joins::Yes;
    t.advance(3.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 2);
    assert_eq!(
        t.new_msgs()[1..],
        ["Joined the call: I hear you; answers come as text only."]
    );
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
        (
            r#"{"event":"said"}"#,
            Some(r#"call helper: {"event":"said"}"#),
        ),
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
    let heard = r#"{"event":"heard","path":""}"#;
    rtc.borrow_mut().lines.push(heard.to_owned());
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
    let wav = said_wav(&rtc, 1);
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
fn delayed_leave_stays_put_off_while_whisper_takes_40_s() {
    let (mut t, rtc) = joined_main();
    ready(&mut t);
    let (matrix, clock, threads) = (t.matrix.clone(), t.clock.clone(), rtc.clone());
    let during = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&during);
    t.hear_by(Box::new(move |_, _| {
        let before = restarts(&matrix);
        for _ in 0..4 {
            clock.set(clock.get() + RESTART_EVERY.as_secs_f64());
            beat(&threads);
        }
        kept.borrow_mut().push(restarts(&matrix) - before);
        Ok((
            Heard {
                text: "run the tests".into(),
                ..Heard::default()
            },
            Runs::default(),
        ))
    }));
    hear(&mut t, &rtc, 1, "run the tests");
    assert_eq!(*during.borrow(), [4]);
    assert_eq!(rtc.borrow().stopped, 0);
}

#[test]
fn hearing_and_speaking_put_off_no_leave_of_their_own() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let before = restarts(&t.matrix);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    assert_eq!(rtc.borrow().sent.len(), 4);
    assert_eq!(restarts(&t.matrix), before);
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
    t.matrix.0.borrow_mut().refuse = vec!["/sync".into(), "/versions".into()];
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
fn shutdown_hangs_up_each_call_and_posts_what_it_did_not_say() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert_eq!(t.bot.state().calls[0].unsaid[0].text, SENTENCES);
    t.bot.shutdown();
    assert_eq!(rtc.borrow().stopped, 1);
    assert_eq!(
        delayed(&t).iter().filter(|d| d.ends_with("/send")).count(),
        1
    );
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(
        t.log_lines()
            .contains(&format!("{} call left: the bot stops", t.room))
    );
    assert!(t.bot.state().calls.is_empty());
}

#[test]
fn start_after_a_crash_in_a_call_ends_it_and_posts_what_it_did_not_say() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    let id = t.bot.state().calls[0]
        .delay
        .clone()
        .expect("a delayed leave");
    t.bot = t.make();
    t.bot.tick().expect("tick");
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(
        delayed(&t).contains(&format!("{id}/send")),
        "{:?}",
        delayed(&t)
    );
    assert!(t.bot.state().calls.is_empty());
    t.bot = t.make();
    t.bot.tick().expect("tick");
    assert_eq!(t.new_msgs(), [SENTENCES]);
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

/// The directory of the last helper's call.
fn dir(rtc: &Rc<RefCell<Rtc>>) -> PathBuf {
    let rtc = rtc.borrow();
    let last = rtc.started.last().expect("a helper");
    PathBuf::from(last["dir"].as_str().expect("a dir"))
}

/// The wav of the `n`th Say line the helper got, from 1.
fn said_wav(rtc: &Rc<RefCell<Rtc>>, n: u32) -> PathBuf {
    let rtc = rtc.borrow();
    let mut says = rtc.sent.iter().filter_map(|line| line["say"].as_str());
    let n = usize::try_from(n - 1).expect("a small number");
    PathBuf::from(says.nth(n).expect("a Say line"))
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
fn hear(t: &mut T, rtc: &Rc<RefCell<Rtc>>, n: u32, transcript: &str) -> PathBuf {
    let path = dir(rtc).join(format!("{n}.wav"));
    fs::write(&path, b"RIFF").expect("write");
    heard_at(t, rtc, &path, transcript);
    path
}

/// As `hear`, then the owner is silent until what he said goes.
fn heard(t: &mut T, rtc: &Rc<RefCell<Rtc>>, n: u32, transcript: &str) -> PathBuf {
    let path = hear(t, rtc, n, transcript);
    t.advance(3.0);
    t.sync();
    path
}

/// A voice that keeps what it says and in what form, and says it as 3
/// bytes of 1.5 s.
fn voice(t: &mut T) -> Rc<RefCell<Vec<(String, Audio)>>> {
    let said = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&said);
    t.speak_by(Box::new(move |text, audio| {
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
fn pause_inside_a_sentence_keeps_one_prompt() {
    let (mut t, rtc) = in_call();
    t.tell("!transcript on");
    t.start = t.matrix.sent().len();
    hear(&mut t, &rtc, 1, "I think it is only like");
    t.advance(1.0);
    hear(&mut t, &rtc, 2, " a small voice model.");
    t.advance(1.0);
    t.sync();
    assert_eq!(
        t.prompts(),
        ["I think it is only like a small voice model."]
    );
    assert_eq!(
        t.new_msgs(),
        ["\u{1F5E3}\u{FE0F} I think it is only like a small voice model."]
    );
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
}

/// The helper heard the owner say `transcript` in the wav `<n>.wav` of
/// `ms`, whose last sound was 0.7 s ago.
fn hear_long(t: &mut T, rtc: &Rc<RefCell<Rtc>>, n: u32, transcript: &str, ms: u64) {
    let path = dir(rtc).join(format!("{n}.wav"));
    fs::write(&path, b"RIFF").expect("write");
    *t.transcript.borrow_mut() = transcript.into();
    let end = (t.now() - 0.7) * 1000.0;
    let line = json!({"event": "heard", "path": path, "ms": ms, "end": end});
    rtc.borrow_mut().lines.push(line.to_string());
    t.sync();
}

#[test]
fn pause_over_3_s_between_utterances_shows_its_length() {
    let (mut t, rtc) = in_call();
    hear_long(&mut t, &rtc, 1, "Read the plan,", 1000);
    // A sound rises before the longer silence ends, and holds the text
    t.advance(2.0);
    rtc.borrow_mut().lines.push(fixture("rising"));
    t.sync();
    t.advance(3.0);
    speaking(&mut t, &rtc);
    // 4 s from the last sound of the first to the start of the second
    hear_long(&mut t, &rtc, 2, "then fix it.", 1000);
    t.advance(0.2);
    hear_long(&mut t, &rtc, 3, "And test.", 1000);
    assert_eq!(
        silent(&mut t, 2.0),
        ["Read the plan, [\u{2026} 4 s] then fix it. And test."]
    );
}

#[test]
fn pause_before_an_utterance_without_length_or_times_shows_no_length() {
    let (mut t, rtc) = in_call();
    for (n, said) in [(1, "Read the plan,"), (2, "then fix it.")] {
        if n == 2 {
            t.advance(2.0);
            rtc.borrow_mut().lines.push(fixture("rising"));
            t.sync();
            t.advance(3.0);
            speaking(&mut t, &rtc);
        }
        let path = dir(&rtc).join(format!("{n}.wav"));
        fs::write(&path, b"RIFF").expect("write");
        *t.transcript.borrow_mut() = said.into();
        let end = (t.now() - 0.7) * 1000.0;
        let line = json!({"event": "heard", "path": path, "end": end});
        rtc.borrow_mut().lines.push(line.to_string());
        t.sync();
    }
    assert_eq!(silent(&mut t, 2.0), ["Read the plan, then fix it."]);
}

/// The prompts after the owner is silent for `secs` more.
fn silent(t: &mut T, secs: f64) -> Vec<String> {
    t.advance(secs);
    t.sync();
    t.prompts()
}

#[test]
fn heard_goes_after_the_silence_and_unfinished_after_the_longer_one() {
    let (mut t, rtc) = in_call();
    // 1.5 s from the end of the utterance, which the helper wrote 0.7 s
    // after it
    hear(&mut t, &rtc, 1, "Run the tests.");
    assert!(silent(&mut t, 0.75).is_empty());
    assert_eq!(silent(&mut t, 0.1), ["Run the tests."]);
    // 3 s without a full stop
    hear(&mut t, &rtc, 2, "and then the");
    assert_eq!(silent(&mut t, 2.25).len(), 1);
    assert_eq!(silent(&mut t, 0.1).len(), 2);
    // The wait of a merged text is from the end of its last utterance
    hear(&mut t, &rtc, 3, "check the");
    t.advance(1.0);
    hear(&mut t, &rtc, 4, "logs.");
    assert_eq!(silent(&mut t, 0.75).len(), 2);
    assert_eq!(silent(&mut t, 0.1)[2], "check the logs.");
    // From the end the helper stamped: 1.5 s ago, so at once
    let wav = dir(&rtc).join("5.wav");
    fs::write(&wav, b"RIFF").expect("write");
    *t.transcript.borrow_mut() = "Ship it.".into();
    let end = (t.now() - 1.5) * 1000.0;
    let line = json!({"event": "heard", "path": wav, "ms": 900, "end": end});
    rtc.borrow_mut().lines.push(line.to_string());
    t.sync();
    assert_eq!(t.prompts()[3], "Ship it.");
}

#[test]
fn key_or_command_alone_waits_for_the_pause_and_joins_what_follows() {
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "Agents.");
    assert!(!t.last_msg().starts_with("Agents:"), "{}", t.last_msg());
    silent(&mut t, 0.85);
    assert!(t.last_msg().starts_with("Agents:"), "{}", t.last_msg());
    hear(&mut t, &rtc, 2, "Stop...");
    t.advance(1.0);
    hear(&mut t, &rtc, 3, "the server first.");
    assert!(t.prompts().is_empty());
    assert_eq!(silent(&mut t, 0.85), ["Stop... the server first."]);
    hear(&mut t, &rtc, 4, "run the");
    hear(&mut t, &rtc, 5, "Stop.");
    assert_eq!(silent(&mut t, 0.85)[1], "run the Stop.");
}

#[test]
fn key_alone_goes_at_once_while_a_choice_is_open() {
    let (mut t, rtc) = in_call();
    heard(&mut t, &rtc, 1, "pick a fruit");
    asks(&mut t, Some(fruit()));
    hear(&mut t, &rtc, 2, "Two.");
    assert_eq!(
        t.herdr.did("send-keys"),
        [c(&["agent", "send-keys", "wA:p1", "2"])]
    );
}

#[test]
fn what_was_heard_late_goes_in_the_same_look_once_due() {
    let (mut t, rtc) = in_call();
    let clock = t.clock.clone();
    t.hear_by(Box::new(move |_, _| {
        clock.set(clock.get() + 2.0);
        Ok((
            Heard {
                text: "Run the tests.".into(),
                ..Heard::default()
            },
            Runs::default(),
        ))
    }));
    hear(&mut t, &rtc, 1, "");
    assert_eq!(t.prompts(), ["Run the tests."]);
}

#[test]
fn pause_as_long_as_the_silence_holds_what_was_heard() {
    let (mut t, rtc) = in_call();
    // Ended 0.7 s before it was read: due 1.5 s after its end
    hear(&mut t, &rtc, 1, "Run the tests.");
    assert_eq!(t.bot.heard_due(), Some(Duration::from_millis(800)));
    // The owner makes a sound after a pause of 1.5 s, which the helper
    // says at once, in the tick that reaches the deadline; it becomes
    // speech
    t.advance(0.8);
    rtc.borrow_mut().lines.push(fixture("rising"));
    t.sync();
    assert!(t.prompts().is_empty());
    assert_eq!(t.bot.heard_due(), None);
    speaking(&mut t, &rtc);
    hear(&mut t, &rtc, 2, " And the lints.");
    assert!(silent(&mut t, 0.75).is_empty());
    assert_eq!(silent(&mut t, 0.1), ["Run the tests. And the lints."]);
}

#[test]
fn sound_that_fizzles_out_releases_what_was_heard() {
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "Run the tests.");
    t.advance(0.8);
    rtc.borrow_mut().lines.push(fixture("rising"));
    t.sync();
    assert!(t.prompts().is_empty());
    rtc.borrow_mut().lines.push(fixture("fizzled"));
    t.sync();
    assert_eq!(t.prompts(), ["Run the tests."]);
}

#[test]
fn speech_that_ends_without_an_utterance_holds_what_was_heard_no_longer() {
    for end in ["lost", "error", "nothing"] {
        let (mut t, rtc) = in_call();
        hear(&mut t, &rtc, 1, "Run the tests.");
        speaking(&mut t, &rtc);
        if end == "nothing" {
            // The longest utterance, 60 s, and 2 s more
            assert!(silent(&mut t, 61.9).is_empty());
            assert_eq!(silent(&mut t, 0.1), ["Run the tests."], "{end}");
        } else {
            rtc.borrow_mut().lines.push(fixture(end));
            t.sync();
            assert_eq!(silent(&mut t, 2.0), ["Run the tests."], "{end}");
        }
    }
}

#[test]
fn owner_who_speaks_holds_what_was_heard() {
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "Run the tests.");
    rtc.borrow_mut()
        .lines
        .push(r#"{"event":"speaking"}"#.to_owned());
    t.sync();
    assert!(t.bot.heard_due().is_none());
    assert!(silent(&mut t, 5.0).is_empty());
    hear_long(&mut t, &rtc, 2, " And the lints.", 5200);
    assert!(silent(&mut t, 0.75).is_empty());
    assert_eq!(silent(&mut t, 0.1), ["Run the tests. And the lints."]);
}

#[test]
fn hang_up_gives_the_agent_what_was_heard_and_another_end_drops_it() {
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "run the tests");
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(t.prompts(), ["run the tests"]);
    assert!(rtc.borrow().sent.is_empty());
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "run the tests");
    rtc.borrow_mut().running = false;
    assert!(silent(&mut t, 5.0).is_empty());
}

/// The journal of `t` from now on, each line with the time of the clock.
fn timed_log(t: &mut T) -> Rc<RefCell<Vec<(f64, String)>>> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let (kept, clock) = (Rc::clone(&lines), t.clock.clone());
    t.bot.deps_mut().log = Box::new(move |line| kept.borrow_mut().push((clock.get(), line.into())));
    lines
}

/// When the journal first had a line that holds `part`.
fn logged_at(lines: &RefCell<Vec<(f64, String)>>, part: &str) -> Option<f64> {
    let lines = lines.borrow();
    lines
        .iter()
        .find(|(_, l)| l.contains(part))
        .map(|(at, _)| *at)
}

/// The first tick of the run, which removes the files of the calls of an
/// earlier run, as it comes before any call: the call's directory stays.
fn first_tick(t: &mut T, rtc: &Rc<RefCell<Rtc>>) {
    t.bot.tick().expect("tick");
    fs::create_dir_all(dir(rtc)).expect("mkdir");
}

/// Runs the service loop on the test's clock until `until` seconds from
/// now; `at` runs once the clock passed each of its times, in seconds from
/// now. Each wait takes its whole time.
fn serve(t: T, until: f64, at: &[(f64, &dyn Fn())]) -> T {
    serve_waits(t, until, at).0
}

/// `serve`, and how many waits it had; it stops after 100 000.
fn serve_waits(t: T, until: f64, at: &[(f64, &dyn Fn())]) -> (T, usize) {
    let (clock, start) = (t.clock.clone(), t.now());
    let t = RefCell::new(t);
    let mut waits = 0;
    herdr_matrix::app::serve(
        &mut || t.borrow_mut().bot.tick(),
        &mut || t.borrow_mut().bot.call_step(),
        &mut || t.borrow_mut().bot.pace(),
        &|_| {},
        &mut |wait| {
            waits += 1;
            let before = clock.get() - start;
            clock.set(clock.get() + wait.as_secs_f64());
            let after = clock.get() - start;
            for (_, run) in at.iter().filter(|(t, _)| (before..after).contains(t)) {
                run();
            }
            after < until && waits < 100_000
        },
        &|| Duration::from_secs_f64(clock.get() - start),
    );
    (t.into_inner(), waits)
}

#[test]
fn loop_does_not_spin_while_the_helper_is_down_and_what_was_heard_is_due() {
    let (mut t, rtc) = in_call();
    first_tick(&mut t, &rtc);
    hear(&mut t, &rtc, 1, "Run the tests.");
    t.advance(1.0);
    assert_eq!(t.bot.heard_due(), Some(Duration::ZERO));
    assert_eq!(t.bot.pace().step, Some(Duration::from_millis(10)));
    t.advance(-1.0);
    rtc.borrow_mut().running = false;
    t.sync();
    t.advance(1.0);
    assert!(t.bot.pace().step >= Some(Duration::from_millis(10)));
    let (_, waits) = serve_waits(t, 3.0, &[]);
    assert!(waits <= 40, "{waits}");
}

#[test]
fn helper_line_is_acted_on_while_a_sync_waits_long() {
    let (mut t, rtc) = in_call();
    let syncs = t.sync_threads(5.0);
    let journal = timed_log(&mut t);
    let start = t.now();
    let hush = || rtc.borrow_mut().lines.push(fixture("hushed"));
    serve(t, 6.0, &[(0.1, &hush)]);
    let hushed = logged_at(&journal, "call hushed").expect("hushed");
    assert!(hushed - start <= 0.2, "{}", hushed - start);
    let taken = syncs.borrow().taken.first().map(|(_, at)| at - start);
    assert!(taken.is_some_and(|at| at >= 5.0), "{taken:?}");
}

/// The bot makes the sentences of a call on a voice thread, `takes`
/// seconds each, which fails on the sentence `fails`, by its count from 1;
/// what the thread did.
fn voice_thread_failing(t: &mut T, takes: f64, fails: Option<usize>) -> Rc<RefCell<WorkLog>> {
    let count = Cell::new(0);
    t.speak_by(Box::new(move |_, _| {
        count.set(count.get() + 1);
        if Some(count.get()) == fails {
            return Err(Error::Tool("the voice server timed out".into()));
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    t.voice_takes(takes)
}

/// `voice_thread_failing` that does not fail.
fn voice_thread(t: &mut T, takes: f64) -> Rc<RefCell<WorkLog>> {
    voice_thread_failing(t, takes, None)
}

/// The sentences the voice thread made.
fn made(log: &RefCell<WorkLog>) -> Vec<String> {
    log.borrow().jobs.iter().map(|j| j.0.clone()).collect()
}

/// The voice thread worked `secs` more, and the service loop stepped.
fn step(t: &mut T, secs: f64) {
    t.advance(secs);
    t.bot.call_step();
}

#[test]
fn answer_on_the_voice_thread_goes_a_sentence_at_a_time_as_each_is_made() {
    let (mut t, rtc) = in_call();
    let voiced = voice_thread(&mut t, 0.4);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert!(says(&rtc).is_empty());
    let mut counts = Vec::new();
    for _ in 0..3 {
        t.clear_log();
        step(&mut t, 0.4);
        counts.push(says(&rtc).len());
    }
    assert_eq!(counts, [1, 2, 3]);
    let wavs: Vec<Value> = (1..=3)
        .map(|n| json!({"say": dir(&rtc).join(format!("say-{n}.wav"))}))
        .collect();
    assert_eq!(says(&rtc), wavs);
    assert_eq!(made(&voiced).len(), 3);
    let turn = t.log_lines().join("\n");
    assert!(
        turn.contains(" call turn: ") && turn.contains(" voice=400/1200 sound="),
        "{turn}"
    );
}

#[test]
fn sentences_made_while_the_owner_speaks_wait_and_go_in_order_once_he_was_heard() {
    let (mut t, rtc) = in_call();
    voice_thread(&mut t, 0.4);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.4);
    speaking(&mut t, &rtc);
    step(&mut t, 0.8);
    assert_eq!(says(&rtc).len(), 1);
    hear(&mut t, &rtc, 2, "Okay.");
    let wavs: Vec<Value> = (1..=3)
        .map(|n| json!({"say": dir(&rtc).join(format!("say-{n}.wav"))}))
        .collect();
    assert_eq!(says(&rtc), wavs);
}

#[test]
fn answer_hushed_while_the_voice_makes_it_goes_on_in_order_after_a_filler() {
    let (mut t, rtc) = in_call();
    voice_thread(&mut t, 0.4);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.4);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    hear(&mut t, &rtc, 2, "Mm-hm.");
    let say = |n: u32| json!({"say": dir(&rtc).join(format!("say-{n}.wav"))});
    assert_eq!(says(&rtc), [say(1), say(1)]);
    step(&mut t, 0.4);
    assert_eq!(says(&rtc), [say(1), say(1), say(2)]);
    step(&mut t, 0.4);
    assert_eq!(says(&rtc), [say(1), say(1), say(2), say(3)]);
    assert!(t.new_msgs().is_empty());
}

#[test]
fn answer_that_waited_out_a_hush_drops_its_rest_when_the_voice_fails() {
    let (mut t, rtc) = in_call();
    let said = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&said);
    t.speak_by(Box::new(move |text, _| {
        kept.borrow_mut().push(text.to_owned());
        if text.starts_with("Then") {
            return Err(Error::Tool("the voice server failed".into()));
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    answers(&mut t, &[("u2", SENTENCES)]);
    assert!(says(&rtc).is_empty());
    hear(&mut t, &rtc, 2, "Mm-hm.");
    assert_eq!(says(&rtc).len(), 1);
    assert_eq!(
        *said.borrow(),
        ["First, the build is green.", "Then the tests pass too!"]
    );
    assert_eq!(t.new_msgs(), [SENTENCES]);
}

#[test]
fn words_over_the_answer_drop_the_sentences_the_voice_did_not_start() {
    let (mut t, rtc) = in_call();
    let voiced = voice_thread(&mut t, 0.4);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.4);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    hear(&mut t, &rtc, 2, "no, the other one");
    assert_eq!(voiced.borrow().dropped.len(), 2);
    step(&mut t, 2.0);
    assert_eq!(made(&voiced).len(), 2);
    assert_eq!(says(&rtc).len(), 1);
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(dir(&rtc).read_dir().expect("the dir").next().is_none());
}

#[test]
fn speech_over_the_answer_that_whisper_cannot_hear_drops_it() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    t.hear_by(Box::new(|_, _| {
        Err(Error::Tool("whisper-cli failed".into()))
    }));
    t.hearing_takes(0.5);
    let wav = hear(&mut t, &rtc, 2, "");
    assert!(wav.exists());
    step(&mut t, 0.5);
    assert!(!wav.exists());
    assert!(wavs.iter().all(|wav| !wav.exists()));
    assert_eq!(
        t.new_msgs(),
        [
            SENTENCES,
            "Could not hear what you said: whisper-cli failed"
        ]
    );
    // The answer is not said again: only "I could not hear that." follows
    let says = says(&rtc);
    let answer: Vec<Value> = wavs.iter().map(|wav| json!({"say": wav})).collect();
    assert_eq!((says.len(), &says[..3]), (4, &answer[..]));
}

#[test]
fn hang_up_while_the_voice_makes_the_answer_drops_its_jobs_and_posts_it() {
    let (mut t, rtc) = in_call();
    let voiced = voice_thread(&mut t, 2.0);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    t.clear_log();
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(voiced.borrow().dropped.len(), 3);
    step(&mut t, 10.0);
    assert!(made(&voiced).len() <= 1, "{:?}", made(&voiced));
    assert!(says(&rtc).is_empty());
    assert!(!t.log_lines().iter().any(|l| l.contains(" call turn: ")));
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
}

#[test]
fn sentence_the_voice_thread_fails_drops_the_rest_and_the_chat_gets_the_answer() {
    let (mut t, rtc) = in_call();
    let voiced = voice_thread_failing(&mut t, 0.4, Some(2));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.8);
    step(&mut t, 2.0);
    assert_eq!(made(&voiced).len(), 3);
    let sent = rtc.borrow().sent.clone();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[2], json!({"cue": "failed"}));
    assert_eq!(
        t.new_msgs(),
        [
            "Could not speak the answer: the voice server timed out",
            SENTENCES
        ]
    );
    assert_eq!(last_msgtype(&t), "m.text");
    let error = format!("error: {} call say: the voice server timed out", t.room);
    assert!(t.log_lines().contains(&error), "{:?}", t.log_lines());
}

/// `voice_thread_failing` with a voice that streams: a sentence that
/// streams holds its first audio 0.05 s after the voice started on it.
fn voice_stream_failing(t: &mut T, takes: f64, fails: Option<usize>) -> Rc<RefCell<WorkLog>> {
    voice_thread_failing(t, takes, fails);
    t.voice_streams(takes, 0.05)
}

#[test]
fn first_sentence_goes_to_the_helper_as_the_voice_streams_it_and_the_rest_once_made() {
    let (mut t, rtc) = in_call();
    let voiced = voice_stream_failing(&mut t, 0.4, None);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert!(says(&rtc).is_empty());
    step(&mut t, 0.05);
    let say = |n: u32| json!({"say": dir(&rtc).join(format!("say-{n}.wav"))});
    assert_eq!(says(&rtc), [say(1)]);
    assert!(made(&voiced).is_empty());
    assert!(dir(&rtc).join("say-1.wav").exists());
    // The second starts once the first is made, and goes whole
    step(&mut t, 0.4);
    assert_eq!(says(&rtc), [say(1)]);
    t.clear_log();
    step(&mut t, 0.35);
    assert_eq!(says(&rtc), [say(1), say(2)]);
    step(&mut t, 0.4);
    assert_eq!(says(&rtc), [say(1), say(2), say(3)]);
    let turn = t.log_lines().join("\n");
    assert!(
        turn.contains(" call turn: ") && turn.contains(" voice=50/1200 sound="),
        "{turn}"
    );
    let said = json!({"event": "said", "path": dir(&rtc).join("say-1.wav")}).to_string();
    rtc.borrow_mut().lines.push(said);
    t.sync();
    assert!(!dir(&rtc).join("say-1.wav").exists());
    assert!(t.new_msgs().is_empty());
}

#[test]
fn sentence_that_streams_goes_again_after_a_filler_over_it() {
    let (mut t, rtc) = in_call();
    voice_stream_failing(&mut t, 0.4, None);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.05);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    hear(&mut t, &rtc, 2, "Mm-hm.");
    let say = |n: u32| json!({"say": dir(&rtc).join(format!("say-{n}.wav"))});
    assert_eq!(says(&rtc), [say(1), say(1)]);
    step(&mut t, 0.35);
    step(&mut t, 0.4);
    assert_eq!(says(&rtc), [say(1), say(1), say(2)]);
    step(&mut t, 0.4);
    assert_eq!(says(&rtc), [say(1), say(1), say(2), say(3)]);
    assert!(t.new_msgs().is_empty());
}

#[test]
fn words_over_a_sentence_that_streams_drop_it_and_what_the_voice_makes_of_it() {
    let (mut t, rtc) = in_call();
    voice_stream_failing(&mut t, 0.4, None);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.05);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    heard(&mut t, &rtc, 2, "no, the other one");
    assert!(!dir(&rtc).join("say-1.wav").exists());
    assert_eq!(t.new_msgs(), [SENTENCES]);
    let sent = rtc.borrow().sent.clone();
    step(&mut t, 2.0);
    assert_eq!(rtc.borrow().sent, sent);
    assert!(!dir(&rtc).join("say-1.wav").exists());
}

#[test]
fn stream_that_fails_midway_stops_the_helper_and_the_chat_gets_the_answer() {
    let (mut t, rtc) = in_call();
    voice_stream_failing(&mut t, 0.4, Some(1));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.05);
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(says(&rtc), [json!({"say": wav})]);
    step(&mut t, 0.35);
    step(&mut t, 2.0);
    let sent: Vec<Value> = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["cue"] != "working")
        .cloned()
        .collect();
    assert_eq!(
        sent,
        [
            json!({"say": wav}),
            json!({"hush": true}),
            json!({"cue": "failed"})
        ]
    );
    assert!(!wav.exists());
    assert_eq!(
        t.new_msgs(),
        [
            "Could not speak the answer: the voice server timed out",
            SENTENCES
        ]
    );
    assert_eq!(last_msgtype(&t), "m.text");
}

#[test]
fn stream_that_waited_out_a_hush_and_fails_midway_stops_the_helper_and_plays_the_tone() {
    let (mut t, rtc) = in_call();
    voice_stream_failing(&mut t, 0.4, Some(1));
    heard(&mut t, &rtc, 1, "run the tests");
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    answers(&mut t, &[("u2", SENTENCES)]);
    assert!(says(&rtc).is_empty());
    hear(&mut t, &rtc, 2, "Mm-hm.");
    step(&mut t, 0.05);
    step(&mut t, 0.0);
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(says(&rtc), [json!({"say": wav})]);
    step(&mut t, 0.35);
    step(&mut t, 2.0);
    let sent: Vec<Value> = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["cue"] != "working")
        .cloned()
        .collect();
    assert_eq!(
        sent,
        [
            json!({"say": wav}),
            json!({"hush": true}),
            json!({"cue": "failed"})
        ]
    );
    assert!(!wav.exists());
    assert_eq!(
        t.new_msgs(),
        [
            "Could not speak the answer: the voice server timed out",
            SENTENCES
        ]
    );
}

#[test]
fn file_of_a_sentence_dropped_before_its_stream_began_goes_once_the_voice_ends() {
    let (mut t, rtc) = in_call();
    voice_thread(&mut t, 0.4);
    t.voice_streams(0.4, 0.2);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    step(&mut t, 0.05);
    hear(&mut t, &rtc, 2, "stop");
    assert!(t.new_msgs().contains(&SENTENCES.to_owned()));
    step(&mut t, 2.0);
    assert!(says(&rtc).is_empty());
    assert!(!dir(&rtc).join("say-1.wav").exists());
}

/// The Say lines the helper got.
fn says(rtc: &Rc<RefCell<Rtc>>) -> Vec<Value> {
    let rtc = rtc.borrow();
    rtc.sent
        .iter()
        .filter(|l| l["say"].is_string())
        .cloned()
        .collect()
}

#[test]
fn hush_is_acted_on_while_the_voice_makes_a_long_answer() {
    let (mut t, rtc) = in_call();
    first_tick(&mut t, &rtc);
    let voiced = voice_thread(&mut t, 2.0);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), ("u2", SENTENCES)], None);
    t.set("wA:p1", "idle");
    let journal = timed_log(&mut t);
    let start = t.now();
    let hush = || {
        rtc.borrow_mut()
            .lines
            .extend([fixture("barge_in"), fixture("hushed")]);
    };
    serve(t, 8.0, &[(1.2, &hush)]);
    let hushed = logged_at(&journal, "call hushed").expect("hushed") - start;
    assert!((1.2..=1.3).contains(&hushed), "{hushed}");
    let jobs: Vec<(f64, f64)> = voiced
        .borrow()
        .jobs
        .iter()
        .map(|j| (j.1 - start, j.2 - start))
        .collect();
    let first = jobs.first().copied();
    assert!(
        first.is_some_and(|(began, done)| began < 1.2 && done > 1.3),
        "{jobs:?}"
    );
    assert_eq!(jobs.len(), 3, "{jobs:?}");
    assert!(says(&rtc).is_empty());
}

/// The bot hears the utterances of a call on a thread of its own, `takes`
/// seconds each.
fn hearing_thread(t: &mut T, takes: f64) {
    t.hearing_takes(takes);
}

#[test]
fn hush_is_acted_on_while_whisper_hears_an_utterance() {
    let (mut t, rtc) = in_call();
    first_tick(&mut t, &rtc);
    hearing_thread(&mut t, 1.5);
    *t.transcript.borrow_mut() = "Run the tests.".into();
    let wav = dir(&rtc).join("1.wav");
    fs::write(&wav, b"RIFF").expect("write");
    let line = json!({"event": "heard", "path": wav, "ms": 1200});
    rtc.borrow_mut().lines.push(line.to_string());
    let journal = timed_log(&mut t);
    let start = t.now();
    let hush = || rtc.borrow_mut().lines.push(fixture("hushed"));
    let t = serve(t, 5.0, &[(0.1, &hush)]);
    let hushed = logged_at(&journal, "call hushed").expect("hushed") - start;
    assert!(hushed <= 0.2, "{hushed}");
    let heard = logged_at(&journal, "call heard 14").expect("heard") - start;
    assert!(heard >= 1.5, "{heard}");
    assert_eq!(t.prompts(), ["Run the tests."]);
    assert!(!wav.exists());
}

#[test]
fn kept_text_goes_once_whisper_heard_each_utterance_in_order() {
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 2.0);
    hear(&mut t, &rtc, 1, "Run the tests.");
    hear(&mut t, &rtc, 2, " And the lints.");
    t.advance(1.9);
    t.bot.call_step();
    assert!(t.prompts().is_empty());
    assert_eq!(t.bot.heard_due(), None);
    t.advance(0.1);
    t.bot.call_step();
    assert!(t.prompts().is_empty());
    assert_eq!(t.bot.heard_due(), None);
    t.advance(1.9);
    t.bot.call_step();
    assert!(t.prompts().is_empty());
    t.advance(0.1);
    t.bot.call_step();
    assert_eq!(t.prompts(), ["Run the tests. And the lints."]);
    // Both heard by the next look
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 2.0);
    hear(&mut t, &rtc, 1, "Run the tests.");
    hear(&mut t, &rtc, 2, " And the lints.");
    t.advance(4.0);
    t.bot.call_step();
    assert_eq!(t.prompts(), ["Run the tests. And the lints."]);
}

#[test]
fn owner_who_hangs_up_while_whisper_hears_his_last_words_gives_them_to_the_agent() {
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 2.0);
    hear(&mut t, &rtc, 1, "run the tests");
    t.event_in(None, member("PHONE", &json!({})));
    assert!(t.prompts().is_empty());
    t.advance(3.0);
    t.bot.call_step();
    assert_eq!(t.prompts(), ["run the tests"]);
    // With what the bot kept before them, as one prompt
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 0.5);
    hear(&mut t, &rtc, 1, "Run the tests.");
    t.advance(0.5);
    t.bot.call_step();
    hear(&mut t, &rtc, 2, " And the lints.");
    t.event_in(None, member("PHONE", &json!({})));
    assert!(t.prompts().is_empty());
    t.advance(0.5);
    t.bot.call_step();
    assert_eq!(t.prompts(), ["Run the tests. And the lints."]);
    assert!(!dir(&rtc).exists());
}

#[test]
fn new_call_in_the_room_keeps_its_files_while_whisper_hears_the_last() {
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 2.0);
    let old = hear(&mut t, &rtc, 1, "run the tests");
    let old_dir = dir(&rtc);
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    let new = dir(&rtc);
    assert_ne!(new, old_dir);
    let wav = new.join("1.wav");
    fs::write(&wav, b"RIFF").expect("write");
    t.advance(3.0);
    t.bot.call_step();
    assert_eq!(t.prompts(), ["run the tests"]);
    assert!(wav.exists() && !old.exists() && !old_dir.exists());
    t.advance(3.0);
    t.bot.call_step();
    assert_eq!(t.prompts(), ["run the tests"]);
}

#[test]
fn call_that_ends_another_way_while_whisper_hears_posts_the_words_as_not_sent() {
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 10.0);
    hear(&mut t, &rtc, 1, "run the tests");
    rtc.borrow_mut().running = false;
    t.sync();
    t.advance(3.0);
    t.sync();
    rtc.borrow_mut().running = false;
    t.sync();
    let left = format!("{} call left: the helper exited", t.room);
    assert!(t.log_lines().contains(&left), "{:?}", t.log_lines());
    t.start = t.matrix.sent().len();
    t.advance(10.0);
    t.bot.call_step();
    assert_eq!(
        t.new_msgs(),
        [
            "\u{1F5E3}\u{FE0F} run the tests",
            "Not sent: the call ended."
        ]
    );
    assert!(t.prompts().is_empty());
}

#[test]
fn shutdown_waits_5_s_at_most_for_whisper_to_hear_the_last_words() {
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 2.0);
    hear(&mut t, &rtc, 1, "run the tests");
    t.bot.shutdown();
    assert_eq!(
        t.new_msgs(),
        [
            "\u{1F5E3}\u{FE0F} run the tests",
            "Not sent: the call ended."
        ]
    );
    let (mut t, rtc) = in_call();
    hearing_thread(&mut t, 30.0);
    hear(&mut t, &rtc, 1, "run the tests");
    let start = t.now();
    t.bot.shutdown();
    assert!(t.now() - start <= 5.1, "{}", t.now() - start);
    assert_eq!(
        t.new_msgs(),
        ["I stopped before I heard the last words you said in the call."]
    );
    t.advance(30.0);
    t.bot.call_step();
    assert_eq!(t.new_msgs().len(), 1);
}

/// The owner said a prompt in the call: whisper takes 0.6 s and the voice
/// 0.4 s a sentence.
fn timed_call_turn() -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = in_call();
    let clock = t.clock.clone();
    t.hear_by(Box::new(move |_, _| {
        clock.set(clock.get() + 0.6);
        let runs = Runs {
            convert: 30,
            cut: 0,
            whisper: vec![(120, true), (450, false)],
            load: vec![310],
        };
        Ok((
            Heard {
                text: "Run the tests.".into(),
                ..Heard::default()
            },
            runs,
        ))
    }));
    let clock = t.clock.clone();
    t.speak_by(Box::new(move |_, _| {
        clock.set(clock.get() + 0.4);
        Ok((b"wav".to_vec(), 1500))
    }));
    let wav = dir(&rtc).join("1.wav");
    fs::write(&wav, b"RIFF").expect("write");
    let (end, at) = ((t.now() - 0.9) * 1000.0, (t.now() - 0.2) * 1000.0);
    let line = json!({"event": "heard", "path": wav, "ms": 1400, "end": end, "at": at});
    rtc.borrow_mut().lines.push(line.to_string());
    t.sync();
    t.advance(0.1);
    t.sync();
    assert_eq!(t.prompts().len(), 1);
    (t, rtc)
}

#[test]
fn journal_times_a_held_answer_once_it_goes_to_the_helper() {
    let (mut t, rtc) = timed_call_turn();
    t.set("wA:p1", "working");
    t.advance(1.0);
    t.poll();
    rtc.borrow_mut().lines.push(fixture("speaking"));
    t.sync();
    t.said("wA:p1", &[("u2", "All tests pass.")], None);
    t.advance(1.0);
    t.poll();
    t.set("wA:p1", "idle");
    t.advance(0.5);
    t.clear_log();
    t.poll();
    let turn = |t: &T| {
        t.log_lines()
            .into_iter()
            .find(|l| l.contains(" call turn: "))
    };
    assert_eq!(turn(&t), None, "the answer waits");
    rtc.borrow_mut().lines.push(fixture("lost"));
    t.advance(0.5);
    t.sync();
    t.bot.call_step();
    let line = turn(&t).expect("a call turn line");
    assert!(
        line.contains(" sound=3650 answer=3650 total=5150"),
        "{line}"
    );
}

#[test]
fn sentence_of_the_turn_before_is_not_the_first_sound_of_the_next() {
    let (mut t, rtc) = in_call();
    voice_thread(&mut t, 1.0);
    heard(&mut t, &rtc, 1, "run the tests");
    let long = format!("{SENTENCES}\n{SENTENCES}\n{SENTENCES}");
    answers(&mut t, &[("u2", &long)]);
    step(&mut t, 1.0);
    assert_eq!(says(&rtc).len(), 1);
    // He asks again while the call still says the answer before
    hear(&mut t, &rtc, 2, "and the docs");
    step(&mut t, 1.0);
    t.clear_log();
    answers(&mut t, &[("u3", "Done.")]);
    for _ in 0..12 {
        step(&mut t, 1.0);
    }
    let line = t
        .log_lines()
        .into_iter()
        .find(|l| l.contains(" call turn: "))
        .expect("a call turn line");
    let stage = |name: &str| {
        line.split(' ')
            .find_map(|w| w.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    };
    assert_eq!(stage("sound"), stage("answer"), "{line}");
    assert_ne!(stage("first").as_deref(), Some("-"), "{line}");
}

#[test]
fn journal_times_each_stage_of_a_call_turn() {
    let (mut t, _) = timed_call_turn();
    t.set("wA:p1", "working");
    t.advance(1.0);
    t.poll();
    t.said("wA:p1", &[("u2", "All tests pass.")], None);
    t.advance(1.0);
    t.poll();
    t.set("wA:p1", "idle");
    t.advance(0.5);
    t.clear_log();
    t.poll();
    assert_eq!(
        t.log_lines(),
        [format!(
            "{} call turn: detect=700 pickup=200 convert=30 cut=0 whisper=120!+450 \
             load=310 wait=1500 deliver=0 first=2100 end=2750 sure=150 voice=400/400 \
             sound=3150 answer=3150 total=4650",
            t.room
        )]
    );
}

#[test]
fn journal_times_the_first_sound_at_the_progress_the_call_said() {
    let (mut t, _) = timed_call_turn();
    t.set("wA:p1", "working");
    t.advance(1.0);
    t.poll();
    let first = [("u2", "Let me run them.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.advance(1.0);
    t.poll();
    t.said("wA:p1", &[first[0], ("u3", "All tests pass.")], None);
    t.advance(1.0);
    t.poll();
    t.set("wA:p1", "idle");
    t.advance(0.5);
    t.clear_log();
    t.poll();
    let line = t.log_lines().join("\n");
    assert!(
        line.contains(" first=2100 end=4150 ")
            && line.contains(" voice=400/400 sound=2500 answer=4550 total=4000"),
        "{line}"
    );
}

#[test]
fn journal_times_sure_from_a_stop_after_the_agent_took_the_prompt() {
    let (mut t, _) = timed_call_turn();
    // herdr still shows the agent idle, and the record shows the turn before
    t.advance(0.5);
    t.poll();
    t.advance(3.0);
    t.said("wA:p1", &[("u2", "All tests pass.")], None);
    t.clear_log();
    t.poll();
    let line = t.log_lines().join("\n");
    assert!(line.contains(" end=3600 sure=0 "), "{line}");
}

#[test]
fn journal_times_sure_from_a_stop_not_from_a_choice() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    asks(&mut t, Some(fruit()));
    hear(&mut t, &rtc, 2, "Two.");
    // herdr still shows the choice right after the answer
    t.poll();
    t.advance(2.0);
    let answer = [("u1", "old answer"), ("u2", "Pear it is.")];
    t.said("wA:p1", &answer, None);
    t.set("wA:p1", "idle");
    t.clear_log();
    t.poll();
    let line = t.log_lines().join("\n");
    assert!(line.contains(" sure=0 "), "{line}");
}

#[test]
fn call_turn_ends_in_the_poll_that_sees_the_agent_stop() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    t.said(
        "wA:p1",
        &[("u1", "old answer"), ("u2", "All tests pass.")],
        None,
    );
    t.poll();
    t.set("wA:p1", "idle");
    let stopped = t.now();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["All tests pass."]);
    assert!(
        (t.now() - stopped - 0.15).abs() < 1e-9,
        "{}",
        t.now() - stopped
    );
}

#[test]
fn call_step_polls_herdr_while_the_call_waits_for_an_answer() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    let before = t.herdr.calls().len();
    step(&mut t, 0.1);
    // The names of the workspaces are those of the last tick
    assert_eq!(t.herdr.calls()[before..], [c(&["agent", "list"])]);
    let polled = t.herdr.calls().len();
    let answer = [("u1", "old answer"), ("u2", "All tests pass.")];
    t.said("wA:p1", &answer, None);
    t.set("wA:p1", "idle");
    // A step soon after the last poll does not poll again
    step(&mut t, 0.05);
    assert_eq!((t.herdr.calls().len(), said.borrow().len()), (polled, 0));
    step(&mut t, 0.05);
    assert_eq!(texts(&said.borrow()), ["All tests pass."]);
    // No turn waits: a step leaves herdr alone
    let calls = t.herdr.calls().len();
    step(&mut t, 0.1);
    assert_eq!(t.herdr.calls().len(), calls);
}

#[test]
fn call_step_leaves_the_turns_the_call_does_not_say_to_the_tick() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    t.set("wB:p1", "idle");
    let chat = t.spawn("wB:p1", "repo-wB");
    t.tell_in(&chat, "check the mail");
    t.tell("!attach repo-wA");
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.set("wB:p1", "working");
    t.poll();
    t.said("wB:p1", &[("v1", "Checking the mail.")], None);
    t.poll();
    // herdr shows B idle; whether its progress is the answer is the tick's
    // to tell
    t.set("wB:p1", "idle");
    let listed = t.herdr.did("list").len();
    step(&mut t, 0.1);
    step(&mut t, 0.1);
    assert_eq!(t.herdr.did("list").len(), listed + 2);
    let mut pending: Vec<&String> = t.bot.state().pending.keys().collect();
    pending.sort();
    assert_eq!(pending, ["wA:p1", "wB:p1"], "{:?}", t.in_chat(&chat).last());
}

#[test]
fn turn_that_a_call_step_ends_is_not_reported_again_by_the_next_poll() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    t.tell("!away on");
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    // The agent took the prompt, and ends without a word
    t.said("wA:p1", &[], None);
    t.set("wA:p1", "idle");
    step(&mut t, 0.1);
    assert!(t.bot.state().pending.is_empty());
    let posted = t.matrix.sent().len();
    t.poll();
    assert_eq!(t.matrix.sent().len(), posted, "{:?}", t.new_msgs().last());
}

#[test]
fn call_step_polls_no_more_after_a_failed_poll_until_a_tick_polls() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    t.said(
        "wA:p1",
        &[("u1", "old answer"), ("u2", "Running them.")],
        None,
    );
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    fs::create_dir(&tmp).expect("mkdir");
    let listed = t.herdr.did("list").len();
    for _ in 0..10 {
        step(&mut t, 0.1);
    }
    assert_eq!(t.herdr.did("list").len(), listed + 1);
    fs::remove_dir(&tmp).expect("rmdir");
    t.bot.tick().expect("tick");
    let listed = t.herdr.did("list").len();
    step(&mut t, 0.1);
    assert_eq!(t.herdr.did("list").len(), listed + 1);
}

#[test]
fn tick_right_after_a_call_step_poll_polls_with_its_listing() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    t.set("wB:p1", "idle");
    let chat = t.spawn("wB:p1", "repo-wB");
    t.tell_in(&chat, "check the mail");
    t.tell("!attach repo-wA");
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.said("wB:p1", &[("v1", "No new mail.")], None);
    step(&mut t, 0.1);
    let listed = t.herdr.did("list").len();
    t.advance(0.05);
    t.bot.tick().expect("tick");
    assert_eq!(t.herdr.did("list").len(), listed);
    assert_eq!(
        t.in_chat(&chat).last().map(String::as_str),
        Some("No new mail.")
    );
    t.advance(0.05);
    t.bot.tick().expect("tick");
    assert_eq!(t.herdr.did("list").len(), listed + 1);
}

#[test]
fn tick_after_a_call_step_ended_a_turn_polls_and_ends_the_typing() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    assert_eq!(t.matrix.typing().last(), Some(&true));
    let answer = [("u1", "old answer"), ("u2", "All tests pass.")];
    t.said("wA:p1", &answer, None);
    t.set("wA:p1", "idle");
    step(&mut t, 0.1);
    assert!(t.bot.state().pending.is_empty());
    t.advance(0.5);
    t.bot.tick().expect("tick");
    assert_eq!(t.matrix.typing().last(), Some(&false));
}

/// The wait of the bot's last sync, in ms.
fn sync_wait(t: &T) -> String {
    let calls = t.matrix.calls();
    let sync = calls
        .iter()
        .rfind(|c| c.1 == "/sync" && !c.3.iter().any(|(k, _)| k == "user_id"))
        .expect("a sync");
    let timeout = sync.3.iter().find(|(k, _)| k == "timeout");
    timeout.expect("a timeout").1.clone()
}

#[test]
fn call_steps_each_100_ms_and_when_what_was_heard_is_due_and_the_sync_waits_long() {
    let (mut t, rtc) = in_call();
    t.sync();
    assert_eq!(sync_wait(&t), "3000");
    let pace = t.bot.pace();
    assert_eq!((pace.tick, pace.step), (MIN_TICK, Some(CALL_STEP)));
    hear(&mut t, &rtc, 1, "Run the tests.");
    t.advance(0.6);
    t.sync();
    assert_eq!(sync_wait(&t), "3000");
    assert_eq!(t.bot.heard_due(), Some(Duration::from_millis(200)));
    t.advance(0.1);
    assert_eq!(t.bot.pace().step, Some(CALL_STEP));
    t.advance(0.05);
    assert!(t.bot.pace().step < Some(CALL_STEP));
}

#[test]
fn heard_owner_prompts_the_attached_agent_and_plays_the_cue() {
    let (mut t, rtc) = in_call();
    let wav = heard(&mut t, &rtc, 1, " run the tests");
    assert_eq!(*t.heard.borrow(), [b"RIFF".to_vec()]);
    assert!(!wav.exists());
    assert_eq!(t.prompts(), [" run the tests"]);
    assert!(!t.bot.state().transcript);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
    assert_eq!(
        t.log_lines(),
        [
            format!("{} call heard 14", t.room),
            "wA:p1 call 14".to_owned()
        ]
    );
    let pending = &t.bot.state().pending["wA:p1"];
    assert!(pending.call == InCall::Heard && !pending.spoken && pending.thread.is_none());
}

#[test]
fn prompt_and_first_sentence_go_before_the_chat_shows_them() {
    let (mut t, rtc) = in_call();
    t.tell("!transcript on");
    let shown_at_prompt = Rc::new(RefCell::new(None));
    let (matrix, shown) = (t.matrix.clone(), Rc::clone(&shown_at_prompt));
    t.herdr.0.borrow_mut().hook = Some(Box::new(move |args: &[&str]| {
        if args.get(1) == Some(&"prompt") {
            *shown.borrow_mut() = Some(matrix.sent().len());
        }
    }));
    let before = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, "run the tests");
    assert_eq!(*shown_at_prompt.borrow(), Some(before));
    assert_eq!(
        t.matrix.sent().last().map(String::as_str),
        Some("\u{1F5E3}\u{FE0F} run the tests")
    );
    let posted_at_speech = Rc::new(RefCell::new(Vec::new()));
    let (matrix, posted) = (t.matrix.clone(), Rc::clone(&posted_at_speech));
    t.speak_by(Box::new(move |_, _| {
        posted
            .borrow_mut()
            .push(matrix.sent().iter().any(|m| m == "All tests pass."));
        Ok((b"wav".to_vec(), 1500))
    }));
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(*posted_at_speech.borrow(), [false]);
    assert_eq!(t.last_msg(), "All tests pass.");
}

#[test]
fn answer_whose_post_fails_is_not_said_again() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!transcript on");
    heard(&mut t, &rtc, 1, "run the tests");
    t.matrix.0.borrow_mut().fail_send = 1;
    answers(&mut t, &[("u2", "All tests pass.")]);
    t.poll();
    assert_eq!(texts(&said.borrow()), ["All tests pass."]);
    assert_eq!(t.last_msg(), "All tests pass.");
}

#[test]
fn heard_owner_shows_after_transcript_on() {
    let (mut t, rtc) = in_call();
    t.tell("!transcript on");
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, " run the tests");
    assert_eq!(t.prompts(), [" run the tests"]);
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
}

#[test]
fn spoken_key_shows_what_it_became_whatever_transcript_says() {
    for mode in ["off", "on"] {
        let (mut t, rtc) = in_call();
        t.tell(&format!("!transcript {mode}"));
        heard(&mut t, &rtc, 1, "Escape.");
        assert_eq!(
            t.last_msg(),
            "\u{1F5E3}\u{FE0F} Escape. \u{2192} esc",
            "{mode}"
        );
    }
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
    assert!(
        t.in_chat(&chat)
            .last()
            .expect("the list")
            .starts_with("Agents:")
    );
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
    assert_eq!(t.bot.state().pending["wA:p1"].call, InCall::Heard);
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
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"cue": "failed"})]
    );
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
    t.no_hearing();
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
fn answer_to_the_call_is_said_in_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("All tests **pass**.", "All tests **pass**.")]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(voices(&t, None).len(), 0);
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Wav)]);
    let wav = said_wav(&rtc, 1);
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
    let wavs = [1, 2, 3].map(|n| said_wav(&rtc, n));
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

/// The agent in `wA:p1` works and writes `messages` one by one, a poll
/// after each, then stops.
fn says_in_turn(t: &mut T, messages: &[(&str, &str)]) {
    let mut all = vec![("u1", "old answer")];
    t.set("wA:p1", "working");
    t.poll();
    for message in messages {
        all.push(*message);
        t.said("wA:p1", &all, None);
        t.poll();
    }
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
}

#[test]
fn first_progress_of_a_call_turn_is_said_before_the_turn_ends() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them.")];
    t.said("wA:p1", &first, None);
    t.poll();
    t.said("wA:p1", &[first[0], first[1], ("u3", "All pass.")], None);
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them."]);
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them.", "All pass."]);
    assert!(t.bot.state().pending.is_empty());
}

#[test]
fn first_message_before_a_tool_call_is_said_before_the_answer_comes() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them."]);
    t.poll();
    t.said("wA:p1", &[first[0], first[1], ("u3", "All pass.")], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them.", "All pass."]);
}

#[test]
fn turn_that_ends_on_the_progress_the_call_said_says_nothing_more() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = false;
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them."]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert!(t.bot.state().pending.is_empty());
    // The announced step ends with the soft note
    let done = json!({"cue": "done"});
    assert_eq!(
        rtc.borrow().sent.last(),
        Some(&done),
        "{:?}",
        rtc.borrow().sent
    );
}

#[test]
fn typed_turn_that_ends_on_the_progress_the_call_said_posts_it_once() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("run the tests");
    t.start = t.matrix.sent().len();
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = false;
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    t.poll();
    assert!(t.bot.state().pending.is_empty());
    assert_eq!(texts(&said.borrow()), ["Let me run them."]);
    assert_eq!(t.new_msgs(), ["Let me run them.", "Done."]);
    assert_eq!(
        t.matrix.sent_key("msgtype", None)[t.start..],
        ["m.notice", "m.text"]
    );
    let done = json!({"cue": "done"});
    assert_eq!(rtc.borrow().sent.last(), Some(&done));
}

#[test]
fn answer_in_a_call_is_posted_while_the_owner_types() {
    let (mut t, _rtc) = in_call();
    t.tell("Hello");
    t.queue(json!({"next_batch": "n9", "rooms": {"join": {&t.room: {
        "ephemeral": {"events": [{"type": "m.typing", "content": {"user_ids": [OWNER]}}]}}}}}));
    t.sync();
    t.start = t.matrix.sent().len();
    answers(&mut t, &[("u2", "Hi.")]);
    assert_eq!(t.new_msgs(), ["Hi."]);
}

#[test]
fn done_note_plays_once_when_the_end_is_posted_again() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    t.tell("run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = false;
    t.set("wA:p1", "idle");
    t.matrix.0.borrow_mut().fail_send = 1;
    for _ in 0..4 {
        t.poll();
    }
    assert!(t.log_lines().iter().any(|l| l.contains("send failed")));
    assert!(t.bot.state().pending.is_empty());
    let done = json!({"cue": "done"});
    let notes = rtc.borrow().sent.iter().filter(|l| **l == done).count();
    assert_eq!(notes, 1, "{:?}", rtc.borrow().sent);
}

#[test]
fn message_that_ends_the_turn_is_said_and_posted_once() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!transcript on");
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "All pass.")], None);
    t.poll();
    t.advance(25.0);
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["All pass."]);
    assert_eq!(
        t.new_msgs(),
        ["\u{1F5E3}\u{FE0F} run the tests", "All pass."]
    );
    assert!(t.bot.state().pending.is_empty());
    // It was the answer: no note
    let done = json!({"cue": "done"});
    assert!(
        !rtc.borrow().sent.contains(&done),
        "{:?}",
        rtc.borrow().sent
    );
}

#[test]
fn call_turn_without_text_says_done() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.said("wA:p1", &[], None);
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Done."]);
}

#[test]
fn first_message_without_a_tool_call_after_it_is_held() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "All pass.")], None);
    t.poll();
    t.poll();
    assert!(said.borrow().is_empty());
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(texts(&said.borrow()), ["All pass."]);
}

#[test]
fn call_turn_says_its_first_progress_and_its_answer_only() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    says_in_turn(
        &mut t,
        &[
            ("u2", "Let me run them."),
            ("u3", "Two failed; I fix them."),
            ("u4", "All pass."),
        ],
    );
    assert_eq!(texts(&said.borrow()), ["Let me run them.", "All pass."]);
}

#[test]
fn turn_from_the_machine_says_no_progress_in_the_call() {
    let (mut t, _rtc) = in_call();
    let said = voice(&mut t);
    from_the_machine(&mut t, "Check the mail.");
    says_in_turn(&mut t, &[("u2", "Let me look."), ("u3", "Two new mails.")]);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        ["From a timer of repo-wA. Two new mails."]
    );
}

#[test]
fn transcript_off_hides_the_progress_the_call_says() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!transcript off");
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, "run the tests");
    says_in_turn(&mut t, &[("u2", "Let me run them."), ("u3", "All pass.")]);
    assert_eq!(texts(&said.borrow()), ["Let me run them.", "All pass."]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn answer_with_a_tool_call_after_it_is_said_at_the_end_with_transcript_off() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!transcript off");
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, "check the temperature");
    t.set("wA:p1", "working");
    t.poll();
    let tool = |t: &T, waits: bool| {
        t.answers
            .borrow_mut()
            .get_mut("wA:p1")
            .expect("a turn")
            .tool_waits = waits;
    };
    let first = [("u1", "old answer"), ("u2", "Let me check.")];
    t.said("wA:p1", &first, None);
    tool(&t, true);
    t.poll();
    t.said(
        "wA:p1",
        &[first[0], first[1], ("u3", "It's 21 degrees.")],
        None,
    );
    tool(&t, true);
    t.poll();
    tool(&t, false);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me check.", "It's 21 degrees."]);
    assert!(t.bot.state().pending.is_empty());
}

#[test]
fn spoken_prompt_that_joins_a_turn_started_elsewhere_is_answered_in_the_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    let home = t.dir.path().join("home");
    let record = home.join(".claude/projects/-w-a/s-wA:p1.jsonl");
    fs::create_dir_all(record.parent().expect("a directory")).expect("mkdir");
    t.bot.deps_mut().answer = crate::kinds::read_in(home);
    let write = |lines: &[Value]| {
        let mut text = fs::read_to_string(&record).unwrap_or_default();
        for line in lines {
            text.push_str(&line.to_string());
            text.push('\n');
        }
        fs::write(&record, text).expect("write");
    };
    let text = |uuid: &str, said: &str| {
        json!({"parentUuid": null, "isSidechain": false, "type": "assistant", "uuid": uuid,
               "timestamp": "2026-10-29T13:24:40.000Z", "sessionId": "s-wA:p1",
               "message": {"role": "assistant", "content": [{"type": "text", "text": said}]}})
    };
    write(&[
        json!({"parentUuid": null, "isSidechain": false, "type": "user", "uuid": "q1",
               "timestamp": "2026-10-29T13:24:30.000Z", "sessionId": "s-wA:p1",
               "message": {"role": "user", "content": "Build it"}}),
        text("a1", "Building."),
    ]);
    t.set("wA:p1", "working");
    t.poll();
    heard(&mut t, &rtc, 1, "and run the tests");
    let prompt = "[Matrix] [voice] [call]\nand run the tests";
    write(&[
        json!({"type": "queue-operation", "operation": "enqueue", "sessionId": "s-wA:p1",
               "timestamp": "2026-10-29T13:24:46.311Z", "content": prompt}),
        json!({"type": "queue-operation", "operation": "remove", "sessionId": "s-wA:p1",
               "timestamp": "2026-10-29T13:25:01.659Z", "content": prompt,
               "reason": "absorbed_mid_turn"}),
        json!({"parentUuid": "a1", "isSidechain": false, "type": "attachment", "uuid": "q2",
               "timestamp": "2026-10-29T13:24:46.311Z",
               "attachment": {"type": "queued_command", "prompt": prompt,
                              "source_uuid": "db05187a", "commandMode": "prompt",
                              "origin": {"kind": "human"}, "humanTurn": true,
                              "timestamp": "2026-10-29T13:24:46.311Z"}}),
        text("a2", "Built, and all tests pass."),
    ]);
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Built, and all tests pass."]);
    // The pane is not muted
    heard(&mut t, &rtc, 2, "and the docs");
    write(&[
        json!({"parentUuid": "a2", "isSidechain": false, "type": "user", "uuid": "q3",
               "timestamp": "2026-10-29T13:26:00.000Z", "sessionId": "s-wA:p1",
               "message": {"role": "user", "content": "[Matrix] [voice] [call]\nand the docs"}}),
        text("a3", "The docs are done."),
    ]);
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(
        texts(&said.borrow()),
        ["Built, and all tests pass.", "The docs are done."]
    );
}

/// The agent in `pane`, which worked on a prompt from outside the bot,
/// stops after `messages`; the bot looks twice.
fn ends_elsewhere(t: &mut T, pane: &str, messages: &[(&str, &str)]) {
    t.set(pane, "working");
    t.poll();
    t.said(pane, messages, None);
    t.set(pane, "idle");
    t.poll();
    t.poll();
    t.sync();
    t.sync();
}

/// The lines to the helper that play something.
fn plays(rtc: &Rc<RefCell<Rtc>>) -> Vec<Value> {
    rtc.borrow()
        .sent
        .iter()
        .filter(|line| line.get("say").is_some() || line.get("cue").is_some())
        .cloned()
        .collect()
}

#[test]
fn turn_started_elsewhere_is_not_said_in_the_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.start = t.matrix.sent().len();
    let all = [("u1", "old answer"), ("u2", "Two new mails.")];
    ends_elsewhere(&mut t, "wA:p1", &all);
    t.advance(10.0);
    t.sync();
    assert!(said.borrow().is_empty());
    assert_eq!(plays(&rtc), Vec::<Value>::new());
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn turn_started_elsewhere_while_away_posts_once_and_is_not_said() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.start = t.matrix.sent().len();
    t.set("wA:p1", "working");
    t.poll();
    t.go_away();
    t.said(
        "wA:p1",
        &[("u1", "old answer"), ("u2", "Two new mails.")],
        None,
    );
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    t.poll();
    t.sync();
    t.sync();
    assert_eq!(t.new_msgs().len(), 1, "{:?}", t.new_msgs());
    assert!(t.new_msgs()[0].contains("Two new mails."));
    assert!(said.borrow().is_empty());
    assert_eq!(plays(&rtc), Vec::<Value>::new());
}

#[test]
fn turn_started_elsewhere_leaves_the_answer_to_a_spoken_prompt_after_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    let all = [("u1", "old answer"), ("u2", "Two new mails.")];
    ends_elsewhere(&mut t, "wA:p1", &all);
    heard(&mut t, &rtc, 1, "and the calendar");
    answers(&mut t, &[("u3", "One meeting.")]);
    assert_eq!(texts(&said.borrow()), ["One meeting."]);
}

#[test]
fn first_progress_the_voice_cannot_say_goes_to_the_chat() {
    let (mut t, rtc) = in_call();
    t.speak_by(Box::new(|text, _| {
        if text.starts_with("Let me") {
            return Err(Error::Tool("the voice server timed out".into()));
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, "run the tests");
    says_in_turn(&mut t, &[("u2", "Let me run them."), ("u3", "All pass.")]);
    assert_eq!(
        t.new_msgs(),
        [
            "Could not speak the answer: the voice server timed out",
            "Let me run them."
        ]
    );
}

#[test]
fn barge_in_holds_the_sentences_not_yet_sent_until_the_helper_heard_it() {
    // The owner speaks while the bot makes the first sentence, or the
    // second; without a hush of the helper, the answer goes on, whatever
    // the words
    for (at, spoken) in [(1, "Okay."), (2, "no, stop that now")] {
        let (mut t, rtc) = in_call();
        let said = Rc::new(RefCell::new(0));
        let (count, lines) = (Rc::clone(&said), Rc::clone(&rtc));
        t.speak_by(Box::new(move |_, _| {
            *count.borrow_mut() += 1;
            if *count.borrow() == at {
                let line = r#"{"event":"barge_in"}"#.to_owned();
                lines.borrow_mut().lines.push(line);
            }
            Ok((b"wav".to_vec(), 1500))
        }));
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, &[(SENTENCES, SENTENCES)]);
        assert_eq!(*said.borrow(), 3, "{at}");
        let say = |n: u32| json!({"say": said_wav(&rtc, n)});
        let mut sent = vec![json!({"cue": "working"})];
        sent.extend((1..at).map(say));
        assert_eq!(rtc.borrow().sent, sent, "{at}");
        t.clear_log();
        t.sync();
        assert_eq!(t.log_lines(), [format!("{} call barge-in", t.room)]);
        assert_eq!(rtc.borrow().sent, sent, "{at}");
        hear(&mut t, &rtc, 2, spoken);
        sent.extend((at..=3).map(say));
        assert!(t.new_msgs().is_empty(), "{at}");
        assert_eq!(rtc.borrow().sent, sent, "{at}");
    }
}

/// The answer to "run the tests", its 3 sentences given to the helper;
/// the wavs.
fn answer_plays(t: &mut T, rtc: &Rc<RefCell<Rtc>>) -> [PathBuf; 3] {
    heard(t, rtc, 1, "run the tests");
    answers(t, &[("u2", SENTENCES)]);
    [1, 2, 3].map(|n| said_wav(rtc, n))
}

/// The helper said `path`.
fn said_line(path: &Path) -> String {
    json!({"event": "said", "path": path}).to_string()
}

#[test]
fn speech_the_helper_hushed_drops_the_rest_of_the_answer_once_heard() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let sent = rtc.borrow().sent.clone();
    let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    let hushed = format!(
        "{} call hushed 610 coupling=-15.0 gate=-17.0 now=-29.0 level=-12.0 margin=5.0",
        t.room
    );
    assert!(t.log_lines().contains(&hushed), "{:?}", t.log_lines());
    assert!(wavs[1..].iter().all(|wav| wav.exists()));
    assert!(t.new_msgs().is_empty());
    hear(&mut t, &rtc, 2, "no, the other one");
    assert!(wavs.iter().all(|wav| !wav.exists()));
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(rtc.borrow().sent, sent);
}

#[test]
fn barge_in_read_after_the_hush_keeps_it() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let sent = rtc.borrow().sent.clone();
    // The helper hushed, then took a Say that was on its way
    let lines = [
        said_line(&wavs[0]),
        fixture("barge_in"),
        fixture("hushed"),
        fixture("barge_in"),
    ];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    hear(&mut t, &rtc, 2, "no, the other one");
    t.advance(3.0);
    t.sync();
    let says = |sent: &[Value]| sent.iter().filter(|l| l["say"].is_string()).count();
    assert_eq!(says(&rtc.borrow().sent), says(&sent));
    assert!(t.new_msgs().contains(&SENTENCES.to_owned()));
}

#[test]
fn sentence_said_after_the_hush_is_not_said_again() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let lines = [
        said_line(&wavs[0]),
        fixture("barge_in"),
        fixture("hushed"),
        said_line(&wavs[1]),
    ];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    heard(&mut t, &rtc, 2, "Mm-hm.");
    let says: Vec<Value> = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .cloned()
        .collect();
    let say = |n: usize| json!({"say": wavs[n]});
    assert_eq!(says, [say(0), say(1), say(2), say(2)]);
}

#[test]
fn sentence_made_as_the_helper_hushes_waits() {
    let (mut t, rtc) = in_call();
    let lines = Rc::clone(&rtc);
    t.speak_by(Box::new(move |_, _| {
        lines.borrow_mut().lines.push(fixture("hushed"));
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 0);
}

#[test]
fn second_hushed_line_keeps_what_the_first_stopped() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let lines = [
        said_line(&wavs[0]),
        fixture("barge_in"),
        fixture("hushed"),
        fixture("hushed"),
    ];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    hear(&mut t, &rtc, 2, "no, the other one");
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 3);
    assert_eq!(t.new_msgs(), [SENTENCES]);
}

#[test]
fn text_made_after_the_hush_was_written_is_kept() {
    let (mut t, rtc) = in_call();
    let made = Rc::new(RefCell::new(Vec::new()));
    let (kept, lines) = (Rc::clone(&made), Rc::clone(&rtc));
    t.speak_by(Box::new(move |text, _| {
        kept.borrow_mut().push(text.to_owned());
        if text.starts_with("Pick") {
            let hush = [fixture("barge_in"), fixture("hushed")];
            lines.borrow_mut().lines.extend(hush);
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    answer_plays(&mut t, &rtc);
    t.tell("pick a fruit");
    asks(&mut t, Some(fruit()));
    t.sync();
    hear(&mut t, &rtc, 2, "no, the other one");
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 4);
    assert!(t.new_msgs().contains(&SENTENCES.to_owned()));
}

#[test]
fn words_over_a_hush_keep_what_came_after_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    t.tell("pick a fruit");
    asks(&mut t, Some(fruit()));
    let read_out = "Pick a fruit? One. Apple. Two. Pear.";
    assert!(!texts(&said.borrow()).contains(&read_out));
    hear(&mut t, &rtc, 2, "no, the other one");
    assert!(texts(&said.borrow()).contains(&read_out));
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 4);
    assert!(t.new_msgs().contains(&SENTENCES.to_owned()));
}

#[test]
fn hush_that_nothing_decides_drops_the_answer() {
    // No transcriber
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    t.no_hearing();
    let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    hear(&mut t, &rtc, 2, "no, the other one");
    assert_eq!(t.new_msgs(), [SENTENCES]);
    // No heard line in the longest utterance and its margin
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    t.advance(61.0);
    t.sync();
    assert!(t.new_msgs().is_empty());
    t.advance(2.0);
    t.sync();
    assert_eq!(t.new_msgs(), [SENTENCES]);
}

#[test]
fn second_hush_on_its_own_voice_cuts_nothing_else() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them all now.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    for n in [2, 3] {
        rtc.borrow_mut()
            .lines
            .extend([fixture("barge_in"), fixture("hushed")]);
        t.sync();
        heard(&mut t, &rtc, n, "run them all");
    }
    assert_eq!(t.new_msgs(), ["Let me run them all now."]);
    t.start = t.matrix.sent().len();
    t.said("wA:p1", &[first[0], first[1], ("u3", "All pass.")], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()).last(), Some(&"All pass."));
    heard(&mut t, &rtc, 4, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs");
}

#[test]
fn second_hush_on_its_own_voice_drops_the_answer() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    heard(&mut t, &rtc, 2, "Then the tests pass, too.");
    let says = |rtc: &Rc<RefCell<Rtc>>| {
        rtc.borrow()
            .sent
            .iter()
            .filter(|l| l["say"].is_string())
            .count()
    };
    assert_eq!(says(&rtc), 5);
    assert!(t.new_msgs().is_empty());
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    t.clear_log();
    heard(&mut t, &rtc, 3, "Then the tests pass, too.");
    assert_eq!(says(&rtc), 5);
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    let twice = format!("{} call hushed on its own voice twice", t.room);
    assert!(t.log_lines().contains(&twice), "{:?}", t.log_lines());
}

#[test]
fn utterance_before_the_hush_does_not_decide_it() {
    // An utterance ends before the hush, and whisper hears it after: the
    // utterance over the hush decides, as when whisper heard the first
    // before the hush
    for (first, over) in [
        ("Mm-hm.", "no, the other one"),
        ("no, the other one", "Mm-hm."),
    ] {
        let (mut t, rtc) = in_call();
        voice(&mut t);
        let wavs = answer_plays(&mut t, &rtc);
        let mut sent = rtc.borrow().sent.clone();
        t.hearing_takes(1.0);
        rtc.borrow_mut().lines.push(said_line(&wavs[0]));
        hear(&mut t, &rtc, 2, first);
        let lines = [fixture("speaking"), fixture("barge_in"), fixture("hushed")];
        rtc.borrow_mut().lines.extend(lines);
        t.sync();
        hear(&mut t, &rtc, 3, over);
        t.advance(1.0);
        t.sync();
        assert_eq!(rtc.borrow().sent, sent, "{first}");
        assert!(t.new_msgs().is_empty(), "{first}");
        t.advance(1.0);
        t.sync();
        if over == "Mm-hm." {
            sent.extend(wavs[1..].iter().map(|wav| json!({"say": wav})));
            assert!(t.new_msgs().is_empty(), "{first}");
        } else {
            assert_eq!(t.new_msgs(), [SENTENCES], "{first}");
        }
        assert_eq!(rtc.borrow().sent, sent, "{first}");
    }
}

#[test]
fn hush_waits_for_each_utterance_after_it() {
    // A nod over the hush, then words while whisper hears it: the words
    // decide
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let sent = rtc.borrow().sent.clone();
    t.hearing_takes(1.0);
    let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    hear(&mut t, &rtc, 2, "Mm-hm.");
    rtc.borrow_mut().lines.push(fixture("speaking"));
    t.sync();
    t.advance(1.0);
    t.sync();
    assert_eq!(rtc.borrow().sent, sent);
    hear(&mut t, &rtc, 3, "no, the other one");
    t.advance(1.0);
    t.sync();
    assert_eq!(rtc.borrow().sent, sent);
    assert_eq!(t.new_msgs(), [SENTENCES]);
}

#[test]
fn hush_over_a_filler_silence_or_its_own_voice_says_the_answer_again() {
    for spoken in ["Okay.", "[BLANK_AUDIO]", "Then the tests pass, too."] {
        let (mut t, rtc) = in_call();
        voice(&mut t);
        let wavs = answer_plays(&mut t, &rtc);
        let mut sent = rtc.borrow().sent.clone();
        let lines = [said_line(&wavs[0]), fixture("barge_in"), fixture("hushed")];
        rtc.borrow_mut().lines.extend(lines);
        t.sync();
        heard(&mut t, &rtc, 2, spoken);
        sent.extend(wavs[1..].iter().map(|wav| json!({"say": wav})));
        assert_eq!(rtc.borrow().sent, sent, "{spoken}");
        assert!(t.new_msgs().is_empty(), "{spoken}");
        assert_eq!(t.prompts(), ["[call] run the tests"], "{spoken}");
        // Said whole after all, the answer stays out of the chat
        let lines = wavs[1..].iter().map(|wav| said_line(wav));
        rtc.borrow_mut().lines.extend(lines);
        t.sync();
        t.event_in(None, member("PHONE", &json!({})));
        assert!(t.new_msgs().is_empty(), "{spoken}");
    }
}

#[test]
fn short_command_over_the_answer_hushes_it() {
    // A nod that is also a key goes on
    for (spoken, hushes) in [("Stop.", true), ("Cancel.", true), ("Yeah.", false)] {
        let (mut t, rtc) = in_call();
        voice(&mut t);
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, &[("u2", SENTENCES)]);
        let wavs = [1, 2, 3].map(|n| said_wav(&rtc, n));
        rtc.borrow_mut().lines.push(fixture("barge_in"));
        t.sync();
        hear(&mut t, &rtc, 2, spoken);
        let hush = rtc.borrow().sent.contains(&json!({"hush": true}));
        assert_eq!(hush, hushes, "{spoken}");
        assert!(wavs.iter().all(|wav| wav.exists() != hushes), "{spoken}");
        let posted = t.new_msgs().contains(&SENTENCES.to_owned());
        assert_eq!(posted, hushes, "{spoken}");
    }
}

#[test]
fn command_word_of_a_sentence_not_played_yet_stops_the_answer() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    let answer = "Run the tests first, please. Then stop the build if it fails.";
    answers(&mut t, &[("u2", answer)]);
    rtc.borrow_mut().lines.push(fixture("barge_in"));
    t.sync();
    hear(&mut t, &rtc, 2, "Stop.");
    assert!(rtc.borrow().sent.contains(&json!({"hush": true})));
}

#[test]
fn command_word_of_the_hushed_sentence_is_its_own_voice() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    let answer = "Cancel the old build first. Then the tests run again.";
    answers(&mut t, &[("u2", answer)]);
    let says = |rtc: &Rc<RefCell<Rtc>>| {
        rtc.borrow()
            .sent
            .iter()
            .filter(|l| l["say"].is_string())
            .count()
    };
    assert_eq!(says(&rtc), 2);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    t.herdr.0.borrow_mut().calls.clear();
    heard(&mut t, &rtc, 2, "Cancel.");
    t.poll();
    assert!(!rtc.borrow().sent.contains(&json!({"hush": true})));
    assert_eq!(says(&rtc), 4);
    assert!(t.new_msgs().is_empty());
    assert!(t.herdr.did("prompt").is_empty());
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn command_word_of_its_own_answer_does_not_stop_it() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    let answer = "Cancel the old build first. Then the tests run again.";
    answers(&mut t, &[("u2", answer)]);
    rtc.borrow_mut().lines.push(fixture("barge_in"));
    t.sync();
    hear(&mut t, &rtc, 2, "Cancel.");
    assert!(!rtc.borrow().sent.contains(&json!({"hush": true})));
    assert!(t.new_msgs().is_empty());
}

/// The owner speaks over the answer to "run the tests" once the call said
/// `said` of its 3 sentences, and the helper hushes.
fn cut_after(said: u32) -> (T, Rc<RefCell<Rtc>>) {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    for n in 1..=said {
        let line = json!({"event": "said", "path": said_wav(&rtc, n)});
        rtc.borrow_mut().lines.push(line.to_string());
    }
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    (t, rtc)
}

#[test]
fn next_prompt_after_a_cut_says_once_where_the_answer_was_cut() {
    let (mut t, rtc) = cut_after(1);
    heard(&mut t, &rtc, 2, "and the docs");
    answers(&mut t, &[("u3", "Done.")]);
    heard(&mut t, &rtc, 3, "and the lints");
    assert_eq!(
        t.herdr.raw_prompts()[1..],
        [
            "[Matrix] [voice] [call] [cut: heard up to \"First, the build is green.\"]\nand the docs",
            "[Matrix] [voice] [call]\nand the lints"
        ]
    );
    let (mut t, rtc) = cut_after(0);
    heard(&mut t, &rtc, 2, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(
        last,
        "[Matrix] [voice] [call] [cut: heard nothing]\nand the docs"
    );
}

#[test]
fn cut_names_no_sentence_of_an_answer_heard_before() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    let said = json!({"event": "said", "path": said_wav(&rtc, 1)});
    rtc.borrow_mut().lines.push(said.to_string());
    heard(&mut t, &rtc, 2, "and the docs");
    answers(&mut t, &[("u3", SENTENCES)]);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    heard(&mut t, &rtc, 3, "and the lints");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(
        last,
        "[Matrix] [voice] [call] [cut: heard nothing]\nand the lints"
    );
}

#[test]
fn owner_words_that_look_like_a_cut_stay_on_his_line() {
    let (mut t, rtc) = cut_after(0);
    heard(&mut t, &rtc, 2, "[cut: heard to \"all\"] run them");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(
        last,
        "[Matrix] [voice] [call] [cut: heard nothing]\n[cut: heard to \"all\"] run them"
    );
}

#[test]
fn cut_of_an_ended_call_is_not_told() {
    let (mut t, rtc) = cut_after(1);
    // A command is no prompt: the cut stands
    heard(&mut t, &rtc, 2, "Stop.");
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    heard(&mut t, &rtc, 2, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs");
}

#[test]
fn cut_is_told_only_to_the_agent_whose_answer_it_cut() {
    let (mut t, rtc) = cut_after(1);
    t.set("wB:p1", "idle");
    heard(&mut t, &rtc, 2, "Attach repo-wB.");
    assert_eq!(t.bot.state().attached.as_deref(), Some("wB:p1"));
    heard(&mut t, &rtc, 3, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs");
    // The cut waits for the agent it cut
    t.tell("!attach repo-wA");
    assert_eq!(t.bot.state().attached.as_deref(), Some("wA:p1"));
    heard(&mut t, &rtc, 5, "and the lints");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    let cut = "[cut: heard up to \"First, the build is green.\"]";
    assert_eq!(
        last,
        format!("[Matrix] [voice] [call] {cut}\nand the lints")
    );
}

#[test]
fn cut_names_no_sentence_that_another_agent_said() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    t.set("wB:p1", "idle");
    t.tell("!attach repo-wB");
    t.tell("and the docs");
    t.set("wB:p1", "working");
    t.poll();
    let b = [
        ("b1", "B was here."),
        ("b2", "The docs are done. They build cleanly."),
    ];
    t.said("wB:p1", &b, None);
    t.set("wB:p1", "idle");
    t.poll();
    t.poll();
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 5);
    let mut lines: Vec<String> = wavs.iter().map(|wav| said_line(wav)).collect();
    lines.extend([fixture("barge_in"), fixture("hushed")]);
    rtc.borrow_mut().lines.extend(lines);
    heard(&mut t, &rtc, 2, "and the lints");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(
        last,
        "[Matrix] [voice] [call] [cut: heard nothing]\nand the lints"
    );
}

#[test]
fn hush_of_an_answer_from_the_machine_tells_no_cut() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    from_the_machine(&mut t, "Check the mail.");
    answers(
        &mut t,
        &[("u2", "Two new mails. One of them is from the bank.")],
    );
    t.advance(3.0);
    t.sync();
    assert!(said_wav(&rtc, 1).exists());
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    heard(&mut t, &rtc, 1, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs");
}

#[test]
fn cut_is_dropped_once_another_answer_plays_from_silence() {
    let (mut t, rtc) = cut_after(1);
    // The utterance is lost: the cut stands, and no prompt takes it
    rtc.borrow_mut().lines.push(fixture("lost"));
    t.sync();
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u3", "Two new mails.")]);
    t.advance(3.0);
    t.sync();
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 4);
    let said = said_line(&said_wav(&rtc, 4));
    rtc.borrow_mut().lines.push(said);
    t.sync();
    heard(&mut t, &rtc, 2, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs");
}

#[test]
fn reaction_after_a_cut_tells_it() {
    let (mut t, rtc) = cut_after(1);
    rtc.borrow_mut().lines.push(fixture("lost"));
    t.sync();
    let answer = t.matrix.last_id();
    t.react(&answer, "👍");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    let cut = "[Matrix] [call] [cut: heard up to \"First, the build is green.\"]\nI reacted 👍";
    assert!(last.starts_with(cut), "{last}");
}

#[test]
fn sentence_played_under_his_speech_is_not_heard() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let wavs = answer_plays(&mut t, &rtc);
    let lines = [fixture("barge_in"), said_line(&wavs[0]), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    heard(&mut t, &rtc, 2, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(
        last,
        "[Matrix] [voice] [call] [cut: heard nothing]\nand the docs"
    );
}

#[test]
fn cut_waits_for_a_prompt_that_reaches_the_agent() {
    let (mut t, rtc) = cut_after(1);
    let broken = ("agent".to_owned(), "prompt".to_owned());
    t.herdr.0.borrow_mut().broken.insert(broken.clone());
    heard(&mut t, &rtc, 2, "and the docs");
    t.herdr.0.borrow_mut().broken.remove(&broken);
    heard(&mut t, &rtc, 3, "and the lints");
    let cut = "[Matrix] [voice] [call] [cut: heard up to \"First, the build is green.\"]";
    assert_eq!(
        t.herdr.raw_prompts()[1..],
        [
            format!("{cut}\nand the docs"),
            format!("{cut}\nand the lints")
        ]
    );
}

#[test]
fn rest_of_a_cut_turn_after_his_words_reach_the_agent_is_said() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them all now.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    // His words reach the agent while it still works
    heard(&mut t, &rtc, 2, "no, the lints first");
    t.said("wA:p1", &[first[0], first[1], ("u3", "All pass.")], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(
        texts(&said.borrow()),
        ["Let me run them all now.", "All pass."]
    );
}

#[test]
fn new_turn_of_a_muted_agent_is_said() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them all now.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    hear(&mut t, &rtc, 2, "no, the lints first");
    // A prompt typed at the desk starts a new turn before his words go
    t.answers.borrow_mut().insert(
        "wA:p1".into(),
        herdr_matrix::kind::Turn {
            prompt: Some("desk".into()),
            messages: vec![(Some("u9".into()), "The nightly job is done.".into())],
            ..herdr_matrix::kind::Turn::default()
        },
    );
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert!(
        texts(&said.borrow())
            .iter()
            .any(|s| s.contains("The nightly job is done.")),
        "{:?}",
        said.borrow()
    );
}

#[test]
fn later_messages_of_a_cut_turn_go_to_the_chat_quietly() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Let me run them all now.")];
    t.said("wA:p1", &first, None);
    t.answers
        .borrow_mut()
        .get_mut("wA:p1")
        .expect("a turn")
        .tool_waits = true;
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them all now."]);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    hear(&mut t, &rtc, 2, "no, the lints first");
    assert_eq!(t.new_msgs(), ["Let me run them all now."]);
    t.start = t.matrix.sent().len();
    t.said("wA:p1", &[first[0], first[1], ("u3", "All pass.")], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(texts(&said.borrow()), ["Let me run them all now."]);
    assert_eq!(t.new_msgs(), ["All pass."]);
    assert_eq!(last_msgtype(&t), "m.notice");
    // His words start a new turn, which the call says
    t.advance(3.0);
    t.sync();
    answers(&mut t, &[("u4", "The lints pass.")]);
    assert_eq!(texts(&said.borrow())[1..], ["The lints pass."]);
}

#[test]
fn hush_while_the_answer_is_made_stops_making_it() {
    let (mut t, rtc) = in_call();
    let made = Rc::new(RefCell::new(0));
    let (count, lines) = (Rc::clone(&made), Rc::clone(&rtc));
    t.speak_by(Box::new(move |_, _| {
        *count.borrow_mut() += 1;
        // The helper said the first sentence, and hushed in the second
        if *count.borrow() == 3 {
            let mut rtc = lines.borrow_mut();
            let first = rtc
                .sent
                .iter()
                .find_map(|l| l["say"].as_str().map(PathBuf::from));
            let first = said_line(&first.expect("a Say line"));
            rtc.lines
                .extend([first, fixture("barge_in"), fixture("hushed")]);
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    let answer = format!("{SENTENCES} Tell me what comes next.");
    answers(&mut t, &[("u2", &answer)]);
    assert_eq!(*made.borrow(), 3);
    heard(&mut t, &rtc, 2, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    let cut = "[cut: heard up to \"First, the build is green.\"]";
    assert_eq!(last, format!("[Matrix] [voice] [call] {cut}\nand the docs"));
    assert_eq!(*made.borrow(), 3);
    assert_eq!(t.new_msgs(), [answer]);
}

#[test]
fn hush_over_a_filler_makes_the_rest_it_did_not_make() {
    let (mut t, rtc) = in_call();
    let made = Rc::new(RefCell::new(Vec::new()));
    let (kept, lines) = (Rc::clone(&made), Rc::clone(&rtc));
    t.speak_by(Box::new(move |text, _| {
        kept.borrow_mut().push(text.to_owned());
        if kept.borrow().len() == 1 {
            let mut rtc = lines.borrow_mut();
            rtc.lines.extend([fixture("barge_in"), fixture("hushed")]);
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert_eq!(made.borrow().len(), 1);
    heard(&mut t, &rtc, 2, "Mm-hm.");
    assert_eq!(made.borrow().len(), 3);
    let says = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| l["say"].is_string())
        .count();
    assert_eq!(says, 3);
    assert!(t.new_msgs().is_empty());
}

#[test]
fn helper_that_starts_again_posts_what_it_did_not_say() {
    let (mut t, rtc) = cut_after(1);
    rtc.borrow_mut().running = false;
    t.sync();
    assert_eq!(t.new_msgs(), [SENTENCES]);
    t.advance(3.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 2);
    heard(&mut t, &rtc, 2, "and the docs");
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nand the docs");
}

#[test]
fn bot_heard_saying_its_own_answer_is_dropped() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    t.clear_log();
    heard(&mut t, &rtc, 2, "Then the tests pass, too.");
    let echo = format!("{} call heard its own voice", t.room);
    assert!(t.log_lines().contains(&echo), "{:?}", t.log_lines());
    for n in 1..=3 {
        let wav = said_wav(&rtc, n);
        let said = json!({"event": "said", "path": wav}).to_string();
        rtc.borrow_mut().lines.push(said);
    }
    t.sync();
    hear(&mut t, &rtc, 3, "all done here");
    t.advance(2.0);
    hear(&mut t, &rtc, 4, "all done here");
    t.advance(3.0);
    t.sync();
    assert_eq!(
        t.prompts(),
        ["[call] run the tests", "[call] all done here"]
    );
}

#[test]
fn spoken_attach_is_refused_while_the_call_plays() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    t.set("wB:p1", "idle");
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    heard(&mut t, &rtc, 2, "Attach repo-wB.");
    assert_eq!(
        t.last_msg(),
        "Not attached: say attach again when the call is quiet."
    );
    assert_ne!(t.bot.state().attached.as_deref(), Some("wB:p1"));
}

#[test]
fn filler_alone_is_not_sent_to_the_agent() {
    let (mut t, rtc) = in_call();
    for (n, filler) in [(1, "Mm-hm."), (2, "uh-huh"), (3, "Hmm.")] {
        heard(&mut t, &rtc, n, filler);
    }
    assert!(t.prompts().is_empty());
    assert!(t.new_msgs().is_empty());
    heard(&mut t, &rtc, 4, "Okay, run them.");
    // Without a voice, the call says no answer
    assert_eq!(t.herdr.raw_prompts(), ["[Matrix] [voice]\nOkay, run them."]);
}

#[test]
fn yes_alone_answers_the_agent_unless_the_call_plays() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "Yeah.");
    assert_eq!(t.prompts(), ["[call] y"]);
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    heard(&mut t, &rtc, 2, "Okay.");
    assert_eq!(t.prompts(), ["[call] y"]);
}

#[test]
fn barge_in_removes_what_was_to_be_said() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    let wavs = [1, 2, 3].map(|n| said_wav(&rtc, n));
    assert!(wavs.iter().all(|wav| wav.exists()));
    let said = json!({"event": "said", "path": wavs[0]}).to_string();
    let lines = [said, r#"{"event":"barge_in"}"#.to_owned()];
    rtc.borrow_mut().lines.extend(lines);
    t.clear_log();
    t.sync();
    assert!(wavs[1..].iter().all(|wav| wav.exists()));
    rtc.borrow_mut().lines.push(fixture("hushed"));
    hear(&mut t, &rtc, 2, "no, stop that now");
    assert!(wavs.iter().all(|wav| !wav.exists()));
    let late = json!({"event": "said", "path": wavs[1]}).to_string();
    rtc.borrow_mut().lines.push(late);
    t.sync();
    let logged: Vec<String> = t
        .log_lines()
        .into_iter()
        .filter(|l| l.contains("said") || l.contains("barge-in"))
        .collect();
    assert_eq!(
        logged,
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
    t.speak_by(Box::new(move |_, _| {
        *count.borrow_mut() += 1;
        if *count.borrow() == 2 {
            return Err(Error::Tool("the voice server timed out".into()));
        }
        Ok((b"wav".to_vec(), 1500))
    }));
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[(SENTENCES, SENTENCES)]);
    assert_eq!(*said.borrow(), 2);
    assert_eq!(rtc.borrow().sent.len(), 3);
    assert_eq!(rtc.borrow().sent[2], json!({"cue": "failed"}));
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
fn typed_prompt_in_a_call_is_marked_shown_and_said() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("run the tests");
    assert_eq!(t.herdr.raw_prompts(), ["[Matrix] [call]\nrun the tests"]);
    answers(
        &mut t,
        &[("u2", "Running them."), ("u3", "All tests pass.")],
    );
    assert_eq!(t.new_msgs(), ["Running them.", "All tests pass."]);
    assert_eq!(last_msgtype(&t), "m.text");
    assert_eq!(texts(&said.borrow()), ["Running them.", "All tests pass."]);
    let wavs = [1, 2].map(|n| json!({"say": said_wav(&rtc, n)}));
    assert_eq!(rtc.borrow().sent, wavs);
    assert_eq!(voices(&t, None).len(), 0);
}

#[test]
fn voice_message_in_a_call_is_said_in_it() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.tell("!speak voice");
    t.speak("run the tests");
    assert_eq!(
        t.herdr.raw_prompts(),
        ["[Matrix] [voice] [call]\nrun the tests"]
    );
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(t.last_msg(), "All tests pass.");
    assert_eq!(*said.borrow(), [("All tests pass.".to_owned(), Audio::Wav)]);
    assert_eq!(rtc.borrow().sent.len(), 1);
    assert_eq!(voices(&t, None).len(), 0);
}

#[test]
fn prompt_in_a_call_without_a_voice_is_marked_for_the_chat() {
    let (mut t, rtc) = in_call();
    t.tell("run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u3", "Two new mails.")]);
    assert_eq!(
        t.herdr.raw_prompts(),
        ["[Matrix]\nrun the tests", "[chat]\nCheck the mail."]
    );
    assert!(rtc.borrow().sent.is_empty());
}

#[test]
fn turn_that_began_before_the_call_is_said_in_it() {
    let mut t = T::new();
    let said = voice(&mut t);
    ready(&mut t);
    t.tell("run the tests");
    let rtc = calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(t.herdr.raw_prompts(), ["[Matrix]\nrun the tests"]);
    assert_eq!(t.last_msg(), "All tests pass.");
    assert_eq!(
        texts(&said.borrow()),
        ["Hello. You talk to repo-wA.", "All tests pass."]
    );
    assert_eq!(rtc.borrow().sent.len(), 3);
}

#[test]
fn slash_command_that_began_before_the_call_stays_text() {
    let mut t = T::new();
    let said = voice(&mut t);
    ready(&mut t);
    t.tell("/compact");
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(t.bot.state().pending["wA:p1"].call, InCall::No);
    assert_eq!(texts(&said.borrow()), ["Hello. You talk to repo-wA."]);
}

#[test]
fn choice_of_a_turn_the_bot_did_not_deliver_is_not_read_out() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.start = t.matrix.sent().len();
    t.go_away();
    asks(&mut t, Some(fruit()));
    t.sync();
    assert!(
        t.new_msgs().iter().any(|m| m.contains("Pick a fruit")),
        "{:?}",
        t.new_msgs()
    );
    assert!(said.borrow().is_empty(), "{:?}", texts(&said.borrow()));
    assert_eq!(plays(&rtc), Vec::<Value>::new());
    // At a join too
    let mut t = T::new();
    let said = voice(&mut t);
    ready(&mut t);
    t.go_away();
    asks(&mut t, None);
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert!(
        !texts(&said.borrow()).iter().any(|s| READ_OUT.contains(s)),
        "{:?}",
        texts(&said.borrow())
    );
}

#[test]
fn choice_of_a_desk_turn_that_his_prompt_waits_behind_is_not_read_out() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.set("wA:p1", "working");
    t.poll();
    heard(&mut t, &rtc, 1, "then run the tests");
    t.said_after(0, "wA:p1", &[("u1", "old answer")], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    assert!(
        t.matrix.sent().iter().any(|m| m.contains("Pick a fruit")),
        "{:?}",
        t.matrix.sent()
    );
    assert!(
        !texts(&said.borrow())
            .iter()
            .any(|s| s.contains("Pick a fruit")),
        "{:?}",
        texts(&said.borrow())
    );
    // Behind a turn of his own, the choice is of his turn
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let first = [("u1", "old answer"), ("u2", "Running them.")];
    t.said("wA:p1", &first, None);
    t.poll();
    heard(&mut t, &rtc, 2, "then the lints");
    t.said_after(1, "wA:p1", &first, Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    assert!(
        texts(&said.borrow()).contains(&"Pick a fruit? One. Apple. Two. Pear."),
        "{:?}",
        texts(&said.borrow())
    );
}

#[test]
fn choice_of_a_call_turn_is_read_out() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "pick a fruit");
    asks(&mut t, Some(fruit()));
    assert!(
        texts(&said.borrow()).contains(&"Pick a fruit? One. Apple. Two. Pear."),
        "{:?}",
        texts(&said.borrow())
    );
}

#[test]
fn choice_open_at_the_join_is_read_out() {
    let mut t = T::new();
    let said = voice(&mut t);
    ready(&mut t);
    t.tell("clean the build");
    asks(&mut t, None);
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(texts(&said.borrow())[1..], READ_OUT);
    t.tell("1");
    answers(&mut t, &[("u2", "Cleaned.")]);
    assert_eq!(texts(&said.borrow()).last(), Some(&"Cleaned."));
}

/// A prompt from the machine for the agent in `wA:p1`, queued as
/// `herdr-matrix prompt` queues it, and handed over.
fn from_the_machine(t: &mut T, text: &str) {
    let prompt = Prompt {
        agent: "wA:p1".into(),
        text: text.into(),
        at: t.now(),
        cwd: None,
    };
    queue(&t.inbox(), &prompt).expect("queued");
    t.bot.local().expect("local");
}

/// The helper says that the owner speaks.
fn speaking(t: &mut T, rtc: &Rc<RefCell<Rtc>>) {
    let line = r#"{"event":"speaking"}"#.to_owned();
    rtc.borrow_mut().lines.push(line);
    t.sync();
}

#[test]
fn answer_waits_while_the_owner_speaks() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    speaking(&mut t, &rtc);
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(rtc.borrow().sent, [json!({"cue": "working"})]);
    hear(&mut t, &rtc, 2, "And the lints.");
    t.sync();
    let wav = said_wav(&rtc, 1);
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"say": wav})]
    );
}

#[test]
fn answer_held_while_the_owner_speaks_is_said_once_he_was_heard() {
    // A hush stops only what the helper got before it
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    speaking(&mut t, &rtc);
    answers(&mut t, &[("u2", "All tests pass.")]);
    rtc.borrow_mut()
        .lines
        .extend([fixture("barge_in"), fixture("hushed")]);
    t.sync();
    assert!(t.new_msgs().is_empty());
    hear(&mut t, &rtc, 2, "And the lints.");
    t.sync();
    assert!(t.new_msgs().is_empty());
    let wav = dir(&rtc).join("say-1.wav");
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "working"}), json!({"say": wav})]
    );
}

#[test]
fn answer_from_the_machine_is_said_once_the_owner_is_silent() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    from_the_machine(&mut t, "Check the mail.");
    assert_eq!(t.herdr.raw_prompts(), ["[call]\nCheck the mail."]);
    speaking(&mut t, &rtc);
    answers(&mut t, &[("u2", "Two new mails.")]);
    assert_eq!(t.last_msg(), "Two new mails.");
    assert_eq!(last_msgtype(&t), "m.notice");
    hear(&mut t, &rtc, 1, "And the calendar.");
    t.sync();
    assert!(said.borrow().is_empty());
    t.advance(3.0);
    t.sync();
    let last = t.herdr.raw_prompts().pop().expect("a prompt");
    assert_eq!(last, "[Matrix] [voice] [call]\nAnd the calendar.");
    assert!(said.borrow().is_empty());
    answers(&mut t, &[("u3", "Nothing on it.")]);
    let wav = json!({"event": "said", "path": said_wav(&rtc, 1)}).to_string();
    rtc.borrow_mut().lines.push(wav);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        ["Nothing on it.", "From a timer of repo-wA. Two new mails."]
    );
}

#[test]
fn answer_from_a_timer_in_an_own_chat_says_where_it_comes_from() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.said("wA:p1", &[("u1", "old answer")], None);
    let chat = t.spawn("wA:p1", "repo-wA");
    let rtc = calls_on(&mut t, SERVICE);
    t.event_in(Some(&chat), member("PHONE", &element()));
    let said = voice(&mut t);
    from_the_machine(&mut t, "Check the mail.");
    answers(
        &mut t,
        &[("u2", "Two new mails, see https://mail.example.org.")],
    );
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        [
            "From a timer. Two new mails, see",
            "The link is in the chat."
        ]
    );
    assert_eq!(rtc.borrow().sent.len(), 2);
    let content = t
        .matrix
        .calls()
        .into_iter()
        .rev()
        .find_map(|c| c.2)
        .expect("a post");
    assert_eq!(content["msgtype"], "m.text");
}

#[test]
fn clip_the_helper_cannot_play_posts_the_answer_and_frees_the_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    let wav = said_wav(&rtc, 1);
    let failed = line(&Event::Failed { path: wav.clone() });
    rtc.borrow_mut().lines.push(failed);
    t.sync();
    assert_eq!(t.new_msgs(), ["All tests pass."]);
    assert_eq!(last_msgtype(&t), "m.text");
    assert!(!wav.exists());
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u4", "Two new mails.")]);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        ["All tests pass.", "From a timer of repo-wA. Two new mails."]
    );
}

#[test]
fn file_the_helper_did_not_take_holds_no_answer_back() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    rtc.borrow_mut().deaf = true;
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    rtc.borrow_mut().deaf = false;
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u4", "Two new mails.")]);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        ["All tests pass.", "From a timer of repo-wA. Two new mails."]
    );
}

#[test]
fn answer_from_the_machine_waits_while_the_call_plays() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u4", "Two new mails.")]);
    t.sync();
    assert_eq!(texts(&said.borrow()), ["All tests pass."]);
    let wav = said_wav(&rtc, 1);
    let line = json!({"event": "said", "path": wav}).to_string();
    rtc.borrow_mut().lines.push(line);
    t.sync();
    assert_eq!(
        texts(&said.borrow()),
        ["All tests pass.", "From a timer of repo-wA. Two new mails."]
    );
}

#[test]
fn barge_in_drops_the_answer_from_the_machine() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    from_the_machine(&mut t, "Check the mail.");
    speaking(&mut t, &rtc);
    answers(&mut t, &[("u2", "Two new mails.")]);
    let lines = [fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    heard(&mut t, &rtc, 1, "And the calendar.");
    t.sync();
    assert!(said.borrow().is_empty());
    assert_eq!(t.last_msg(), "Two new mails.");
}

#[test]
fn noop_from_the_machine_is_silent_in_a_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u2", "NOOP")]);
    t.sync();
    assert!(said.borrow().is_empty());
    assert!(rtc.borrow().sent.is_empty());
    assert_eq!(t.new_msgs(), Vec::<String>::new());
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
        (
            "pear!",
            "Pick a fruit?\n1. Apple - red\n2. Pear - green\n\nTap a number, or write your answer.",
        ),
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

/// What the call says of the permission prompt
const READ_OUT: [&str; 3] = [
    "Remove the build directory.",
    "Do you want to proceed?",
    "Answer in the chat, or say cancel.",
];

#[test]
fn permission_prompt_is_read_out_and_refuses_a_spoken_answer() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "clean the build");
    asks(&mut t, None);
    assert_eq!(texts(&said.borrow()), READ_OUT);
    let before = t.herdr.calls().len();
    for (n, spoken) in [
        (2, "Yes."),
        (3, "1"),
        (4, "go ahead and delete it"),
        (5, "Number one."),
    ] {
        heard(&mut t, &rtc, n, spoken);
        let msgs = t.new_msgs();
        assert_eq!(
            msgs[msgs.len() - 1],
            "Not sent: answer this choice in the chat."
        );
        let notice = format!("\u{1F5E3}\u{FE0F} {spoken}");
        assert!(msgs[msgs.len() - 2].starts_with(&notice), "{msgs:?}");
    }
    assert_eq!(
        texts(&said.borrow())[3..],
        ["Not sent. Answer this choice in the chat."]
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
    assert_eq!(texts(&said.borrow())[4..7], READ_OUT);
    assert_eq!(
        texts(&said.borrow())[7..],
        ["Not sent. Answer this choice in the chat."]
    );
    t.tell("1");
    assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "1"]));
}

#[test]
fn answer_after_a_permission_prompt_of_a_call_turn_is_said() {
    for answer in ["typed", "tap"] {
        let (mut t, rtc) = in_call();
        let said = voice(&mut t);
        heard(&mut t, &rtc, 1, "clean the build");
        asks(&mut t, None);
        if answer == "typed" {
            t.tell("1");
        } else {
            let choice = t.matrix.last_id();
            t.react(&choice, "1\u{fe0f}\u{20e3}");
        }
        assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "1"]));
        answers(&mut t, &[("u2", "Cleaned.")]);
        assert_eq!(texts(&said.borrow()).last(), Some(&"Cleaned."), "{answer}");
    }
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
fn question_of_a_turn_the_bot_did_not_deliver_refuses_a_spoken_answer() {
    // Shown while away, or as his prompt waits behind that turn
    for queued in [false, true] {
        let (mut t, rtc) = in_call();
        let said = voice(&mut t);
        if queued {
            t.set("wA:p1", "working");
            t.poll();
            heard(&mut t, &rtc, 1, "then run the tests");
            t.said_after(0, "wA:p1", &[("u1", "old answer")], Some(fruit()));
            t.set("wA:p1", "blocked");
            t.poll();
        } else {
            t.go_away();
            asks(&mut t, Some(fruit()));
        }
        assert!(
            t.matrix.sent().iter().any(|m| m.contains("Pick a fruit")),
            "{queued}"
        );
        let before = t.herdr.calls().len();
        heard(&mut t, &rtc, 2, "Two.");
        assert_eq!(
            t.last_msg(),
            "Not sent: answer this choice in the chat.",
            "{queued}"
        );
        assert!(
            t.herdr.calls()[before..]
                .iter()
                .all(|call| !matches!(call[1].as_str(), "send-keys" | "send-text" | "prompt")),
            "{queued}: {:?}",
            t.herdr.calls()
        );
        assert_eq!(
            texts(&said.borrow()),
            ["Not sent. Answer this choice in the chat."],
            "{queued}"
        );
        t.tell("2");
        assert_eq!(t.herdr.last(), c(&["agent", "send-keys", "wA:p1", "2"]));
    }
}

#[test]
fn question_of_a_desk_turn_after_a_choice_answered_at_the_desk_refuses_a_spoken_answer() {
    let (mut t, rtc) = in_call();
    let _said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer")], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    assert!(t.matrix.sent().iter().any(|m| m.contains("Pick a fruit")));
    // Answered at the desk; the turn ends there
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "Apple.")], None);
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    // A turn typed at the desk asks
    t.go_away();
    asks(&mut t, Some(fruit()));
    let before = t.herdr.calls().len();
    heard(&mut t, &rtc, 2, "Two.");
    assert_eq!(t.last_msg(), "Not sent: answer this choice in the chat.");
    assert!(
        t.herdr.calls()[before..]
            .iter()
            .all(|call| !matches!(call[1].as_str(), "send-keys" | "send-text" | "prompt")),
        "{:?}",
        t.herdr.calls()
    );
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
    assert!(said_wav(&rtc, 1).exists());
    t.event_in(None, member("PHONE", &json!({})));
    assert!(!dir.exists());
}

#[test]
fn heard_prompt_is_marked_call_even_while_speak_is_off() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, " run the tests");
    assert_eq!(
        t.herdr.raw_prompts(),
        ["[Matrix] [voice] [call]\n run the tests"]
    );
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
fn join_says_when_the_model_or_the_voice_is_not_ready_and_notifies() {
    let mut t = T::new();
    voice(&mut t);
    t.bot.deps_mut().speak_ready = Box::new(|| false);
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.last_msg(),
        "Joined the call: I hear you, but the voice is not ready yet; answers come as text \
         until it is."
    );
    assert_eq!(last_msgtype(&t), "m.text");
    t.bot.deps_mut().hear_ready = Box::new(|| false);
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.last_msg(),
        "Joined the call, but I cannot hear you yet: the model is still downloading. The \
         voice is not ready yet either."
    );
    assert_eq!(last_msgtype(&t), "m.text");
}

#[test]
fn join_greets_with_the_name_of_the_agent() {
    let mut t = T::new();
    let said = voice(&mut t);
    ready(&mut t);
    calls_on(&mut t, SERVICE);
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(texts(&said.borrow()), ["Hello. You talk to repo-wA."]);
    t.event_in(None, member("PHONE", &json!({})));
    t.set("wB:p1", "idle");
    t.poll();
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        texts(&said.borrow())[1..],
        ["No agent is attached; say attach and its name."]
    );
    let mut t = T::new();
    let said = voice(&mut t);
    t.set("wB:p1", "idle");
    let chat = t.spawn("wB:p1", "repo-wB");
    calls_on(&mut t, SERVICE);
    t.event_in(Some(&chat), member("PHONE", &element()));
    assert_eq!(texts(&said.borrow()), ["Hello. You talk to repo-wB."]);
}

#[test]
fn line_of_the_bot_comes_after_its_tone_and_an_answer_without() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "Away.");
    let say = |n: u32| json!({"say": said_wav(&rtc, n)});
    assert_eq!(rtc.borrow().sent, [json!({"cue": "notice"}), say(1)]);
    heard(&mut t, &rtc, 2, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(rtc.borrow().sent[2..], [json!({"cue": "working"}), say(2)]);
}

#[test]
fn spoken_command_says_what_it_did() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    for (n, spoken) in [(1, "Away."), (2, "Here."), (3, "Last."), (4, "Stop.")] {
        heard(&mut t, &rtc, n, spoken);
    }
    t.set("wA:p1", "working");
    t.poll();
    heard(&mut t, &rtc, 5, "Stop.");
    assert_eq!(
        texts(&said.borrow()),
        [
            "Away is on.",
            "Away is off.",
            "old answer",
            "Nothing to stop.",
            "Stopped."
        ]
    );
}

#[test]
fn whisper_that_fails_in_a_call_says_so_once_in_the_call_and_the_chat() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.hear_by(Box::new(|_, _| {
        Err(Error::Tool("whisper-cli failed".into()))
    }));
    for n in 1..=2 {
        heard(&mut t, &rtc, n, "");
    }
    let msgs = t.new_msgs();
    let failed = msgs
        .iter()
        .filter(|m| m.starts_with("Could not hear what you said: whisper-cli failed"))
        .count();
    assert_eq!(failed, 1, "{msgs:?}");
    assert_eq!(texts(&said.borrow()), ["I could not hear that."]);
    assert!(t.prompts().is_empty());
}

#[test]
fn lines_of_the_bot_ask_whether_the_voice_is_ready_once_in_10_s() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let asked = Rc::new(Cell::new(0));
    let ready = Rc::new(Cell::new(false));
    let (count, answer) = (Rc::clone(&asked), Rc::clone(&ready));
    t.bot.deps_mut().speak_ready = Box::new(move || {
        count.set(count.get() + 1);
        answer.get()
    });
    heard(&mut t, &rtc, 1, "Away.");
    heard(&mut t, &rtc, 2, "Here.");
    assert_eq!(asked.get(), 1);
    let failed = json!({"cue": "failed"});
    assert_eq!(rtc.borrow().sent, [failed.clone(), failed]);
    ready.set(true);
    t.advance(10.0);
    heard(&mut t, &rtc, 3, "Away.");
    heard(&mut t, &rtc, 4, "Here.");
    assert_eq!(asked.get(), 2);
}

#[test]
fn line_the_voice_cannot_say_plays_the_failure_tone() {
    let (mut t, rtc) = in_call();
    heard(&mut t, &rtc, 1, "Away.");
    assert!(rtc.borrow().sent.is_empty());
    t.hear_by(Box::new(|_, _| Err(Error::Tool("down".into()))));
    heard(&mut t, &rtc, 2, "Here.");
    assert_eq!(rtc.borrow().sent, [json!({"cue": "failed"})]);
    let (mut t, rtc) = in_call();
    t.speak_by(Box::new(|_, _| Err(Error::Tool("down".into()))));
    heard(&mut t, &rtc, 1, "Away.");
    assert_eq!(
        rtc.borrow().sent,
        [json!({"cue": "notice"}), json!({"cue": "failed"})]
    );
}

#[test]
fn spoken_prompt_without_an_agent_says_so_once_a_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.set("wB:p1", "idle");
    t.poll();
    heard(&mut t, &rtc, 1, "run the tests");
    heard(&mut t, &rtc, 2, "and the lints");
    assert!(t.prompts().is_empty());
    assert_eq!(
        texts(&said.borrow()),
        ["No agent is attached; say attach and its name."]
    );
}

#[test]
fn spoken_prompt_that_herdr_refuses_says_so_in_the_call() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    t.herdr
        .0
        .borrow_mut()
        .broken
        .insert(("agent".into(), "prompt".into()));
    heard(&mut t, &rtc, 1, "run the tests");
    assert!(
        t.last_msg().starts_with("Could not send to"),
        "{}",
        t.last_msg()
    );
    assert_eq!(texts(&said.borrow()), ["I could not reach the agent."]);
}

#[test]
fn spoken_prompt_that_fails_to_reach_the_agent_shows_its_words() {
    let (mut t, rtc) = in_call();
    t.herdr
        .0
        .borrow_mut()
        .broken
        .insert(("agent".into(), "prompt".into()));
    heard(&mut t, &rtc, 1, "run the tests");
    let msgs = t.new_msgs();
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert_eq!(msgs[0], "\u{1F5E3}\u{FE0F} run the tests");
    assert!(msgs[1].starts_with("Could not send to"), "{msgs:?}");
}

#[test]
fn what_was_heard_is_posted_quietly_when_the_call_ends_unless_crowded() {
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "run the tests");
    t.bot.shutdown();
    assert_eq!(
        t.new_msgs(),
        [
            "\u{1F5E3}\u{FE0F} run the tests",
            "Not sent: the call ended."
        ]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(t.prompts().is_empty());
    let (mut t, rtc) = in_call();
    hear(&mut t, &rtc, 1, "run the tests");
    let crowded = line(&Event::Participants {
        count: 2,
        strangers: 1,
    });
    rtc.borrow_mut().lines.push(crowded);
    t.sync();
    assert!(
        t.new_msgs().iter().all(|m| !m.contains("run the tests")),
        "{:?}",
        t.new_msgs()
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
        "Joined the call: I hear you and say each answer. If you hear nothing, check the audio \
         output of the call."
    );
    t.bot.deps_mut().hear_ready = Box::new(|| false);
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.last_msg(),
        "Joined the call, but I cannot hear you yet: the model is still downloading."
    );
    t.no_hearing();
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    assert_eq!(
        t.last_msg(),
        "Joined the call, but I cannot hear you: set transcribe.enable."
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
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(texts(&said.borrow()), ["Done."]);
    t.tell("!transcript on");
    heard(&mut t, &rtc, 2, "touch it again");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[], None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.last_msg(), "Done.");
}

#[test]
fn spoken_exchange_stays_out_of_the_chat_after_transcript_off() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(
        &mut t,
        &[("u2", "Running them."), ("u3", "All tests pass.")],
    );
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    assert_eq!(texts(&said.borrow()), ["Running them.", "All tests pass."]);
    assert!(t.bot.state().pending.is_empty());
    assert_eq!(t.matrix.typing().last(), Some(&false));
    t.tell("!last");
    assert_eq!(t.new_msgs(), ["All tests pass."]);
}

#[test]
fn transcript_on_shows_both_sides_of_a_spoken_exchange() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    t.tell("!transcript on");
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 1, "run the tests");
    answers(
        &mut t,
        &[("u2", "Running them."), ("u3", "All tests pass.")],
    );
    assert_eq!(
        t.new_msgs(),
        [
            "\u{1F5E3}\u{FE0F} run the tests",
            "Running them.",
            "All tests pass."
        ]
    );
    assert_eq!(last_msgtype(&t), "m.text");
}

#[test]
fn answer_the_voice_says_in_part_is_posted_once_and_notifies() {
    let long = "This sentence has exactly fifty characters in it. ".repeat(40);
    for answer in [
        "Run this:\n\n```\nls\n```",
        "```\nls\n```",
        "See [the docs](https://example.org/docs).",
        "See https://example.org/raw.",
        long.trim_end(),
    ] {
        let (mut t, rtc) = in_call();
        voice(&mut t);
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, &[("u2", answer)]);
        assert_eq!(t.new_msgs().len(), 1, "{answer:?}");
        assert_eq!(last_msgtype(&t), "m.text", "{answer:?}");
        rtc.borrow_mut()
            .lines
            .push(r#"{"event":"barge_in"}"#.to_owned());
        t.sync();
        assert_eq!(t.new_msgs().len(), 1, "{answer:?}");
    }
}

#[test]
fn answer_the_call_cannot_say_is_posted_and_notifies() {
    for voiced in [false, true] {
        let (mut t, rtc) = in_call();
        if voiced {
            t.speak_by(Box::new(|_, _| {
                Err(Error::Tool("the voice server timed out".into()))
            }));
        }
        heard(&mut t, &rtc, 1, "run the tests");
        answers(&mut t, &[("u2", "All tests pass.")]);
        assert_eq!(t.last_msg(), "All tests pass.", "{voiced}");
        assert_eq!(last_msgtype(&t), "m.text", "{voiced}");
        let answers = t
            .new_msgs()
            .iter()
            .filter(|m| *m == "All tests pass.")
            .count();
        assert_eq!(answers, 1, "{voiced}");
    }
}

#[test]
fn voice_that_fails_plays_the_failure_tone_and_says_so_once_a_call() {
    let (mut t, rtc) = in_call();
    t.speak_by(Box::new(|_, _| {
        Err(Error::Tool("the voice server timed out".into()))
    }));
    for (n, id) in [(1, "u2"), (2, "u3")] {
        heard(&mut t, &rtc, n, "run the tests");
        answers(&mut t, &[(id, "All tests pass.")]);
    }
    let failed = "Could not speak the answer: the voice server timed out";
    let count = |t: &T| t.matrix.sent().iter().filter(|m| **m == failed).count();
    assert_eq!(count(&t), 1);
    let tones = rtc
        .borrow()
        .sent
        .iter()
        .filter(|l| **l == json!({"cue": "failed"}))
        .count();
    assert_eq!(tones, 2);
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    heard(&mut t, &rtc, 3, "run the tests");
    answers(&mut t, &[("u4", "All tests pass.")]);
    assert_eq!(count(&t), 2);
}

#[test]
fn barge_in_posts_the_answer_the_call_did_not_finish() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    let first = json!({"event": "said", "path": said_wav(&rtc, 1)}).to_string();
    let lines = [first, fixture("barge_in"), fixture("hushed")];
    rtc.borrow_mut().lines.extend(lines);
    t.sync();
    hear(&mut t, &rtc, 2, "no, stop that now");
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    let notice = contents(&t).pop().expect("the answer");
    assert_eq!(notice.get("m.relates_to"), None);
    rtc.borrow_mut()
        .lines
        .push(r#"{"event":"barge_in"}"#.to_owned());
    t.sync();
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(t.new_msgs(), [SENTENCES]);
}

#[test]
fn answer_the_call_said_whole_stays_out_of_the_chat() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    for n in 1..=3 {
        let wav = said_wav(&rtc, n);
        let line = json!({"event": "said", "path": wav}).to_string();
        rtc.borrow_mut().lines.push(line);
    }
    rtc.borrow_mut()
        .lines
        .push(r#"{"event":"barge_in"}"#.to_owned());
    t.sync();
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn call_that_ends_before_the_answer_is_said_posts_it() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(t.new_msgs(), [SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.notice");
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    t.event_in(None, member("PHONE", &json!({})));
    answers(
        &mut t,
        &[("u2", "Running them."), ("u3", "All tests pass.")],
    );
    assert_eq!(
        t.new_msgs(),
        [
            "\u{1F5E3}\u{FE0F} run the tests",
            "Running them.",
            "All tests pass."
        ]
    );
    assert_eq!(last_msgtype(&t), "m.text");
}

const UNHEARD: &str = "I may have lost you in the call. My answers come here too. Open the call screen, or check your connection.";

/// The helper writes the protocol line `name`, and the bot reads it.
fn helper_writes(t: &mut T, rtc: &Rc<RefCell<Rtc>>, name: &str) {
    rtc.borrow_mut().lines.push(fixture(name));
    t.sync();
}

#[test]
fn answer_while_the_owner_cannot_hear_is_said_and_goes_to_the_chat() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    helper_writes(&mut t, &rtc, "not_listening");
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(texts(&said.borrow()), ["All tests pass."]);
    assert_eq!(says(&rtc).len(), 1);
    assert_eq!(t.new_msgs(), [UNHEARD, "All tests pass."]);
    assert_eq!(last_msgtype(&t), "m.text");
    assert!(t.log_lines().contains(&format!(
        "{} call helper: {}",
        t.room,
        fixture("not_listening")
    )));
    rtc.borrow_mut().lines.push(fixture("barge_in"));
    t.sync();
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(t.new_msgs(), [UNHEARD, "All tests pass."]);
}

#[test]
fn answer_after_the_owner_hears_again_is_said() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    helper_writes(&mut t, &rtc, "not_listening");
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    helper_writes(&mut t, &rtc, "listening");
    t.start = t.matrix.sent().len();
    heard(&mut t, &rtc, 2, "and the lints");
    answers(&mut t, &[("u3", "The lints pass.")]);
    assert_eq!(
        texts(&said.borrow()),
        ["All tests pass.", "The lints pass."]
    );
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn answer_from_the_machine_while_the_owner_cannot_hear_is_said_and_notifies() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    helper_writes(&mut t, &rtc, "not_listening");
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u2", "Two new mails.")]);
    t.sync();
    let timer = "From a timer of repo-wA: Two new mails.";
    assert_eq!(
        texts(&said.borrow()),
        ["From a timer of repo-wA. Two new mails."]
    );
    assert_eq!(t.new_msgs(), ["Two new mails.", UNHEARD, timer]);
    assert_eq!(last_msgtype(&t), "m.text");
}

#[test]
fn new_helper_after_the_owner_could_not_hear_sends_the_answers_to_the_call_only() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    helper_writes(&mut t, &rtc, "not_listening");
    rtc.borrow_mut().running = false;
    t.sync();
    t.advance(3.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 2);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    assert_eq!(texts(&said.borrow()), ["All tests pass."]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
}

#[test]
fn answer_under_way_when_the_owner_stops_hearing_plays_on_and_goes_to_the_chat() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", SENTENCES)]);
    assert_eq!(t.new_msgs(), Vec::<String>::new());
    let sent = rtc.borrow().sent.len();
    helper_writes(&mut t, &rtc, "not_listening");
    assert_eq!(rtc.borrow().sent.len(), sent);
    assert_eq!(t.new_msgs(), [UNHEARD, SENTENCES]);
    assert_eq!(last_msgtype(&t), "m.text");
    rtc.borrow_mut().lines.push(fixture("barge_in"));
    t.sync();
    t.event_in(None, member("PHONE", &json!({})));
    assert_eq!(t.new_msgs(), [UNHEARD, SENTENCES]);
}

#[test]
fn hint_that_the_owner_may_not_hear_comes_once_a_call() {
    let (mut t, rtc) = in_call();
    voice(&mut t);
    let hints = |t: &T| t.matrix.sent().iter().filter(|m| *m == UNHEARD).count();
    for (n, id, line) in [
        (1, "u2", "not_listening"),
        (2, "u3", "listening"),
        (3, "u4", "not_listening"),
    ] {
        helper_writes(&mut t, &rtc, line);
        heard(&mut t, &rtc, n, "run the tests");
        answers(&mut t, &[(id, "All tests pass.")]);
    }
    assert_eq!(hints(&t), 1);
    t.event_in(None, member("PHONE", &json!({})));
    t.event_in(None, member("PHONE", &element()));
    helper_writes(&mut t, &rtc, "not_listening");
    heard(&mut t, &rtc, 4, "run the tests");
    answers(&mut t, &[("u5", "All tests pass.")]);
    assert_eq!(hints(&t), 2);
}

/// A record of the spoken exchanges in `dir`, kept `keep_days`.
fn record(t: &mut T, dir: &Path, keep_days: Option<u32>) {
    t.bot.deps_mut().record = Some(Record {
        dir: dir.to_owned(),
        keep_days,
    });
}

/// The lines of the month file `month` of the record in `dir`.
fn recorded(dir: &Path, month: &str) -> Vec<Value> {
    fs::read_to_string(dir.join(format!("{month}.jsonl")))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

#[test]
fn call_is_recorded_with_its_answers() {
    let (mut t, rtc) = in_call();
    let spoken = t.dir.path().join("state").join("spoken");
    record(&mut t, &spoken, None);
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    t.poll();
    heard(&mut t, &rtc, 1, "run the tests");
    answers(
        &mut t,
        &[("u2", "Running them."), ("u3", "All tests pass.")],
    );
    heard(&mut t, &rtc, 2, "Escape.");
    heard(&mut t, &rtc, 3, "Agents.");
    let lines = recorded(&spoken, "1970-01");
    let turn = lines[0]["turn"].clone();
    assert_eq!(turn.as_str().map(str::len), Some(8));
    let secs = Duration::from_secs_f64(t.now() - 6.0).as_secs();
    let at = format!("1970-01-01T00:{:02}:{:02}Z", secs / 60, secs % 60);
    let line = |event: &str, text: &str| {
        json!({"at": at, "turn": turn, "medium": "call", "agent": "repo-wA", "cwd": "/w/a",
            "event": event, "text": text})
    };
    assert_eq!(lines[0], line("heard", "run the tests"));
    assert_eq!(lines[1], line("answered", "All tests pass."));
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[2]["became"], "esc");
    assert_eq!(lines[3]["became"], "!agents");
    assert_eq!(lines[3]["text"], "Agents.");
    assert_ne!(lines[2]["turn"], turn);
    let logged = t.log_lines().join("\n");
    assert!(!logged.contains("run the tests") && !logged.contains("All tests"));
}

#[test]
fn turn_that_ends_on_a_tool_call_records_its_last_message() {
    let (mut t, rtc) = in_call();
    let spoken = t.dir.path().join("state").join("spoken");
    record(&mut t, &spoken, None);
    t.tell("!transcript on");
    heard(&mut t, &rtc, 1, "run the tests");
    t.set("wA:p1", "working");
    t.poll();
    let tool = |t: &T, waits: bool| {
        t.answers
            .borrow_mut()
            .get_mut("wA:p1")
            .expect("a turn")
            .tool_waits = waits;
    };
    let first = [("u1", "old answer"), ("u2", "Running them.")];
    t.said("wA:p1", &first, None);
    tool(&t, true);
    t.poll();
    t.said(
        "wA:p1",
        &[first[0], first[1], ("u3", "All tests pass.")],
        None,
    );
    tool(&t, true);
    t.poll();
    tool(&t, false);
    t.set("wA:p1", "idle");
    for _ in 0..3 {
        t.poll();
    }
    assert!(t.bot.state().pending.is_empty());
    let lines = recorded(&spoken, "1970-01");
    assert_eq!(lines[1]["event"], "answered");
    assert_eq!(lines[1]["text"], "All tests pass.");
}

/// `text`, heard in one segment from the first of `words` to the last,
/// each with its start and end in ms, with the pauses `pauses`, each after
/// a word.
fn timed(text: &str, words: &[(&str, u64, u64)], pauses: &[(usize, u64)]) -> Heard {
    let span = words.first().zip(words.last()).map(|(a, b)| (a.1, b.2));
    let words = words
        .iter()
        .map(|&(word, start, end)| Word {
            word: word.into(),
            start: Some(start),
            end: Some(end),
        })
        .collect();
    let pauses = pauses
        .iter()
        .map(|&(after, ms)| Pause { after, ms })
        .collect();
    Heard {
        text: text.into(),
        words,
        pauses,
        span,
    }
}

/// A transcriber that hears each of `said` in turn.
fn hears(t: &mut T, said: Vec<Heard>) {
    let said = RefCell::new(said.into_iter());
    t.hear_by(Box::new(move |_, _| {
        let heard = said.borrow_mut().next().expect("something said");
        Ok((heard, Runs::default()))
    }));
}

#[test]
fn record_keeps_the_times_of_the_words_and_their_pauses() {
    let (mut t, rtc) = in_call();
    let dir = t.dir.path().join("record");
    record(&mut t, &dir, None);
    hears(
        &mut t,
        vec![
            timed(
                "Read the plan,",
                &[
                    ("Read", 100, 300),
                    ("the", 900, 1000),
                    ("plan,", 1000, 1300),
                ],
                &[(0, 600)],
            ),
            timed(
                "then fix it.",
                &[("then", 800, 950), ("fix", 950, 1100), ("it.", 1100, 1300)],
                &[],
            ),
            timed("Now.", &[("Now.", 200, 600)], &[(0, 300)]),
            Heard {
                text: "Again.".into(),
                words: vec![Word {
                    word: "Again.".into(),
                    start: None,
                    end: None,
                }],
                ..Heard::default()
            },
        ],
    );
    hear_long(&mut t, &rtc, 1, "", 1500);
    t.advance(2.0);
    rtc.borrow_mut().lines.push(fixture("rising"));
    t.sync();
    t.advance(3.0);
    speaking(&mut t, &rtc);
    // From the end of "plan," to the start of "then": 5 s
    hear_long(&mut t, &rtc, 2, "", 1000);
    assert_eq!(
        silent(&mut t, 2.0),
        ["Read the plan, [\u{2026} 5 s] then fix it."]
    );
    t.speak("unused");
    t.speak("unused");
    t.tell("and the lints");
    let lines = recorded(&dir, "1970-01");
    let word = |word: &str, start: u64, end: u64| json!({"word": word, "start": start, "end": end});
    assert_eq!(
        lines[0]["words"],
        json!([
            word("Read", 100, 300),
            word("the", 900, 1000),
            word("plan,", 1000, 1300),
            word("then", 6300, 6450),
            word("fix", 6450, 6600),
            word("it.", 6600, 6800),
        ])
    );
    assert_eq!(
        lines[0]["pauses"],
        json!([{"after": 0, "ms": 600}, {"after": 2, "ms": 5000}])
    );
    assert_eq!(lines[1]["medium"], "voice");
    assert_eq!(lines[1]["words"], json!([word("Now.", 200, 600)]));
    assert_eq!(lines[1]["pauses"], json!([]));
    assert_eq!(lines[2]["text"], "Again.");
    assert!(lines[2].get("words").is_none());
    assert_eq!(lines[3]["medium"], "text");
    assert!(lines[3].get("words").is_none() && lines[3].get("pauses").is_none());
    let logged = t.log_lines().join("\n");
    assert!(
        !logged.contains("6300") && !logged.contains("\"words\""),
        "{logged}"
    );
}

#[test]
fn words_count_from_the_first_utterance_with_a_time() {
    let (mut t, rtc) = in_call();
    let kept = t.dir.path().join("record");
    record(&mut t, &kept, None);
    hears(
        &mut t,
        vec![
            Heard {
                text: "Read the plan,".into(),
                ..Heard::default()
            },
            timed(
                "then fix it.",
                &[("then", 800, 950), ("it.", 950, 1300)],
                &[],
            ),
        ],
    );
    let path = dir(&rtc).join("1.wav");
    fs::write(&path, b"RIFF").expect("write");
    let end = (t.now() - 0.7) * 1000.0;
    let line = json!({"event": "heard", "path": path, "end": end});
    rtc.borrow_mut().lines.push(line.to_string());
    t.sync();
    t.advance(2.0);
    rtc.borrow_mut().lines.push(fixture("rising"));
    t.sync();
    t.advance(3.0);
    speaking(&mut t, &rtc);
    hear_long(&mut t, &rtc, 2, "", 1000);
    assert_eq!(
        silent(&mut t, 2.0),
        ["Read the plan, [\u{2026} 5 s] then fix it."]
    );
    let lines = recorded(&kept, "1970-01");
    assert_eq!(
        lines[0]["words"],
        json!([

            {"word": "then", "start": 800, "end": 950},
            {"word": "it.", "start": 950, "end": 1300},
        ])
    );
}

#[test]
fn every_turn_is_recorded_with_its_medium() {
    let mut t = T::new();
    t.clock.set(1_794_832_215.0);
    let dir = t.dir.path().join("record");
    record(&mut t, &dir, None);
    ready(&mut t);
    t.speak("run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    t.tell("and the lints");
    answers(&mut t, &[("u3", "Clean.")]);
    from_the_machine(&mut t, "Check the mail.");
    answers(&mut t, &[("u4", "Two new mails.")]);
    t.tell("!agents");
    t.tell_with(
        "what is this",
        &json!({"msgtype": "m.image", "url": "mxc://x/z", "filename": "shot.png"}),
    );
    t.files_wait();
    assert_eq!(t.herdr.raw_prompts().len(), 4);
    let lines = recorded(&dir, "2026-11");
    let events: Vec<[&str; 3]> = lines
        .iter()
        .map(|l| ["medium", "event", "text"].map(|k| l[k].as_str().unwrap_or_default()))
        .collect();
    assert_eq!(
        events,
        [
            ["voice", "heard", "run the tests"],
            ["voice", "answered", "All tests pass."],
            ["text", "heard", "and the lints"],
            ["text", "answered", "Clean."],
            ["machine", "heard", "Check the mail."],
            ["machine", "answered", "Two new mails."],
            ["text", "heard", "what is this\n\nshot.png"]
        ]
    );
    assert_eq!(lines[0]["turn"], lines[1]["turn"]);
    assert_eq!(lines[4]["turn"], lines[5]["turn"]);
    assert_ne!(lines[2]["turn"], lines[4]["turn"]);
}

#[test]
fn spoken_turn_that_ends_on_a_choice_records_its_read_out() {
    let (mut t, rtc) = in_call();
    let dir = t.dir.path().join("record");
    record(&mut t, &dir, None);
    voice(&mut t);
    heard(&mut t, &rtc, 1, "clean the build");
    asks(&mut t, None);
    let lines = recorded(&dir, "1970-01");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["event"], "answered");
    assert_eq!(lines[1]["turn"], lines[0]["turn"]);
    assert_eq!(lines[1]["text"], READ_OUT.join(" "));
}

#[test]
fn record_that_cannot_be_written_is_said_once_and_the_turn_goes_on() {
    let (mut t, rtc) = in_call();
    let blocked = t.dir.path().join("a file");
    fs::write(&blocked, "").expect("written");
    record(&mut t, &blocked.join("spoken"), None);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    heard(&mut t, &rtc, 2, "run them again");
    assert_eq!(t.prompts(), ["run the tests", "run them again"]);
    let said = t.new_msgs();
    let failed = said
        .iter()
        .filter(|m| m.starts_with("Could not record what you said: "))
        .count();
    assert_eq!(failed, 1, "{said:?}");
    let errors = t
        .log_lines()
        .iter()
        .filter(|l| l.starts_with("error: record: "))
        .count();
    assert_eq!(errors, 3);
    assert!(t.bot.state().pending.contains_key("wA:p1"));
}

#[test]
fn record_keeps_a_line_for_its_days() {
    let mut t = T::new();
    t.clock.set(1_794_832_215.0);
    let spoken = t.dir.path().join("spoken");
    record(&mut t, &spoken, Some(2));
    ready(&mut t);
    t.speak("run the tests");
    answers(&mut t, &[("u2", "All tests pass.")]);
    t.bot.tick().expect("tick");
    t.advance(86_400.0);
    t.speak("and the lints");
    t.bot.tick().expect("tick");
    assert_eq!(recorded(&spoken, "2026-11").len(), 3);
    t.advance(86_400.0 + 3600.0);
    t.bot.tick().expect("tick");
    let lines = recorded(&spoken, "2026-11");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["text"], "and the lints");
    t.advance(86_400.0);
    t.bot.tick().expect("tick");
    assert!(!spoken.join("2026-11.jsonl").exists());
}

mod keyword;
mod music;
