//! The helper that carries the audio of a call: a program that the bot
//! hands the URL of the media server and a token, one JSON line on its
//! stdin.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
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
    /// Writes `line` to it; a helper that is gone misses it.
    fn send(&mut self, line: &Value);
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
    stdin: Option<ChildStdin>,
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
        stdin,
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

    fn send(&mut self, line: &Value) {
        if let Some(input) = &mut self.stdin {
            let _ = writeln!(input, "{line}");
        }
    }

    fn stop(&mut self) {
        if let Some(mut input) = self.stdin.take() {
            let _ = writeln!(input, "{}", json!({"quit": true}));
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
    use super::*;

    #[test]
    fn helper_gets_its_first_line_then_quit() {
        let mut helper =
            spawn(Path::new("cat"), &json!({"url": "wss://x", "token": "t"})).expect("start");
        assert!(helper.running());
        helper.send(&json!({"say": "/d/1.wav"}));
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
}
