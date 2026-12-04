//! Bot-side latency of a turn's end: from a pi agent going idle with its
//! answer written to the `PUT /send` of that answer. herdr and the
//! homeserver are fakes; each herdr call takes 8 ms, and the homeserver
//! holds `/sync` for its timeout and answers early after any `PUT`, as
//! Synapse does for the bot's own typing.
//!
//! With `call`, the bot is in a call in the chat, and the latency ends at
//! the Say line of the answer's sentence to the call helper. The helper and
//! the voice are fakes; the voice makes each sentence at once. The run also
//! says how often the bot reads the helper's lines while the agent works.
//!
//! `cargo run --example latency -- [turns] [call]`

use std::cell::RefCell;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use herdr_matrix::bot::{Bot, Deps, Sentence};
use herdr_matrix::helper::{
    Calls, Command, ECHO_COUPLING, FOLLOW_UP, HUSH, Helper, KEYWORD_THRESHOLD, Keepalive, SILENCE,
    UNFINISHED_SILENCE,
};
use herdr_matrix::herdr::Herdr;
use herdr_matrix::kind;
use herdr_matrix::matrix::{CALL_MEMBER, Matrix, Source, SyncThreads};
use herdr_matrix::state::{State, Store};
use herdr_matrix::worker::Worker;
use herdr_matrix::{Error, Result};
use serde_json::{Value, json};

const OWNER: &str = "@o:e.org";
const ROOM: &str = "!r:e.org";
const SERVICE: &str = "https://lk.e.org";

#[derive(Default)]
struct Shared {
    status: String,
    prompted: usize,
    inbox: Vec<Value>,
    put_since_sync: bool,
    sends: Vec<(Instant, String)>,
    /// When each Say line went to the call helper, and the sentence of its
    /// wav
    says: Vec<(Instant, String)>,
    /// The longest and the total time between two reads of the helper's
    /// lines while the agent works, and their count
    gaps: (Duration, Duration, u32),
    last_lines: Option<Instant>,
    joined: bool,
    herdr_calls: usize,
    syncs: usize,
    typing: usize,
}

#[derive(Clone, Default)]
struct S(Arc<Mutex<Shared>>);

