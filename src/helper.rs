//! The helper that carries the audio of a call: a program that the bot
//! hands the URL of the media server and a token, one JSON line on its
//! stdin.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Result;
use crate::state::Listen;

/// How long the helper may take to quit before it is killed
const GRACE: Duration = Duration::from_secs(2);
/// The variables of the bot's environment the helper gets
const KEPT: [&str; 3] = ["PATH", "HOME", "LANG"];

/// The first line to the helper: the media server, its token, the start
/// of the owner's identity, `<user id>:`, the directory of the call's
/// audio, and how far below what it plays its echo can be heard, in dB.
/// In keyword mode, it hears only after the keyword: its tokens, none when
/// the agent has none, and the helper then hears nothing; the directory of
/// the model, the score at which the spotter hears it, from 0 to 1, and
/// the quiet in ms after which the window closes. The ms that speech well
/// over the echo takes to stop what plays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Join {
    pub url: String,
    pub token: String,
    pub owner: String,
    pub dir: PathBuf,
    pub echo_coupling: f64,
    pub listen: Listen,
    pub keyword: Option<String>,
    pub keyword_model: Option<PathBuf>,
    pub keyword_threshold: f64,
    pub follow_ms: u64,
    pub hush_ms: u64,
}

/// A tone the helper plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// The agent works
    Working,
    /// The voice cannot say what the bot has to say
    Failed,
    /// A line of the bot follows, not of the agent
    Notice,
    /// A step that the call announced is done
    Done,
}

/// What the helper does with the music.
#[derive(Clone, Debug, PartialEq)]
pub enum Music {
    /// Play this wav of the call's directory under the voice, in place of
    /// the music before
    Play(PathBuf),
    /// Pause it, and keep its place
    Pause,
    /// Play it on from its place
    Resume,
    /// Drop it
    Stop,
}

/// A line to the helper after the join line.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Play this wav of the call's directory
    Say(PathBuf),
    /// Play a tone
    Cue(Tone),
    Music(Music),
    /// Stop what it plays, and drop what waits
    Hush,
    /// Hear all, or only after this keyword, tokens of the model
    Listen(Listen, Option<String>),
    /// Close the window
    Sleep,
    /// Open the window for the follow-up, without the wake
    Follow,
    /// Leave the room and exit
    Quit,
}

impl Command {
    /// The line as the helper reads it.
    #[must_use]
    pub fn line(&self) -> Value {
        match self {
            Self::Listen(Listen::Open, _) => json!({"listen": "open"}),
            Self::Listen(Listen::Keyword, keyword) => {
                json!({"listen": "keyword", "keyword": keyword})
            }
            Self::Sleep => json!({"sleep": true}),
            Self::Follow => json!({"follow": true}),
            Self::Say(path) => json!({"say": path}),
            Self::Cue(Tone::Working) => json!({"cue": "working"}),
            Self::Cue(Tone::Failed) => json!({"cue": "failed"}),
            Self::Cue(Tone::Notice) => json!({"cue": "notice"}),
            Self::Cue(Tone::Done) => json!({"cue": "done"}),
            Self::Music(Music::Play(path)) => json!({"music": path}),
            Self::Music(Music::Pause) => json!({"music": "pause"}),
            Self::Music(Music::Resume) => json!({"music": "resume"}),
            Self::Music(Music::Stop) => json!({"music": "stop"}),
            Self::Hush => json!({"hush": true}),
            Self::Quit => json!({"quit": true}),
        }
    }
}

