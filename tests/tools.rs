//! The programs the bot runs: herdr, ffmpeg and whisper-cli, as scripts.
//! One test at a time, so no test forks while another writes a script it
//! runs.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use herdr_matrix::herdr::{Herdr as _, RunHerdr};
use herdr_matrix::voice::{Bins, TOOL_TIMEOUT, whisper};

#[path = "../src/testutil.rs"]
mod testutil;
use testutil::TempDir;

static SERIAL: Mutex<()> = Mutex::new(());

/// One test at a time; a test that failed does not fail the others.
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn bins(dir: &Path) -> Bins {
    Bins {
        ffmpeg: dir.join("ffmpeg"),
        whisper: dir.join("whisper-cli"),
        timeout: TOOL_TIMEOUT,
        gpu: None,
    }
}

/// An ffmpeg that writes its last argument.
const FFMPEG: &str = r#"for a; do out=$a; done; echo wav > "$out""#;

fn audio(dir: &Path) -> PathBuf {
    let audio = dir.join("a.ogg");
    fs::write(&audio, "").expect("write");
    audio
}

#[test]
fn whisper_cleans_up() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"echo " [BLANK_AUDIO]"; echo " Hello,"; echo " world.""#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&bins(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "Hello, world."
    );
    assert!(!dir.path().join("a.ogg.wav").exists());
}

#[test]
fn whisper_takes_a_language() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"while [ "$1" != -l ]; do shift; done; echo " Language $2.""#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&bins(dir.path()), &audio, "model", "en", "").expect("whisper"),
        "Language en."
    );
}

#[test]
fn ffmpeg_opens_local_files_only() {
    let _serial = serial();
    let dir = TempDir::new();
    let args = dir.path().join("args");
    script(
        dir.path(),
        "ffmpeg",
        &format!("printf '%s\\n' \"$@\" > {}\n{FFMPEG}", args.display()),
    );
    script(dir.path(), "whisper-cli", "echo Hello");
    whisper(&bins(dir.path()), &audio(dir.path()), "model", "auto", "").expect("whisper");
    let args = fs::read_to_string(&args).expect("args");
    let args: Vec<&str> = args.lines().collect();
    let input = args.iter().position(|a| *a == "-i").expect("an input");
    assert!(
        args[..input]
            .windows(2)
            .any(|w| w == ["-protocol_whitelist", "file,pipe"]),
        "{args:?}"
    );
}

#[test]
fn failed_whisper_cleans_up() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(dir.path(), "whisper-cli", "echo err >&2\nexit 1");
    let audio = audio(dir.path());
    let err = whisper(&bins(dir.path()), &audio, "model", "auto", "").expect_err("fails");
    assert_eq!(err.to_string(), "whisper-cli: err");
    assert!(!dir.path().join("a.ogg.wav").exists());
}

#[test]
fn failed_ffmpeg_cleans_up_and_hears_nothing() {
    let _serial = serial();
    let dir = TempDir::new();
    let log = dir.path().join("log");
    script(
        dir.path(),
        "ffmpeg",
        r#"for a; do out=$a; done; echo part > "$out"; echo "bad input" >&2; exit 1"#,
    );
    script(
        dir.path(),
        "whisper-cli",
        &format!("echo ran >> {}", log.display()),
    );
    let audio = audio(dir.path());
    let err = whisper(&bins(dir.path()), &audio, "model", "auto", "").expect_err("fails");
    assert_eq!(err.to_string(), "ffmpeg: bad input");
    assert!(!dir.path().join("a.ogg.wav").exists());
    assert!(!log.exists());
}

#[test]
fn hung_tool_is_named() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", "sleep 5");
    let audio = audio(dir.path());
    let bins = Bins {
        timeout: Duration::from_millis(200),
        ..bins(dir.path())
    };
    let started = Instant::now();
    let err = whisper(&bins, &audio, "model", "auto", "").expect_err("times out");
    assert_eq!(err.to_string(), "ffmpeg timed out");
    assert!(started.elapsed() < Duration::from_secs(4));
}