impl S {
    fn get(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// About what a call of herdr's command line takes: a process, and a
/// request on its socket
const HERDR_TAKES: Duration = Duration::from_millis(8);

struct FakeHerdr(S);

impl Herdr for FakeHerdr {
    fn run(&mut self, args: &[&str]) -> Result<(i32, String)> {
        thread::sleep(HERDR_TAKES);
        let mut s = self.0.get();
        s.herdr_calls += 1;
        Ok(match (args[0], args.get(1).copied().unwrap_or_default()) {
            ("agent", "list") => (
                0,
                json!({"result": {"agents": [{"pane_id": "w:p", "workspace_id": "w",
                    "agent_status": s.status, "agent": "pi", "cwd": "/w/a"}]}})
                .to_string(),
            ),
            ("workspace", "list") => (
                0,
                json!({"result": {"workspaces": [{"workspace_id": "w", "label": "w"}]}})
                    .to_string(),
            ),
            ("agent", "prompt") => {
                s.status = "working".into();
                s.prompted += 1;
                (0, "{}".into())
            }
            _ => (0, "{}".into()),
        })
    }
}

struct FakeMatrix(S);

impl FakeMatrix {
    fn sync(&self, wait: Duration) -> Value {
        let start = Instant::now();
        loop {
            {
                let mut s = self.0.get();
                if !s.inbox.is_empty() || s.put_since_sync || start.elapsed() >= wait {
                    s.put_since_sync = false;
                    s.syncs += 1;
                    let events: Vec<Value> = s.inbox.drain(..).collect();
                    return json!({"next_batch": "n",
                        "rooms": {"join": {ROOM: {"timeline": {"events": events}}}}});
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Matrix for FakeMatrix {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, &str)],
        _: Duration,
    ) -> Result<Value> {
        if path == "/sync" {
            let wait = query
                .iter()
                .find(|(k, _)| *k == "timeout")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or_default();
            return Ok(self.sync(Duration::from_millis(wait)));
        }
        let mut s = self.0.get();
        if method == "PUT" {
            s.put_since_sync = true;
        }
        if path.contains("/typing/") {
            s.typing += 1;
        }
        if path.contains("/send/") {
            let text = body.and_then(|b| b["body"].as_str()).unwrap_or_default();
            s.sends.push((Instant::now(), text.to_owned()));
            return Ok(json!({"event_id": format!("$e{}", s.sends.len())}));
        }
        Ok(match path {
            "/createRoom" => json!({"room_id": ROOM}),
            "/account/whoami" => json!({"user_id": "@b:e.org"}),
            _ => json!({}),
        })
    }

    fn upload(&mut self, _: &mut dyn Source, _: u64, _: &str) -> Result<String> {
        Ok("mxc://x/y".into())
    }

    fn download(&mut self, _: &str, _: &mut dyn std::io::Write) -> Result<()> {
        Ok(())
    }

    fn upload_limit(&mut self) -> Result<Option<u64>> {
        Ok(None)
    }

    fn next_txn(&mut self) -> String {
        format!("{:?}", Instant::now())
    }
}

/// A call helper that joins at once, and says each wav at once.
struct FakeHelper {
    s: S,
    lines: Vec<String>,
}

impl Helper for FakeHelper {
    fn lines(&mut self) -> Vec<String> {
        let now = Instant::now();
        let mut s = self.s.get();
        if let Some(last) = s.last_lines.replace(now)
            && s.status == "working"
        {
            let gap = now - last;
            let (max, total, count) = &mut s.gaps;
            *max = (*max).max(gap);
            *total += gap;
            *count += 1;
        }
        std::mem::take(&mut self.lines)
    }

    fn running(&mut self) -> bool {
        true
    }

    fn send(&mut self, command: &Command) -> std::io::Result<()> {
        if let Command::Say(path) = command {
            let sentence = String::from_utf8_lossy(&fs::read(path)?).into_owned();
            self.s.get().says.push((Instant::now(), sentence));
            self.lines
                .push(json!({"event": "said", "path": path}).to_string());
        }
        Ok(())
    }

    fn stop(&mut self) {}
}

struct NoFailures;

impl Keepalive for NoFailures {
    fn failures(&mut self) -> Vec<Error> {
        Vec::new()
    }
}

/// What puts the bot in a call: the fake helper, and a fake voice that
/// wakes the loop with each sentence.
fn calls(s: &S, deps: &mut Deps, wake: &mpsc::Sender<()>) {
    let started = s.clone();
    deps.calls = Some(Calls {
        service: SERVICE.into(),
        post: Box::new(|_, _| Ok(json!({"url": "wss://sfu.e.org", "jwt": "J"}))),
        start: Box::new(move |_| {
            started.get().joined = true;
            let joined = json!({"event": "joined", "room": ROOM, "identity": "@b:e.org:CALL",
                "end_ms": 700, "max_ms": 60000});
            Ok(Box::new(FakeHelper {
                s: started.clone(),
                lines: vec![joined.to_string()],
            }) as Box<dyn Helper>)
        }),
        keep: Box::new(|_, _| Box::new(NoFailures)),
        silence: SILENCE,
        unfinished_silence: UNFINISHED_SILENCE,
        echo_coupling: ECHO_COUPLING,
        keyword_model: None,
        keyword_threshold: KEYWORD_THRESHOLD,
        follow_up: FOLLOW_UP,
        hush: HUSH,
    });
    deps.voice = Some(Box::new(Worker::spawn(
        wake.clone(),
        || |(sentence, _): Sentence| (Ok((sentence.into_bytes(), 1000)), 0.0),
        |why| (Err(Error::Tool(why)), 0.0),
    )));
}

/// The owner's membership of a call in the chat.
fn member() -> Value {
    json!({"type": CALL_MEMBER, "state_key": format!("_{OWNER}_PHONE_m.call"),
        "sender": OWNER, "event_id": "$call", "origin_server_ts": now_ms(),
        "content": {"application": "m.call", "call_id": "", "scope": "m.room",
            "device_id": "PHONE",
            "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
            "foci_preferred": [{"type": "livekit", "livekit_service_url": SERVICE,
                "livekit_alias": ROOM}],
            "expires": 14_400_000, "m.call.intent": "audio"}})
}

/// A line of a pi session file.
fn line(role: &str, id: &str, text: &str) -> String {
    json!({"type": "message", "id": id, "parentId": null, "timestamp": "2026-11-18T18:06:58.776Z",
           "message": {"role": role, "content": [{"type": "text", "text": text}]}})
    .to_string()
        + "\n"
}

fn append(path: &Path, text: &str) {
    fs::File::options()
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .expect("append");
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// Runs `turns` turns of a pi agent, each after a random 0.8 to 4.3 s of
/// work, and prints the latency and the calls of each; in a call when
/// `call`.
fn drive(s: &S, session: &Path, turns: usize, call: bool) {
    thread::sleep(Duration::from_secs(4));
    if call {
        s.get().inbox.push(member());
        while !s.get().joined {
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_secs(2));
    }
    let end = if call { "first Say" } else { "PUT /send" };
    let mut latencies = Vec::new();
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    for k in 1..=turns {
        s.get()
            .inbox
            .push(json!({"type": "m.room.message", "sender": OWNER,
            "event_id": format!("$in{k}"), "origin_server_ts": now_ms(),
            "content": {"msgtype": "m.text", "body": format!("go {k}")}}));
        while s.get().prompted < k {
            thread::sleep(Duration::from_millis(2));
        }
        append(session, &line("user", &format!("u{k}"), "go"));
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        thread::sleep(Duration::from_millis(800 + seed % 3500));
        let want = format!("answer {k}");
        let (idle, calls, syncs, typing) = {
            let mut s = s.get();
            append(session, &line("assistant", &format!("a{k}"), &want));
            s.status = "idle".into();
            (Instant::now(), s.herdr_calls, s.syncs, s.typing)
        };
        let posted = loop {
            let s = s.get();
            let said = if call { &s.says } else { &s.sends };
            let at = said.iter().find(|(_, b)| *b == want).map(|(at, _)| *at);
            if let Some(at) = at {
                break at;
            }
            drop(s);
            thread::sleep(Duration::from_millis(1));
        };
        let ms = (posted - idle).as_millis();
        let now = s.get();
        println!(
            "turn {k}: idle -> {end} {ms:>5} ms (herdr calls {}, syncs {}, typing PUTs {})",
            now.herdr_calls - calls,
            now.syncs - syncs,
            now.typing - typing,
        );
        latencies.push(ms);
    }
    latencies.sort_unstable();
    let mean = latencies.iter().sum::<u128>() / latencies.len().max(1) as u128;
    println!(
        "latency over {turns} turns: min {} mean {mean} max {} ms",
        latencies.first().unwrap_or(&0),
        latencies.last().unwrap_or(&0),
    );
    let s = s.get();
    println!(
        "totals: herdr calls {}, syncs {}, typing PUTs {}",
        s.herdr_calls, s.syncs, s.typing
    );
    let (max, total, count) = s.gaps;
    if count > 0 {
        println!(
            "helper lines read while the agent works: every {} ms on average, {} ms apart at most",
            (total / count).as_millis(),
            max.as_millis(),
        );
    }
}

fn main() {
    let turns: usize = std::env::args()
        .nth(1)
        .map_or(10, |n| n.parse().expect("a number of turns"));
    let call = std::env::args().nth(2).is_some_and(|a| a == "call");
    let dir = std::env::temp_dir().join(format!("herdr-matrix-latency-{}", std::process::id()));
    let home = dir.join("home");
    let session = home.join(".pi/agent/sessions/--w-a--/s.jsonl");
    fs::create_dir_all(session.parent().expect("a directory")).expect("mkdir");
    fs::write(
        &session,
        line("user", "u0", "hi") + &line("assistant", "a0", "old"),
    )
    .expect("write");
    let s = S::default();
    s.get().status = "idle".into();
    let (wake, woken) = mpsc::channel();
    let syncs = {
        let s = s.clone();
        SyncThreads::new(
            Arc::new(move || Box::new(FakeMatrix(s.clone()))),
            wake.clone(),
        )
    };
    let mut deps = Deps {
        owner: OWNER.into(),
        herdr: Box::new(FakeHerdr(s.clone())),
        answer: {
            let mut records = kind::Records::new(Box::new(|_| None), home);
            Box::new(move |ask| records.read(ask))
        },
        log: Box::new(|_| {}),
        files: dir.join("files"),
        ..Deps::default()
    };
    if call {
        calls(&s, &mut deps, &wake);
    }
    let bot = RefCell::new(Bot::new(
        Box::new(FakeMatrix(s.clone())),
        Box::new(syncs),
        Store::new(dir.join("state.json")),
        State::default(),
        deps,
    ));
    let driver = {
        let s = s.clone();
        thread::spawn(move || drive(&s, &session, turns, call))
    };
    let (started, stop) = (Instant::now(), AtomicBool::new(false));
    herdr_matrix::app::serve(
        &mut || bot.borrow_mut().tick(),
        &mut || bot.borrow_mut().call_step(),
        &mut || bot.borrow_mut().pace(),
        &|line| eprintln!("{line}"),
        &mut |wait| !driver.is_finished() && herdr_matrix::app::nap(wait, &stop, &woken),
        &|| started.elapsed(),
    );
    driver.join().expect("the driver");
    let _ = fs::remove_dir_all(&dir);
}
