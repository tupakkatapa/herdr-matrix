//! The helper that carries the audio of a call: a program that the bot
//! hands the URL of the media server and a token, one JSON line on its
//! stdin.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::Result;

/// How long the helper may take to quit before it is killed
const GRACE: Duration = Duration::from_secs(2);
/// The variables of the bot's environment the helper gets
const KEPT: [&str; 3] = ["PATH", "HOME", "LANG"];

/// A running helper.
pub trait Helper {
    /// The lines it wrote since the last look.
    fn lines(&mut self) -> Vec<String>;
    fn running(&mut self) -> bool;
    /// Writes `line` to it.
    ///
    /// # Errors
    /// When it takes no more input.
    fn send(&mut self, line: &Value) -> std::io::Result<()>;
    /// Asks it to quit, and kills it after a grace.
    fn stop(&mut self);
}

/// POSTs JSON to a service off the homeserver; its answer
pub type Post = Box<dyn Fn(&str, &Value) -> Result<Value>>;
/// Starts the helper with its first line
pub type Start = Box<dyn Fn(&Value) -> Result<Box<dyn Helper>>>;

/// What the bot needs to join a call.
pub struct Calls {
    /// The authorization service of the media server that a call may
    /// name; none refuses every call
    pub service: Option<String>,
    pub post: Post,
    pub start: Start,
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
/// bot's environment but `KEPT`, so no Matrix token.
///
/// # Errors
/// When the program cannot be started or takes no input.
pub fn spawn(program: &Path, first: &Value) -> Result<Box<dyn Helper>> {
    let mut command = Command::new(program);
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

    fn send(&mut self, line: &Value) -> std::io::Result<()> {
        self.input
            .as_ref()
            .and_then(|input| input.send(line.to_string()).ok())
            .ok_or_else(|| std::io::ErrorKind::BrokenPipe.into())
    }

    fn stop(&mut self) {
        if let Some(input) = self.input.take() {
            let _ = input.send(json!({"quit": true}).to_string());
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

    #[test]
    fn helper_gets_its_first_line_then_quit() {
        let mut helper =
            spawn(Path::new("cat"), &json!({"url": "wss://x", "token": "t"})).expect("start");
        assert!(helper.running());
        helper.send(&json!({"say": "/d/1.wav"})).expect("sent");
        helper.stop();
        assert!(!helper.running());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < 3 && Instant::now() < deadline {
            got.extend(helper.lines());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            got,
            [
                r#"{"url":"wss://x","token":"t"}"#,
                r#"{"say":"/d/1.wav"}"#,
                r#"{"quit":true}"#
            ]
        );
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
    fn start(program: &Path, first: &Value) -> Box<dyn Helper> {
        for _ in 0..100 {
            match spawn(program, first) {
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
        let mut helper = start(&program(&dir, "env\ncat >/dev/null"), &json!({}));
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
            let mut helper = start(&path, &json!({}));
            let started = Instant::now();
            let line = json!({"say": "x".repeat(4096)});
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