/// An ffmpeg that logs its arguments to `runs`, writes 10 s of wav after
/// each `-y`, and finds `silences` on the run that detects them.
fn pausing_ffmpeg(dir: &Path, runs: &Path, silences: &str) {
    script(
        dir,
        "ffmpeg",
        &format!(
            r#"echo "$*" >> {}
prev=
for a; do
  if [ "$prev" = -y ]; then head -c 320000 /dev/zero > "$a"; fi
  prev=$a
done
case "$*" in *silencedetect*) printf '%s\n' {silences};; esac"#,
            runs.display()
        ),
    );
}

/// A whisper-cli that hears `first` in the first stretch, `second` in the
/// second, and `whole` in the whole recording.
const STRETCHES: &str = r#"while [ "$1" != -f ]; do shift; done
case "$2" in
  *.0.wav) echo " first";;
  *.1.wav) echo " [BLANK_AUDIO]";;
  *.2.wav) echo " second";;
  *) echo " whole";;
esac"#;

fn wavs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "wav"))
        .collect()
}

#[test]
fn pauses_show_as_marks() {
    let _serial = serial();
    let dir = TempDir::new();
    let runs = dir.path().join("runs");
    pausing_ffmpeg(
        dir.path(),
        &runs,
        "'frame:60 pts:61440' lavfi.silence_start=3.0 lavfi.silence_end=4.5 \
         lavfi.silence_duration=1.5 lavfi.silence_start=6.0 lavfi.silence_end=7.25",
    );
    script(dir.path(), "whisper-cli", STRETCHES);
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&bins(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "first … second"
    );
    let runs = fs::read_to_string(&runs).expect("runs");
    let cut = runs.lines().nth(1).expect("a second run");
    for filter in [
        "-af atrim=end=3.200 ",
        "-af atrim=start=4.300:end=6.200,asetpts=PTS-STARTPTS ",
        "-af atrim=start=7.050,asetpts=PTS-STARTPTS ",
    ] {
        assert!(cut.contains(filter), "{filter} in {cut}");
    }
    assert_eq!(wavs(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn silence_at_the_ends_is_cut_without_marks() {
    let _serial = serial();
    let dir = TempDir::new();
    let runs = dir.path().join("runs");
    pausing_ffmpeg(
        dir.path(),
        &runs,
        "lavfi.silence_start=-0.01 lavfi.silence_end=1.5 lavfi.silence_start=8.0",
    );
    script(dir.path(), "whisper-cli", STRETCHES);
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&bins(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "first"
    );
    let runs = fs::read_to_string(&runs).expect("runs");
    assert!(
        runs.contains("-af atrim=start=1.300:end=8.200,asetpts=PTS-STARTPTS "),
        "{runs}"
    );
    assert_eq!(wavs(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn recording_without_silence_is_heard_whole() {
    let _serial = serial();
    let dir = TempDir::new();
    let runs = dir.path().join("runs");
    pausing_ffmpeg(dir.path(), &runs, "");
    script(dir.path(), "whisper-cli", STRETCHES);
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&bins(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "whole"
    );
    assert_eq!(fs::read_to_string(&runs).expect("runs").lines().count(), 1);
    assert_eq!(wavs(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn failed_whisper_of_a_stretch_cleans_up() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=3.0 lavfi.silence_end=4.5",
    );
    script(
        dir.path(),
        "whisper-cli",
        "case \"$*\" in *.1.wav*) echo err >&2; exit 1;; esac",
    );
    let audio = audio(dir.path());
    let err = whisper(&bins(dir.path()), &audio, "model", "auto", "").expect_err("fails");
    assert_eq!(err.to_string(), "whisper-cli: err");
    assert_eq!(wavs(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn whisper_runs_share_one_timeout() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=3.0 lavfi.silence_end=4.5",
    );
    script(dir.path(), "whisper-cli", "sleep 0.6; echo heard");
    let audio = audio(dir.path());
    let bins = Bins {
        timeout: Duration::from_secs(1),
        ..bins(dir.path())
    };
    let err = whisper(&bins, &audio, "model", "auto", "").expect_err("times out");
    assert_eq!(err.to_string(), "whisper-cli timed out");
    assert_eq!(wavs(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn whisper_runs_on_the_gpu_that_is_set() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"while [ $# -gt 0 ] && [ "$1" != -dev ]; do shift; done; echo "device $2""#,
    );
    let bins = Bins {
        gpu: Some(1),
        ..bins(dir.path())
    };
    assert_eq!(
        whisper(&bins, &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "device 1"
    );
}

#[test]
fn failed_gpu_run_is_heard_on_the_cpu() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"case " $* " in *" -ng "*) echo "on the CPU";; *) echo "no device" >&2; exit 1;; esac"#,
    );
    let bins = Bins {
        gpu: Some(0),
        ..bins(dir.path())
    };
    assert_eq!(
        whisper(&bins, &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "on the CPU"
    );
}

#[test]
fn no_gpu_set_leaves_the_choice_to_whisper() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"case " $* " in *" -dev "*|*" -ng "*) echo set;; *) echo unset;; esac"#,
    );
    assert_eq!(
        whisper(&bins(dir.path()), &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "unset"
    );
}

#[test]
fn whisper_gets_the_hint() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"while [ $# -gt 0 ] && [ "$1" != --prompt ]; do shift; done; echo " $2""#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(
            &bins(dir.path()),
            &audio,
            "model",
            "auto",
            "zorblat, Quindle"
        )
        .expect("whisper"),
        "zorblat, Quindle"
    );
}

#[test]
fn empty_hint_is_no_prompt() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(
        dir.path(),
        "whisper-cli",
        r#"case " $* " in *" --prompt "*) echo prompt;; *) echo none;; esac"#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&bins(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "none"
    );
}

/// The binary, with `XDG_CACHE_HOME` alone set, so it can start no bot;
/// its exit code and what it wrote on stderr.
fn herdr_matrix(cache: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .args(args)
        .env_clear()
        .env("XDG_CACHE_HOME", cache)
        .output()
        .expect("ran");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn prompt_command_queues() {
    let _serial = serial();
    let dir = TempDir::new();
    let inbox = dir.path().join("herdr-matrix/prompts");
    let (code, _) = herdr_matrix(dir.path(), &["prompt", "mail", "Check", "the  mail"]);
    assert_eq!(code, Some(0));
    let files: Vec<PathBuf> = fs::read_dir(&inbox)
        .expect("a prompt directory")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(files.len(), 1);
    let prompt: serde_json::Value =
        serde_json::from_slice(&fs::read(&files[0]).expect("read")).expect("JSON");
    assert_eq!(
        (&prompt["agent"], &prompt["text"]),
        (&"mail".into(), &"Check the  mail".into())
    );
    for args in [&["bogus"][..], &["prompt"], &["prompt", "mail"]] {
        let (code, err) = herdr_matrix(dir.path(), args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(err.starts_with("usage: herdr-matrix"), "{args:?}: {err}");
    }
    let (code, err) = herdr_matrix(dir.path(), &["prompt", "", "hi"]);
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(fs::read_dir(&inbox).expect("list").count(), 1);
}

#[test]
fn prompt_command_queues_by_cwd() {
    let _serial = serial();
    let dir = TempDir::new();
    let inbox = dir.path().join("herdr-matrix/prompts");
    let (code, err) = herdr_matrix(dir.path(), &["prompt", "--cwd", "/w/a b", "wake", "up"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, err) = herdr_matrix(dir.path(), &["prompt", "mail", "hi"]);
    assert_eq!(code, Some(0), "{err}");
    let (by_name, by_cwd): (Vec<serde_json::Value>, Vec<serde_json::Value>) = fs::read_dir(&inbox)
        .expect("a prompt directory")
        .map(|e| fs::read(e.expect("entry").path()).expect("read"))
        .map(|data| serde_json::from_slice::<serde_json::Value>(&data).expect("JSON"))
        .partition(|p| p["agent"] == "mail");
    assert_eq!((by_name.len(), by_cwd.len()), (1, 1));
    assert_eq!(
        (&by_cwd[0]["cwd"], &by_cwd[0]["agent"], &by_cwd[0]["text"]),
        (&"/w/a b".into(), &"".into(), &"wake up".into())
    );
    assert!(by_name[0].get("cwd").is_none(), "{}", by_name[0]);
    for args in [&["prompt", "--cwd"][..], &["prompt", "--cwd", "/w"]] {
        let (code, err) = herdr_matrix(dir.path(), args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(err.starts_with("usage: herdr-matrix"), "{args:?}: {err}");
    }
    let (code, err) = herdr_matrix(dir.path(), &["prompt", "--cwd", "", "hi"]);
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(fs::read_dir(&inbox).expect("list").count(), 2);
}

/// `herdr-matrix send` in a pane, with `XDG_CACHE_HOME` set; its exit
/// code and what it wrote on stderr.
fn send(cache: &Path, pane: Option<&str>, args: &[&str]) -> (Option<i32>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"));
    command
        .arg("send")
        .args(args)
        .env_clear()
        .env("XDG_CACHE_HOME", cache);
    if let Some(pane) = pane {
        command.env("HERDR_PANE_ID", pane);
    }
    let out = command.output().expect("ran");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn send_command_queues_a_copy() {
    let _serial = serial();
    let dir = TempDir::new();
    let uploads = dir.path().join("herdr-matrix/uploads");
    let shot = dir.path().join("shot.png");
    fs::write(&shot, "picture").expect("write");
    let link = dir.path().join("link.png");
    std::os::unix::fs::symlink(&shot, &link).expect("symlink");
    let path = shot.display().to_string();
    assert_eq!(
        send(dir.path(), Some("w1:p2"), &[&path, "The", " login page"]),
        (Some(0), String::new())
    );
    let link = link.display().to_string();
    assert_eq!(
        send(dir.path(), Some("w1:p2"), &[&link]),
        (Some(0), String::new())
    );
    let paths: Vec<PathBuf> = fs::read_dir(&uploads)
        .expect("an upload directory")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(paths.len(), 4, "{paths:?}");
    let mut entries = Vec::new();
    for path in paths
        .iter()
        .filter(|p| p.extension() == Some("json".as_ref()))
    {
        let entry: serde_json::Value =
            serde_json::from_slice(&fs::read(path).expect("read")).expect("JSON");
        let data = path.with_extension("data");
        assert_eq!(fs::read(data).expect("a copy"), b"picture");
        entries.push((
            entry["pane"].clone(),
            entry["name"].clone(),
            entry["caption"].clone(),
        ));
    }
    entries.sort_by_key(|e| e.1.to_string());
    assert_eq!(
        entries,
        [
            ("w1:p2".into(), "link.png".into(), serde_json::Value::Null),
            ("w1:p2".into(), "shot.png".into(), "The  login page".into()),
        ]
    );
}

#[test]
fn send_command_posts_a_file_named_help() {
    let _serial = serial();
    let dir = TempDir::new();
    fs::write(dir.path().join("help"), "notes").expect("write");
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .args(["send", "help"])
        .current_dir(dir.path())
        .env_clear()
        .env("XDG_CACHE_HOME", dir.path())
        .env("HERDR_PANE_ID", "w1:p2")
        .output()
        .expect("ran");
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let uploads = dir.path().join("herdr-matrix/uploads");
    assert_eq!(
        fs::read_dir(&uploads).expect("an upload directory").count(),
        2
    );
}

#[test]
fn send_command_in_a_sandbox_queues_in_the_agents_queue() {
    let _serial = serial();
    let dir = TempDir::new();
    let own = dir.path().join("uploads/nora");
    let shot = dir.path().join("shot.png");
    fs::write(&shot, "picture").expect("write");
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .args(["send", &shot.display().to_string(), "Look"])
        .env_clear()
        .env("HERDR_MATRIX_UPLOADS", &own)
        .output()
        .expect("ran");
    assert_eq!(
        (out.status.code(), String::from_utf8_lossy(&out.stderr)),
        (Some(0), "".into())
    );
    let entry = fs::read_dir(&own)
        .expect("the agent's queue")
        .map(|e| e.expect("entry").path())
        .find(|p| p.extension() == Some("json".as_ref()))
        .expect("an entry");
    let entry: serde_json::Value =
        serde_json::from_slice(&fs::read(&entry).expect("read")).expect("JSON");
    assert_eq!(
        (&entry["pane"], &entry["caption"]),
        (&"".into(), &"Look".into())
    );
    assert!(!dir.path().join("herdr-matrix").exists());
}

const NO_PANE: &str = "send works only in a herdr pane: HERDR_PANE_ID is not set";

/// `herdr-matrix react` with `XDG_CACHE_HOME` and the variables `vars`;
/// its exit code, stdout and stderr.
fn react(cache: &Path, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .arg("react")
        .args(args)
        .env_clear()
        .env("XDG_CACHE_HOME", cache)
        .envs(vars.iter().copied())
        .output()
        .expect("ran");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The entries of a queue.
fn entries(dir: &Path) -> Vec<serde_json::Value> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .expect("a queue")
        .map(|e| e.expect("entry").path())
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| serde_json::from_slice(&fs::read(p).expect("read")).expect("JSON"))
        .collect()
}

#[test]
fn react_command_queues() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [
        &["\u{1F440}"][..],
        &["--clear"],
        &["\u{2705}", "--to", "the", " plan"],
        &["--clear", "--to", "plan"],
    ] {
        assert_eq!(
            react(dir.path(), &pane, args),
            (Some(0), String::new(), String::new()),
            "{args:?}"
        );
    }
    let mut queued: Vec<String> = entries(&dir.path().join("herdr-matrix/reactions"))
        .into_iter()
        .map(|e| format!("{} {} {}", e["pane"], e["key"], e["to"]))
        .collect();
    queued.sort_unstable();
    assert_eq!(
        queued,
        [
            "\"w1:p2\" \"\u{2705}\" \"the  plan\"",
            "\"w1:p2\" \"\u{1F440}\" null",
            "\"w1:p2\" null \"plan\"",
            "\"w1:p2\" null null",
        ]
    );
    let own = dir.path().join("reactions/nora");
    let confined = [("HERDR_MATRIX_REACTIONS", own.to_str().expect("UTF-8"))];
    assert_eq!(
        react(dir.path(), &confined, &["\u{1F440}"]),
        (Some(0), String::new(), String::new())
    );
    assert_eq!(entries(&own)[0]["pane"], "");
}

#[test]
fn react_command_refuses() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [&["-h"][..], &["--help"]] {
        let (code, out, err) = react(dir.path(), &pane, args);
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.contains("herdr-matrix react <emoji>"), "{out}");
    }
    for args in [
        &[][..],
        &["\u{1F440}", "--to"],
        &["\u{1F440}", "plan"],
        &["--clear", "--to"],
    ] {
        let (code, _, err) = react(dir.path(), &pane, args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(err.starts_with("usage: herdr-matrix"), "{args:?}: {err}");
    }
    for key in ["LGTM", "+1", "\u{1F440}\u{1b}"] {
        assert_eq!(
            react(dir.path(), &pane, &[key]),
            (
                Some(1),
                String::new(),
                format!("herdr-matrix: {key}: not an emoji\n")
            ),
            "{key:?}"
        );
    }
    assert_eq!(
        react(dir.path(), &[], &["\u{1F440}"]),
        (
            Some(1),
            String::new(),
            "herdr-matrix: react works only in a herdr pane: HERDR_PANE_ID is not set\n".into()
        )
    );
    assert!(!dir.path().join("herdr-matrix/reactions").exists());
}

#[test]
fn send_command_refuses() {
    let _serial = serial();
    let dir = TempDir::new();
    let empty = dir.path().join("empty.txt");
    fs::write(&empty, "").expect("write");
    let shot = dir.path().join("shot.png");
    fs::write(&shot, "picture").expect("write");
    let fifo = dir.path().join("fifo");
    let _ = Command::new("mkfifo").arg(&fifo).status();
    let shown = |p: &Path| p.display().to_string();
    let mut refusals = vec![
        (None, shown(&shot), NO_PANE.to_owned()),
        (Some(""), shown(&shot), NO_PANE.to_owned()),
        (
            Some("w1:p2"),
            shown(dir.path()),
            format!("{}: not a regular file", dir.path().display()),
        ),
        (
            Some("w1:p2"),
            shown(&empty),
            format!("{}: empty", empty.display()),
        ),
    ];
    if fifo.exists() {
        refusals.push((
            Some("w1:p2"),
            shown(&fifo),
            format!("{}: not a regular file", fifo.display()),
        ));
    }
    for (pane, path, want) in refusals {
        assert_eq!(
            send(dir.path(), pane, &[&path]),
            (Some(1), format!("herdr-matrix: {want}\n")),
            "{path}"
        );
    }
    let missing = dir.path().join("missing");
    let (code, err) = send(dir.path(), Some("w1:p2"), &[&shown(&missing)]);
    assert_eq!(code, Some(1));
    assert!(
        err.starts_with(&format!("herdr-matrix: {}: ", missing.display())),
        "{err}"
    );
    assert_eq!(err.lines().count(), 1);
    let (code, err) = send(dir.path(), Some("w1:p2"), &[]);
    assert_eq!(code, Some(2));
    assert!(err.starts_with("usage: herdr-matrix"), "{err}");
    assert!(!dir.path().join("herdr-matrix/uploads").exists());
}

#[test]
fn herdr_timeout_is_an_error() {
    let _serial = serial();
    let dir = TempDir::new();
    let program = script(dir.path(), "herdr", "sleep 5");
    let mut herdr = RunHerdr {
        program,
        timeout: Duration::from_millis(200),
    };
    let (code, out) = herdr.run(&["agent", "list"]).expect("ran");
    assert_ne!(code, 0);
    assert!(out.contains("timed out"), "{out}");
}

#[test]
fn herdr_error_carries_its_stderr() {
    let _serial = serial();
    let dir = TempDir::new();
    let program = script(dir.path(), "herdr", "echo 'no server' >&2\nexit 1");
    let mut herdr = RunHerdr {
        program,
        timeout: Duration::from_secs(5),
    };
    assert_eq!(
        herdr.run(&["agent", "list"]).expect("ran"),
        (1, "no server\n".to_owned())
    );
}

/// The binary with `env` alone and `input` on stdin; its exit code, stdout
/// and stderr.
fn run(args: &[&str], env: &[(&str, &Path)], input: &str) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .args(args)
        .env_clear()
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ran");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write");
    let out = child.wait_with_output().expect("ran");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn chats_prints_the_answer_of_the_gate() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("gate");
    let listener = UnixListener::bind(&socket).expect("bind");
    let gate = thread::spawn(move || {
        let mut asked = Vec::new();
        for reply in [
            r#"{"ok": [{"room": "!r:x", "name": "Friend"}]}"#,
            r#"{"error": "not a bridged chat"}"#,
            "",
        ] {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).expect("read");
            writeln!(stream, "{reply}").expect("write");
            asked.push(line);
        }
        asked
    });
    let env = [("HERDR_MATRIX_GATE_SOCKET", socket.as_path())];
    assert_eq!(
        run(&["chats", "rooms"], &env, ""),
        (
            Some(0),
            "[\n  {\n    \"room\": \"!r:x\",\n    \"name\": \"Friend\"\n  }\n]\n".to_owned(),
            String::new()
        )
    );
    assert_eq!(
        run(&["chats", "send", "!h:x", "hi", "--since"], &env, ""),
        (
            Some(1),
            String::new(),
            "herdr-matrix: not a bridged chat\n".to_owned()
        )
    );
    assert_eq!(
        run(&["chats"], &env, ""),
        (
            Some(1),
            String::new(),
            "herdr-matrix: the gate gave no answer\n".to_owned()
        )
    );
    assert_eq!(
        gate.join().expect("the gate"),
        [
            "{\"argv\":[\"rooms\"]}\n",
            "{\"argv\":[\"send\",\"!h:x\",\"hi\",\"--since\"]}\n",
            "{\"argv\":[]}\n",
        ]
    );
    let (code, out, err) = run(&["chats", "rooms"], &env, "");
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(
        err.starts_with("herdr-matrix: cannot reach the gate: "),
        "{err}"
    );
    assert_eq!(err.lines().count(), 1);
}

#[test]
fn gate_answers_a_bad_request() {
    let _serial = serial();
    for (input, want) in [
        (
            r#"{"argv": ["delete", "!r"]}"#,
            "unknown command; usage: herdr-matrix chats",
        ),
        ("delete !r", "the request is not {\"argv\": [...]}"),
        (
            r#"{"argv": ["rooms"]}"#,
            "HERDR_MATRIX_GATE_HOMESERVER is not set",
        ),
    ] {
        let (code, out, err) = run(&["gate"], &[], input);
        assert_eq!(code, Some(0), "{input}: {err}");
        let reply: serde_json::Value = serde_json::from_str(&out).expect("JSON");
        let error = reply["error"].as_str().expect("an error");
        assert!(error.starts_with(want), "{input}: {error}");
        assert_eq!(
            (out.lines().count(), err.lines().count()),
            (1, 1),
            "{input}"
        );
    }
}

#[test]
fn help_is_printed_on_stdout() {
    let _serial = serial();
    for args in [
        &["-h"][..],
        &["--help"],
        &["help"],
        &["send", "-h"],
        &["prompt", "--help"],
        &["guide", "-h"],
        &["guide", "--help"],
    ] {
        let (code, out, err) = run(args, &[], "");
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.starts_with("usage: herdr-matrix"), "{args:?}: {out}");
        assert!(
            out.contains("post a file to the owner's chat, from a herdr pane"),
            "{out}"
        );
    }
    for args in [
        &["chats", "-h"][..],
        &["chats", "help"],
        &["chats", "--help"],
    ] {
        let (code, out, err) = run(args, &[], "");
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.starts_with("usage: herdr-matrix chats rooms"), "{out}");
    }
}

const GUIDE: &str = include_str!("../guide.md");
const REFERENCE: &str = include_str!("../REFERENCE.md");

#[test]
fn guide_is_printed_without_settings() {
    let _serial = serial();
    assert_eq!(
        run(&["guide"], &[], ""),
        (Some(0), GUIDE.to_owned(), String::new())
    );
    let (code, _, err) = run(&["guide", "extra"], &[], "");
    assert_eq!(code, Some(2));
    assert!(err.starts_with("usage: herdr-matrix"), "{err}");
}

#[test]
fn guide_names_each_marker_and_agent_command() {
    let _serial = serial();
    let (_, usage, _) = run(&["help"], &[], "");
    for word in [herdr_matrix::bot::MARK, herdr_matrix::bot::SILENT] {
        assert!(GUIDE.contains(word), "{word}");
    }
    for command in ["send", "react", "chats", "guide"] {
        let command = format!("herdr-matrix {command}");
        assert!(usage.contains(&command), "{command}: {usage}");
        assert!(GUIDE.contains(&command), "{command}");
    }
}

#[test]
fn bare_start_without_settings_prints_the_usage() {
    let _serial = serial();
    let (code, out, err) = run(&[], &[], "");
    assert_eq!((code, out.as_str()), (Some(2), ""));
    assert!(err.starts_with("usage: herdr-matrix"), "{err}");
    let dir = TempDir::new();
    let (code, _, err) = run(&[], &[("HERDR_MATRIX_TOKEN", dir.path())], "");
    assert_eq!(
        (code, err.as_str()),
        (
            Some(1),
            "herdr-matrix: HERDR_MATRIX_HOMESERVER is not set\n"
        )
    );
}

#[test]
fn reference_shows_the_usage() {
    let _serial = serial();
    let (_, usage, _) = run(&["help"], &[], "");
    let usage: Vec<&str> = usage
        .strip_prefix("usage: ")
        .expect("the usage")
        .lines()
        .map(|line| line.strip_prefix("       ").unwrap_or(line))
        .collect();
    let block = REFERENCE
        .split_once("## Command line\n\n```text\n")
        .and_then(|(_, rest)| rest.split_once("\n```"))
        .map(|(block, _)| block)
        .expect("the block of the usage");
    assert_eq!(block.lines().collect::<Vec<_>>(), usage);
}