/// A line of the helper. Times are in ms since 1970.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// It joined the room: the silence that ends an utterance, and the
    /// longest utterance, in ms
    Joined {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_ms: Option<u64>,
    },
    /// The participants beside the helper, the owner too, and those of
    /// them who are not the owner
    Participants {
        count: u64,
        #[serde(default)]
        strangers: u64,
    },
    /// It hears this participant, the owner
    Participant {
        identity: String,
    },
    /// A sound of the owner rises, which may become speech
    Rising,
    /// That sound fizzled out before it became speech
    Fizzled,
    /// The owner started to speak
    Speaking,
    /// The wav of one utterance, its length in ms, the time of its last
    /// sound and of the line
    Heard {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<f64>,
    },
    /// The utterance under way is lost: no `heard` line follows
    Lost,
    /// The owner spoke over what it plays, which plays ducked until his
    /// utterance ends
    BargeIn,
    /// He spoke over it long enough that it stopped what it played, and
    /// dropped what waited: his voiced ms since he started to, the echo of
    /// what it played too
    Hushed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voiced: Option<u64>,
        /// How far below what it plays its echo is heard, and the level
        /// that his speech passed, in dB
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coupling: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gate: Option<f64>,
        /// The level of his steps that passed the gate, and their mean
        /// margin over it, in dB
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        margin: Option<f64>,
        /// While it played ducked, the gate of what it played then, in dB
        #[serde(default, skip_serializing_if = "Option::is_none")]
        now: Option<f64>,
        /// When it stopped, in ms since 1970
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<f64>,
    },
    /// In keyword mode, asleep, he spoke over it long enough that it
    /// stopped what it played, dropped what waited and paused the music, as
    /// for `Hushed`: it kept nothing of what he said
    Quieted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voiced: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coupling: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gate: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<f64>,
    },
    /// It played this wav of a Say line to its end
    Said {
        path: PathBuf,
    },
    /// It cannot play this wav of a Say line
    Failed {
        path: PathBuf,
    },
    /// The music of this wav played to its end
    MusicEnded {
        path: PathBuf,
    },
    /// It cannot play the music of this wav, or it stopped it: `stranger`
    /// while someone beside the owner is in the room
    MusicFailed {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Error {
        message: String,
    },
    /// The media server lost the helper, which joins again
    Reconnecting,
    Reconnected,
    /// The owner may hear the call again
    Listening,
    /// The owner cannot hear the call: each connection of his is lost
    NotListening,
    /// In keyword mode, he said the keyword, and the window opened
    Woke {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<f64>,
    },
    /// The window closed: after the follow-up of quiet, at its limit, or as
    /// the bot said
    Slept {
        why: String,
    },
    /// In keyword mode, the spotter cannot load, and it hears nothing
    SpotterFailed {
        message: String,
    },
    /// The media server rates the connection of this participant of the
    /// owner anew
    Quality {
        participant: String,
        quality: String,
    },
    /// It left the room
    Left,
}

/// A running helper.
pub trait Helper {
    /// The lines it wrote since the last look.
    fn lines(&mut self) -> Vec<String>;
    fn running(&mut self) -> bool;
    /// Writes `command` to it.
    ///
    /// # Errors
    /// When it takes no more input.
    fn send(&mut self, command: &Command) -> std::io::Result<()>;
    /// Asks it to quit, and kills it after a grace.
    fn stop(&mut self);
}

/// POSTs JSON to a service off the homeserver; its answer
pub type Post = Box<dyn Fn(&str, &Value) -> Result<Value>>;
/// Starts the helper with its join line
pub type Start = Box<dyn Fn(&Join) -> Result<Box<dyn Helper>>>;

/// The silence that ends an utterance in the helper
pub const UTTERANCE_END: Duration = Duration::from_millis(700);
/// The longest utterance of the helper, by default
pub const UTTERANCE_MAX: Duration = Duration::from_mins(1);
/// The silence after which what the owner said goes to the agent, by
/// default
pub const SILENCE: Duration = Duration::from_millis(1500);
/// The silence after which what the owner said goes to the agent when it
/// ends with no full stop, by default
pub const UNFINISHED_SILENCE: Duration = Duration::from_secs(3);
/// The longest silence that can be set
pub const SILENCE_MAX: Duration = Duration::from_secs(10);
/// How far below what the helper plays its echo can be heard in the
/// owner's audio, in dB, by default, and the bounds of that
pub const ECHO_COUPLING: f64 = -15.0;
pub const ECHO_COUPLING_MIN: f64 = -40.0;
pub const ECHO_COUPLING_MAX: f64 = 0.0;
/// The quiet after which the window of keyword mode closes, by default,
/// and the bounds of that
pub const FOLLOW_UP: Duration = Duration::from_secs(8);
pub const FOLLOW_UP_MIN: Duration = Duration::from_secs(2);
pub const FOLLOW_UP_MAX: Duration = Duration::from_mins(1);
/// The score at which the helper hears the keyword, from 0 to 1, by
/// default
pub const KEYWORD_THRESHOLD: f64 = 0.25;
/// How long speech well over the echo takes to stop what the helper
/// plays, by default, and the bounds of that
pub const HUSH: Duration = Duration::from_millis(250);
pub const HUSH_MIN: Duration = Duration::from_millis(100);
pub const HUSH_MAX: Duration = Duration::from_millis(600);

