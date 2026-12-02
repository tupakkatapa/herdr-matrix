//! A program run to its end, or killed after a timeout.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{Error, Result};

/// The variables of the bot's environment that a tool gets: what
/// whisper-cli, its GPU backends, ffmpeg and sqlite3 read. No token.
const KEPT: [&str; 4] = ["PATH", "HOME", "LANG", "XDG_DATA_DIRS"];
/// The same by the start of their names: ggml's and the Vulkan loader's
const KEPT_PREFIXES: [&str; 2] = ["GGML_", "VK_"];

/// True for a variable that a tool gets.
fn kept(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        KEPT.contains(&name) || KEPT_PREFIXES.iter().any(|p| name.starts_with(p))
    })
}

/// A finished process.
pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Reads `pipe` to its end, or to `max` bytes: then `over` is set and the
/// pipe is closed.
fn drain<R: Read + Send + 'static>(
    pipe: Option<R>,
    max: u64,
    over: &Arc<AtomicBool>,
) -> JoinHandle<String> {
    let over = Arc::clone(over);
    thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(max.saturating_add(1)).read_to_end(&mut out);
        }
        if out.len() as u64 > max {
            over.store(true, Ordering::Relaxed);
        }
        String::from_utf8_lossy(&out).into_owned()
    })
}

/// Runs a program with the bot's environment to its end, or kills it
/// after `timeout`: None. herdr finds its socket by that environment.
///
/// # Errors
/// When the program cannot be started.
pub fn run_timed(program: &Path, args: &[&str], timeout: Duration) -> Result<Option<Ran>> {
    run(Command::new(program), program, args, timeout, u64::MAX)
}

/// Runs a tool as `run_timed` does, with only the variables of the bot's
/// environment in `KEPT`. It is killed once it writes more than `max`
/// bytes to its output or its errors.
///
/// # Errors
/// When the tool cannot be started, or writes more than `max` bytes.
pub fn run_bounded(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    max: u64,
) -> Result<Option<Ran>> {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| kept(name)));
    run(command, program, args, timeout, max)
}

fn run(
    mut command: Command,
    program: &Path,
    args: &[&str],
    timeout: Duration,
    max: u64,
) -> Result<Option<Ran>> {
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let over = Arc::new(AtomicBool::new(false));
    let stdout = drain(child.stdout.take(), max, &over);
    let stderr = drain(child.stderr.take(), max, &over);
    let too_much = || Error::Tool(format!("{} wrote over {max} bytes", program.display()));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if over.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(too_much());
        }
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    // A grandchild may hold the pipes open past the end; it is not waited for
    let Some(status) = status else {
        return Ok(None);
    };
    while !(stdout.is_finished() && stderr.is_finished()) {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(5));
    }
    if over.load(Ordering::Relaxed) {
        return Err(too_much());
    }
    Ok(Some(Ran {
        code: status.code().unwrap_or(-1),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_left_holding_the_pipes_does_not_hang() {
        let started = Instant::now();
        let ran = run_timed(
            Path::new("sh"),
            &["-c", "sleep 2 & echo ok"],
            Duration::from_millis(500),
        )
        .expect("started");
        assert!(ran.is_none());
        assert!(started.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn token_is_no_kept_variable() {
        for name in [
            "HERDR_MATRIX_TOKEN",
            "CREDENTIALS_DIRECTORY",
            "XDG_RUNTIME_DIR",
            "HOMEX",
        ] {
            assert!(!kept(OsStr::new(name)), "{name}");
        }
        for name in ["PATH", "GGML_VK_VISIBLE_DEVICES", "VK_ICD_FILENAMES"] {
            assert!(kept(OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn tool_gets_only_the_kept_variables() {
        let ran = run_bounded(
            Path::new("sh"),
            &["-c", "env"],
            Duration::from_secs(5),
            u64::MAX,
        )
        .expect("ran")
        .expect("in time");
        // sh sets these itself
        let shell = ["PWD", "SHLVL", "_", "OLDPWD"];
        let names: Vec<&str> = ran
            .stdout
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name))
            .filter(|name| !shell.contains(name))
            .collect();
        assert!(names.contains(&"PATH"), "{names:?}");
        assert!(names.iter().all(|name| kept(OsStr::new(name))), "{names:?}");
    }

    #[test]
    fn output_over_the_bound_kills_the_program() {
        let started = Instant::now();
        let ran = run_bounded(
            Path::new("sh"),
            &["-c", "yes"],
            Duration::from_secs(5),
            1024 * 1024,
        );
        assert!(ran.is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
        let ran = run_bounded(
            Path::new("sh"),
            &["-c", "echo ok"],
            Duration::from_secs(5),
            3,
        )
        .expect("ran")
        .expect("in time");
        assert_eq!(ran.stdout, "ok\n");
    }
}