/// What the bot needs to join a call.
pub struct Calls {
    /// The authorization service of the media server that a call may
    /// name
    pub service: String,
    pub post: Post,
    pub start: Start,
    pub keep: Keep,
    /// The silence after which what the owner said goes to the agent
    pub silence: Duration,
    /// The same after a text that ends with no full stop
    pub unfinished_silence: Duration,
    /// How far below what the helper plays its echo can be heard, in dB
    pub echo_coupling: f64,
    /// The directory of the keyword model; none leaves keyword mode deaf
    pub keyword_model: Option<PathBuf>,
    /// The score at which the helper hears the keyword, from 0 to 1
    pub keyword_threshold: f64,
    /// The quiet after which the window of keyword mode closes
    pub follow_up: Duration,
    /// How long speech well over the echo takes to stop what the helper
    /// plays
    pub hush: Duration,
}

/// Puts off a delayed leave on a timer of its own, so slow work of the bot
/// does not end its membership; it stops when dropped.
pub trait Keepalive {
    /// The failures to put it off since the last look.
    fn failures(&mut self) -> Vec<crate::Error>;
}

/// Starts a keepalive of the delayed leave with this id of the membership
/// of this user of an own chat; of the bot's for none
pub type Keep = Box<dyn Fn(&str, Option<&str>) -> Box<dyn Keepalive>>;

/// A thread that runs `restart` every `every` until it is dropped.
struct Timer {
    /// Dropped, it ends the thread's wait
    _stop: Sender<()>,
    failures: Receiver<crate::Error>,
}

impl Keepalive for Timer {
    fn failures(&mut self) -> Vec<crate::Error> {
        self.failures.try_iter().collect()
    }
}

/// Runs `restart` every `every` on a thread of its own, until the
/// keepalive is dropped.
pub fn keep_alive(
    every: Duration,
    mut restart: impl FnMut() -> Result<()> + Send + 'static,
) -> Box<dyn Keepalive> {
    let (stop, stopped) = mpsc::channel::<()>();
    let (failed, failures) = mpsc::channel();
    thread::spawn(move || {
        while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(every) {
            if let Err(err) = restart()
                && failed.send(err).is_err()
            {
                break;
            }
        }
    });
    Box::new(Timer {
        _stop: stop,
        failures,
    })
}

/// A helper process.
pub struct Process {
    child: std::process::Child,
    /// The lines for its stdin, which a thread writes, so a helper that
    /// reads nothing blocks no one
    input: Option<Sender<String>>,
    lines: Receiver<String>,
}

/// Starts `program` with `first` on its stdin. It gets no variable of the
/// bot's environment but `KEPT`, so no Matrix token. Each line it writes
/// sends `wake`.
///
/// # Errors
/// When the program cannot be started or takes no input.
pub fn spawn(program: &Path, first: &Join, wake: Sender<()>) -> Result<Box<dyn Helper>> {
    let first = serde_json::to_string(first)?;
    let mut command = std::process::Command::new(program);
    command.env_clear();
    for name in KEPT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take();
    if let Some(input) = &mut stdin
        && let Err(err) = writeln!(input, "{first}").and_then(|()| input.flush())
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err.into());
    }
    let (input, queued) = mpsc::channel::<String>();
    if let Some(mut stdin) = stdin {
        thread::spawn(move || {
            for line in queued {
                if writeln!(stdin, "{line}").is_err() {
                    break;
                }
            }
        });
    }
    let (tx, lines) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(std::io::Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
                let _ = wake.send(());
            }
        });
    }
    Ok(Box::new(Process {
        child,
        input: Some(input),
        lines,
    }))
}

impl Helper for Process {
    fn lines(&mut self) -> Vec<String> {
        self.lines.try_iter().collect()
    }

    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send(&mut self, command: &Command) -> std::io::Result<()> {
        self.input
            .as_ref()
            .and_then(|input| input.send(command.line().to_string()).ok())
            .ok_or_else(|| std::io::ErrorKind::BrokenPipe.into())
    }

    fn stop(&mut self) {
        if let Some(input) = self.input.take() {
            let _ = input.send(Command::Quit.line().to_string());
        }
        let deadline = Instant::now() + GRACE;
        while Instant::now() < deadline {
            if !self.running() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::*;
    use crate::testutil::TempDir;

    /// The fixture of the protocol line `name`, which the helper's tests
    /// read too.
    fn fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/helper")
            .join(format!("{name}.json"));
        std::fs::read_to_string(path)
            .expect("a fixture")
            .trim_end()
            .to_owned()
    }

    #[test]
    fn helper_gets_its_first_line_then_quit_and_each_line_back_wakes_the_loop() {
        let (wake, woken) = mpsc::channel();
        let mut helper = spawn(Path::new("cat"), &join(), wake).expect("start");
        assert!(helper.running());
        helper
            .send(&Command::Say("/d/say-1.wav".into()))
            .expect("sent");
        helper.send(&Command::Cue(Tone::Working)).expect("sent");
        helper.send(&Command::Cue(Tone::Failed)).expect("sent");
        helper.send(&Command::Cue(Tone::Notice)).expect("sent");
        helper.send(&Command::Cue(Tone::Done)).expect("sent");
        helper
            .send(&Command::Music(Music::Play("/d/music-1.wav".into())))
            .expect("sent");
        for music in [Music::Pause, Music::Resume, Music::Stop] {
            helper.send(&Command::Music(music)).expect("sent");
        }
        helper.send(&Command::Hush).expect("sent");
        let keyword = Some("▁HE Y ▁NO RA".to_owned());
        for command in [
            Command::Listen(Listen::Keyword, keyword),
            Command::Listen(Listen::Open, None),
            Command::Sleep,
            Command::Follow,
        ] {
            helper.send(&command).expect("sent");
        }
        helper.stop();
        assert!(!helper.running());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < 16 && Instant::now() < deadline {
            got.extend(helper.lines());
            thread::sleep(Duration::from_millis(10));
        }
        let lines = [
            "join",
            "say",
            "cue",
            "cue_failed",
            "cue_notice",
            "cue_done",
            "music",
            "music_pause",
            "music_resume",
            "music_stop",
            "hush",
            "listen",
            "listen_open",
            "sleep",
            "follow",
            "quit",
        ];
        assert_eq!(got, lines.map(fixture));
        for line in lines {
            woken
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("no wake for {line}"));
        }
    }

    #[test]
    fn each_line_of_the_helper_is_read() {
        let events = [
            (
                "joined",
                Event::Joined {
                    end_ms: Some(700),
                    max_ms: Some(60_000),
                },
            ),
            (
                "participants",
                Event::Participants {
                    count: 1,
                    strangers: 0,
                },
            ),
            (
                "participant",
                Event::Participant {
                    identity: "@alice:example.org:PHONE".into(),
                },
            ),
            ("rising", Event::Rising),
            ("fizzled", Event::Fizzled),
            ("speaking", Event::Speaking),
            (
                "heard",
                Event::Heard {
                    path: "/d/1.wav".into(),
                    ms: Some(1200),
                    end: Some(1_700_000_000_000.0),
                    at: Some(1_700_000_000_700.0),
                },
            ),
            ("lost", Event::Lost),
            ("barge_in", Event::BargeIn),
            (
                "said",
                Event::Said {
                    path: "/d/say-1.wav".into(),
                },
            ),
            (
                "failed",
                Event::Failed {
                    path: "/d/say-1.wav".into(),
                },
            ),
            (
                "music_ended",
                Event::MusicEnded {
                    path: "/d/music-1.wav".into(),
                },
            ),
            (
                "music_failed",
                Event::MusicFailed {
                    path: "/d/music-1.wav".into(),
                    reason: None,
                },
            ),
            (
                "music_failed_stranger",
                Event::MusicFailed {
                    path: "/d/music-1.wav".into(),
                    reason: Some("stranger".into()),
                },
            ),
            (
                "error",
                Event::Error {
                    message: "join the room: timed out".into(),
                },
            ),
            ("reconnecting", Event::Reconnecting),
            ("reconnected", Event::Reconnected),
            ("not_listening", Event::NotListening),
            ("listening", Event::Listening),
            (
                "quality",
                Event::Quality {
                    participant: "@alice:example.org:PHONE".into(),
                    quality: "lost".into(),
                },
            ),
            ("left", Event::Left),
        ];
        for (name, event) in events {
            let read: Event = serde_json::from_str(&fixture(name)).expect(name);
            assert_eq!(read, event, "{name}");
        }
    }

    #[test]
    fn hushed_line_of_the_helper_is_read() {
        let hushed = Event::Hushed {
            voiced: Some(610),
            coupling: Some(-15.0),
            gate: Some(-17.0),
            level: Some(-12.0),
            margin: Some(5.0),
            now: Some(-29.0),
            at: Some(1_700_000_000_000.0),
        };
        let read: Event = serde_json::from_str(&fixture("hushed")).expect("hushed");
        assert_eq!(read, hushed);
    }

    #[test]
    fn keyword_lines_of_the_helper_are_read() {
        let woke = Event::Woke {
            at: Some(1_700_000_000_000.0),
        };
        let slept = Event::Slept {
            why: "quiet".into(),
        };
        let failed = Event::SpotterFailed {
            message: "the keyword spotter: the keyword has the token ▁XX, which the model does \
                      not know"
                .into(),
        };
        let quieted = Event::Quieted {
            voiced: Some(610),
            coupling: Some(-15.0),
            gate: Some(-17.0),
            level: Some(-12.0),
            at: Some(1_700_000_000_000.0),
        };
        for (name, event) in [
            ("woke", woke),
            ("slept", slept),
            ("spotter_failed", failed),
            ("quieted", quieted),
        ] {
            let read: Event = serde_json::from_str(&fixture(name)).expect(name);
            assert_eq!(read, event, "{name}");
        }
    }

    #[test]
    fn keepalive_restarts_on_its_own_while_the_caller_is_busy_until_dropped() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        let mut keepalive = keep_alive(Duration::from_millis(10), move || {
            if counted.fetch_add(1, Ordering::SeqCst) == 1 {
                return Err(crate::Error::Tool("down".into()));
            }
            Ok(())
        });
        thread::sleep(Duration::from_millis(200));
        assert!(runs.load(Ordering::SeqCst) >= 5, "{runs:?}");
        let failures = keepalive.failures();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].to_string(), "down");
        drop(keepalive);
        thread::sleep(Duration::from_millis(30));
        let stopped = runs.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(runs.load(Ordering::SeqCst), stopped);
    }

    #[test]
    fn utterance_ends_after_the_silence_the_helper_says() {
        let joined: Value = serde_json::from_str(&fixture("joined")).expect("joined");
        assert_eq!(
            joined["end_ms"].as_u64().map(Duration::from_millis),
            Some(UTTERANCE_END)
        );
        assert_eq!(
            joined["max_ms"].as_u64().map(Duration::from_millis),
            Some(UTTERANCE_MAX)
        );
    }

    fn join() -> Join {
        serde_json::from_str(&fixture("join")).expect("a join line")
    }

    /// A program in `dir` that runs `script` in `sh`.
    fn program(dir: &TempDir, script: &str) -> PathBuf {
        let path = dir.path().join("helper");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    /// Starts `program`. A test that forks meanwhile holds the program
    /// open for writing until its exec, and Linux refuses to run it then.
    fn start(program: &Path, first: &Join) -> Box<dyn Helper> {
        for _ in 0..100 {
            match spawn(program, first, mpsc::channel().0) {
                Err(crate::Error::Io(err))
                    if err.kind() == std::io::ErrorKind::ExecutableFileBusy =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                started => return started.expect("start"),
            }
        }
        panic!("{} stays busy", program.display());
    }

    #[test]
    fn helper_gets_no_variable_but_the_kept_ones() {
        let dir = TempDir::new();
        let mut helper = start(&program(&dir, "env\ncat >/dev/null"), &join());
        helper.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut names = Vec::new();
        while helper.running() || Instant::now() < deadline && names.is_empty() {
            names.extend(helper.lines());
            thread::sleep(Duration::from_millis(10));
        }
        names.extend(helper.lines());
        let names: Vec<String> = names
            .iter()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_owned()))
            .collect();
        // sh sets these itself
        let shell = ["PWD", "SHLVL", "_", "OLDPWD"];
        assert!(names.iter().any(|n| n == "PATH"), "{names:?}");
        assert!(
            names
                .iter()
                .all(|n| KEPT.contains(&n.as_str()) || shell.contains(&n.as_str())),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n == "HERDR_MATRIX_TOKEN"));
    }

    #[test]
    fn helper_that_reads_nothing_blocks_no_send_and_stops_after_the_grace() {
        let dir = TempDir::new();
        let path = program(&dir, "exec sleep 10");
        let (done, took) = mpsc::channel();
        thread::spawn(move || {
            let mut helper = start(&path, &join());
            let started = Instant::now();
            let line = Command::Say("x".repeat(4096).into());
            for _ in 0..64 {
                let _ = helper.send(&line);
            }
            helper.stop();
            let _ = done.send((started.elapsed(), helper.running()));
        });
        let (took, running) = took.recv_timeout(GRACE * 3).expect("stopped");
        assert!(took < GRACE + Duration::from_secs(1), "{took:?}");
        assert!(!running);
    }
}
