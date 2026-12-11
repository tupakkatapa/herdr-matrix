//! The programs the bot runs: herdr, ffmpeg and whisper-cli, as scripts,
//! and the voice server, as a fake on a unix socket.
//! One test at a time, so no test forks while another writes a script it
//! runs.

use std::cell::RefCell;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use herdr_matrix::Error;
use herdr_matrix::herdr::{Herdr as _, RunHerdr};
use herdr_matrix::voice::{
    self, Audio, HEAR_TIMEOUT, Hearing, Speaker, Speaking, Transcriber, Warm, speak,
};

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

fn hearing(dir: &Path) -> Hearing {
    Hearing {
        ffmpeg: dir.join("ffmpeg"),
        whisper: dir.join("whisper-cli"),
        timeout: HEAR_TIMEOUT,
        gpu: None,
        vad: None,
        mark_unsure: false,
        work: dir.join("work"),
        warm: None,
    }
}

fn speaking(dir: &Path) -> Speaking {
    Speaking {
        ffmpeg: dir.join("ffmpeg"),
        timeout: HEAR_TIMEOUT,
        stall: HEAR_TIMEOUT,
    }
}

/// What whisper hears in `audio`; its journal is dropped.
fn whisper(
    hearing: &Hearing,
    audio: &Path,
    model: &str,
    language: &str,
    hint: &str,
) -> Result<String, Error> {
    voice::whisper(hearing, audio, model, language, hint, false, &|_| {})
        .map(|(heard, _)| heard.text)
}

/// A whisper-cli that runs `body` in `sh` and prints what it wrote, its
/// lines joined, as the text of the JSON of `-ojf -of -`.
fn whisper_cli(dir: &Path, body: &str) -> PathBuf {
    script(
        dir,
        "whisper-cli",
        &format!(
            "said=$(\n{body}\n) || exit\n\
             printf '{{\"transcription\": [{{\"text\": \"%s\"}}]}}' \"$(printf '%s' \"$said\" | tr '\\n' ' ')\""
        ),
    )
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
    whisper_cli(
        dir.path(),
        r#"echo " [BLANK_AUDIO]"; echo " Hello,"; echo " world.""#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "Hello, world."
    );
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn whisper_hears_an_utterance_of_a_call_whole_without_ffmpeg() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", "exit 1");
    whisper_cli(
        dir.path(),
        r#"for a; do case "$prev" in -f) test -s "$a" || exit 2;; esac; prev=$a; done; echo " Hello.""#,
    );
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, "RIFF").expect("write");
    let (heard, runs) = voice::whisper(
        &hearing(dir.path()),
        &utterance,
        "model",
        "auto",
        "",
        true,
        &|_| {},
    )
    .expect("whisper");
    assert_eq!(heard.text, "Hello.");
    assert_eq!((runs.convert, runs.cut, runs.whisper.len()), (0, 0, 1));
    assert!(utterance.exists());
    assert_eq!(leftovers(dir.path()), [utterance]);
}

#[test]
fn whisper_load_time_comes_from_its_timings() {
    let _serial = serial();
    let dir = TempDir::new();
    whisper_cli(
        dir.path(),
        "echo ' Hello.'\n\
         echo 'whisper_print_timings:     load time =   412.62 ms' >&2\n\
         echo 'whisper_print_timings:    total time =  1104.95 ms' >&2",
    );
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, "RIFF").expect("write");
    let (heard, runs) = voice::whisper(
        &hearing(dir.path()),
        &utterance,
        "model",
        "auto",
        "",
        true,
        &|_| {},
    )
    .expect("whisper");
    assert_eq!(heard.text, "Hello.");
    assert_eq!(runs.load, [413]);
}

/// The start of a wav, as whisper-server reads it, and some data
const WAV: &str = "RIFF\0\0\0\0WAVE and the rest";

const SEGMENTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/whisper/segments.json"
);

/// A whisper server's reply of `status` with the JSON `body`.
fn json_reply(status: &str, body: &[u8]) -> Vec<u8> {
    let headers = format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    http(status, &headers, body)
}

/// What whisper hears in the utterance of a call `audio` as `hearing`
/// sets, its journal in `lines`.
fn hear_whole(
    hearing: &Hearing,
    audio: &Path,
    lines: &RefCell<Vec<String>>,
) -> (voice::Heard, voice::Runs) {
    voice::whisper(
        hearing,
        audio,
        "model",
        "fi",
        "Vladow, Kate",
        true,
        &|line| {
            lines.borrow_mut().push(line.to_owned());
        },
    )
    .expect("whisper")
}

#[test]
fn whisper_server_hears_as_whisper_cli_does() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "whisper-cli", &format!("cat {SEGMENTS}"));
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, WAV).expect("write");
    let vad = dir.path().join("silero.bin");
    fs::write(&vad, "").expect("write");
    let lines = RefCell::new(Vec::new());
    let hearing = |warm| Hearing {
        vad: Some(vad.clone()),
        mark_unsure: true,
        warm,
        ..hearing(dir.path())
    };
    let (cli, _) = hear_whole(&hearing(None), &utterance, &lines);
    assert_eq!(cli.text, "Read this. [\u{2026} 12 s] Now [go?].");
    script(dir.path(), "whisper-cli", "exit 1");
    let socket = dir.path().join("hear.sock");
    let verbose = include_bytes!("fixtures/whisper/verbose.json");
    let server = voice_server(&socket, json_reply("200 OK", verbose));
    let warm = Arc::new(Warm::new(socket));
    let (warm, runs) = hear_whole(&hearing(Some(warm)), &utterance, &lines);
    assert_eq!(warm, cli);
    assert_eq!(runs.whisper.len(), 1);
    assert!(!runs.whisper[0].1);
    assert_eq!(runs.load, Vec::<u64>::new());
    assert_eq!(lines.into_inner(), Vec::<String>::new());
    let request = server.join().expect("server");
    let (head, body) = request.split_once("\r\n\r\n").expect("a head");
    assert!(head.starts_with("POST /inference HTTP/1.1\r\n"), "{head}");
    let boundary = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Type: multipart/form-data; boundary="))
        .expect("a form");
    // Each field that whisper-server reads, so none stays from a request
    // that failed
    let fields: Vec<(&str, &str)> = body
        .split(&format!("--{boundary}\r\n"))
        .filter_map(|part| {
            let (name, value) = part
                .strip_prefix("Content-Disposition: form-data; name=\"")?
                .split_once("\"\r\n\r\n")?;
            Some((name, value.strip_suffix("\r\n")?))
        })
        .collect();
    assert_eq!(
        fields,
        [
            ("response_format", "verbose_json"),
            ("language", "fi"),
            ("detect_language", "false"),
            ("translate", "false"),
            ("prompt", "Vladow, Kate"),
            ("offset_t", "0"),
            ("offset_n", "0"),
            ("duration", "0"),
            ("max_context", "-1"),
            ("max_len", "1000000"),
            ("split_on_word", "false"),
            ("best_of", "5"),
            ("beam_size", "5"),
            ("audio_ctx", "0"),
            ("word_thold", "0.01"),
            ("entropy_thold", "2.4"),
            ("logprob_thold", "-1"),
            ("temperature", "0"),
            ("temperature_inc", "0.2"),
            ("no_timestamps", "false"),
            ("debug_mode", "false"),
            ("diarize", "false"),
            ("tinydiarize", "false"),
            ("suppress_non_speech", "false"),
            ("suppress_nst", "false"),
            ("no_language_probabilities", "true"),
            ("vad", "true"),
            ("vad_threshold", "0.5"),
            ("vad_min_speech_duration_ms", "250"),
            ("vad_min_silence_duration_ms", "1000"),
            ("vad_max_speech_duration_s", "3.40282346e38"),
            ("vad_speech_pad_ms", "200"),
            ("vad_samples_overlap", "0.1"),
        ]
    );
    assert!(body.ends_with(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n\
         Content-Type: audio/wav\r\n\r\n{WAV}\r\n--{boundary}--\r\n"
    )));
    assert_eq!(leftovers(dir.path()), [utterance]);
}

#[test]
fn whisper_cli_hears_when_the_whisper_server_fails_and_the_journal_says_so_once() {
    let _serial = serial();
    let dir = TempDir::new();
    whisper_cli(dir.path(), r#"echo " Hello.""#);
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, WAV).expect("write");
    let socket = dir.path().join("hear.sock");
    let hearing = Hearing {
        warm: Some(Arc::new(Warm::new(socket.clone()))),
        ..hearing(dir.path())
    };
    let lines = RefCell::new(Vec::new());
    let failed = |runs: &voice::Runs| runs.whisper.iter().map(|(_, f)| *f).collect::<Vec<_>>();
    for _ in 0..2 {
        let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
        assert_eq!(heard.text, "Hello.");
        assert_eq!(failed(&runs), [true, false]);
    }
    assert_eq!(lines.borrow().len(), 1);
    assert!(
        lines.borrow()[0].starts_with("error: whisper server: ")
            && lines.borrow()[0].ends_with("; whisper-cli hears until it answers"),
        "{lines:?}"
    );
    let verbose = include_bytes!("fixtures/whisper/verbose.json");
    let server = voice_server(&socket, json_reply("200 OK", verbose));
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    server.join().expect("server");
    assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now go.");
    assert_eq!(failed(&runs), [false]);
    fs::remove_file(&socket).expect("remove");
    let reply = json_reply(
        "500 Internal Server Error",
        br#"{"error":"failed to process audio"}"#,
    );
    let server = voice_server(&socket, reply);
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    server.join().expect("server");
    assert_eq!(heard.text, "Hello.");
    assert_eq!(failed(&runs), [true, false]);
    assert_eq!(
        lines.borrow()[1..],
        [
            "whisper server answers again",
            "error: whisper server: the whisper server answered 500: failed to process audio; whisper-cli hears until it answers"
        ]
    );
}

#[test]
fn whisper_server_that_fails_with_vad_hears_without_it_for_a_while() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "whisper-cli", "exit 1");
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, WAV).expect("write");
    let vad = dir.path().join("silero.bin");
    fs::write(&vad, "").expect("write");
    let socket = dir.path().join("hear.sock");
    let failed = json_reply(
        "500 Internal Server Error",
        br#"{"error":"failed to process audio"}"#,
    );
    let verbose = || json_reply("200 OK", include_bytes!("fixtures/whisper/verbose.json"));
    let server = server_each(&socket, vec![failed, verbose(), verbose()]);
    let hearing = Hearing {
        vad: Some(vad),
        warm: Some(Arc::new(Warm::new(socket))),
        ..hearing(dir.path())
    };
    let lines = RefCell::new(Vec::new());
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now go.");
    let failed: Vec<bool> = runs.whisper.iter().map(|(_, f)| *f).collect();
    assert_eq!(failed, [true, false]);
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now go.");
    assert_eq!(runs.whisper.len(), 1, "{runs:?}");
    assert_eq!(
        lines.into_inner(),
        [
            "error: the whisper server answered 500: failed to process audio; heard again without VAD"
        ]
    );
    let requests = server.join().expect("server");
    let vad = |request: &str| {
        let on = "name=\"vad\"\r\n\r\ntrue\r\n";
        let off = "name=\"vad\"\r\n\r\nfalse\r\n";
        (request.contains(on), request.contains(off))
    };
    assert_eq!(
        requests.iter().map(|r| vad(r)).collect::<Vec<_>>(),
        [(true, false), (false, true), (false, true)]
    );
}

#[test]
fn recording_that_is_no_wav_does_not_go_to_the_whisper_server() {
    let _serial = serial();
    let dir = TempDir::new();
    whisper_cli(dir.path(), r#"echo " Hello.""#);
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, "RIFF\0\0\0\0AVI and the rest").expect("write");
    let socket = dir.path().join("hear.sock");
    // Asked, it would hold the run until it times out
    let _listener = UnixListener::bind(&socket).expect("bind");
    let hearing = Hearing {
        timeout: Duration::from_secs(1),
        warm: Some(Arc::new(Warm::new(socket))),
        ..hearing(dir.path())
    };
    let lines = RefCell::new(Vec::new());
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    assert_eq!(heard.text, "Hello.");
    assert_eq!(runs.whisper.len(), 1, "{runs:?}");
    assert_eq!(lines.into_inner(), Vec::<String>::new());
}

#[test]
fn whisper_server_that_answers_late_has_the_whole_time() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "whisper-cli", "exit 1");
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, WAV).expect("write");
    let socket = dir.path().join("hear.sock");
    let verbose = include_bytes!("fixtures/whisper/verbose.json");
    let server = server_with(&socket, json_reply("200 OK", verbose), || {
        thread::sleep(Duration::from_millis(1200));
    });
    let hearing = Hearing {
        timeout: Duration::from_secs(2),
        warm: Some(Arc::new(Warm::new(socket))),
        ..hearing(dir.path())
    };
    let lines = RefCell::new(Vec::new());
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    server.join().expect("server");
    assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now go.");
    assert_eq!(runs.whisper.len(), 1, "{runs:?}");
    assert!(!runs.whisper[0].1);
    assert_eq!(lines.into_inner(), Vec::<String>::new());
}

#[test]
fn hung_whisper_server_times_out_by_the_length_of_the_utterance() {
    let dir = TempDir::new();
    let utterance = dir.path().join("1.wav");
    // A wav head and 500 ms of 16 kHz mono 16-bit silence
    let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
    wav.resize(44 + 16_000, 0);
    fs::write(&utterance, wav).expect("write");
    let socket = dir.path().join("hear.sock");
    let _listener = UnixListener::bind(&socket).expect("bind");
    let hearing = Hearing {
        warm: Some(Arc::new(Warm::new(socket))),
        ..hearing(dir.path())
    };
    let started = Instant::now();
    let err = voice::whisper(&hearing, &utterance, "model", "fi", "", true, &|_| {})
        .expect_err("times out");
    let took = started.elapsed();
    assert_eq!(err.to_string(), "the whisper server timed out");
    assert!(
        (Duration::from_secs(21)..Duration::from_secs(30)).contains(&took),
        "{took:?}"
    );
}

#[test]
fn whisper_server_that_times_out_fails_the_run_and_a_short_one_is_not_left_alone() {
    let _serial = serial();
    let dir = TempDir::new();
    whisper_cli(dir.path(), r#"echo " Hello.""#);
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, WAV).expect("write");
    let socket = dir.path().join("hear.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let hearing = Hearing {
        timeout: Duration::from_secs(1),
        warm: Some(Arc::new(Warm::new(socket.clone()))),
        ..hearing(dir.path())
    };
    let lines = RefCell::new(Vec::new());
    let started = Instant::now();
    let err = voice::whisper(&hearing, &utterance, "model", "fi", "", true, &|line| {
        lines.borrow_mut().push(line.to_owned());
    })
    .expect_err("times out");
    assert_eq!(err.to_string(), "the whisper server timed out");
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(
        lines.borrow()[..],
        ["error: whisper server: the whisper server timed out; whisper-cli hears until it answers"]
    );
    drop(listener);
    fs::remove_file(&socket).expect("remove");
    let verbose = include_bytes!("fixtures/whisper/verbose.json");
    let server = voice_server(&socket, json_reply("200 OK", verbose));
    let (heard, runs) = hear_whole(&hearing, &utterance, &lines);
    assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now go.");
    assert_eq!(runs.whisper.len(), 1);
    server.join().expect("server");
}

#[test]
fn whisper_server_that_hears_another_run_sends_this_one_to_whisper_cli_at_once() {
    let _serial = serial();
    let dir = TempDir::new();
    whisper_cli(dir.path(), r#"echo " Hello.""#);
    let utterances = ["1.wav", "2.wav"].map(|name| dir.path().join(name));
    for utterance in &utterances {
        fs::write(utterance, WAV).expect("write");
    }
    let socket = dir.path().join("hear.sock");
    let warm = Arc::new(Warm::new(socket.clone()));
    let hearing = || Hearing {
        warm: Some(Arc::clone(&warm)),
        ..hearing(dir.path())
    };
    let (asked, got) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let verbose = include_bytes!("fixtures/whisper/verbose.json");
    // Held until the second run is heard, 3 s at most
    let server = server_with(&socket, json_reply("200 OK", verbose), move || {
        asked.send(()).expect("asked");
        wait.recv_timeout(Duration::from_secs(3)).ok();
    });
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            let lines = RefCell::new(Vec::new());
            let heard = hear_whole(&hearing(), &utterances[0], &lines);
            (heard, lines.into_inner())
        });
        got.recv().expect("the first run asked");
        let lines = RefCell::new(Vec::new());
        let started = Instant::now();
        let (heard, runs) = hear_whole(&hearing(), &utterances[1], &lines);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(heard.text, "Hello.");
        assert_eq!(runs.whisper.len(), 1, "{runs:?}");
        assert!(!runs.whisper[0].1);
        assert_eq!(lines.into_inner(), Vec::<String>::new());
        go.send(()).ok();
        let ((heard, _), lines) = first.join().expect("first");
        assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now go.");
        assert_eq!(lines, Vec::<String>::new());
    });
    server.join().expect("server");
}

#[test]
fn recording_larger_than_the_limit_is_not_copied() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(dir.path(), r#"echo " Hello.""#);
    for whole in [false, true] {
        let big = dir.path().join("1.wav");
        fs::File::create(&big)
            .and_then(|file| file.set_len(voice::AUDIO_MAX + 1))
            .expect("a big file");
        let err = voice::whisper(
            &hearing(dir.path()),
            &big,
            "model",
            "auto",
            "",
            whole,
            &|_| {},
        )
        .expect_err("too big");
        assert!(err.to_string().contains("larger than"), "{err}");
        assert_eq!(leftovers(dir.path()), [big]);
    }
}

#[test]
fn whisper_gets_its_arguments_with_timestamps_on() {
    let _serial = serial();
    let dir = TempDir::new();
    let args = dir.path().join("args");
    script(
        dir.path(),
        "whisper-cli",
        &format!(
            "printf '%s\\n' \"$@\" > {}\necho '{{\"transcription\": []}}'",
            args.display()
        ),
    );
    let utterance = dir.path().join("1.wav");
    fs::write(&utterance, "RIFF").expect("write");
    voice::whisper(
        &hearing(dir.path()),
        &utterance,
        "model",
        "en",
        "",
        true,
        &|_| {},
    )
    .expect("whisper");
    let args = fs::read_to_string(&args).expect("args");
    let mut args: Vec<&str> = args.lines().collect();
    assert!(args[3].ends_with("1.wav"), "{args:?}");
    args[3] = "<wav>";
    assert!(args[7].parse::<usize>().is_ok(), "{args:?}");
    args[7] = "<threads>";
    assert_eq!(
        args,
        [
            "-m",
            "model",
            "-f",
            "<wav>",
            "-l",
            "en",
            "-t",
            "<threads>",
            "-ojf",
            "-of",
            "-"
        ]
    );
}

#[test]
fn whisper_takes_a_language() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"while [ "$1" != -l ]; do shift; done; echo " Language $2.""#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "en", "").expect("whisper"),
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
    whisper_cli(dir.path(), "echo Hello");
    whisper(
        &hearing(dir.path()),
        &audio(dir.path()),
        "model",
        "auto",
        "",
    )
    .expect("whisper");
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

/// A file of the bot's to play, in its private directory.
fn song(dir: &Path) -> PathBuf {
    let work = dir.join("work");
    fs::create_dir_all(&work).expect("mkdir");
    let song = work.join("1-x-song.mp3");
    fs::write(&song, "music").expect("write");
    song
}

#[test]
fn music_is_mono_at_48_khz_of_an_audio_file_only_and_10_minutes_at_most() {
    let _serial = serial();
    let dir = TempDir::new();
    let args = dir.path().join("args");
    // A wav head and 3 s of 48 kHz mono 16-bit
    script(
        dir.path(),
        "ffmpeg",
        &format!(
            "printf '%s\\n' \"$@\" > {}\nfor a; do out=$a; done; head -c {} /dev/zero > \"$out\"",
            args.display(),
            44 + 3 * 96_000
        ),
    );
    let song = song(dir.path());
    let (wav, ms) =
        voice::music(&dir.path().join("ffmpeg"), &song, voice::MUSIC_TIMEOUT).expect("music");
    assert_eq!(ms, 3000);
    assert!(wav.is_file() && wav.starts_with(dir.path().join("work")));
    assert!(!song.exists());
    let args = fs::read_to_string(&args).expect("args");
    let args: Vec<&str> = args.lines().collect();
    let input = args.iter().position(|a| *a == "-i").expect("an input");
    let has = |part: &[&str], pair: [&str; 2]| part.windows(2).any(|w| w == pair);
    assert!(
        has(&args[..input], ["-protocol_whitelist", "file,pipe"]),
        "{args:?}"
    );
    let listed = |option: &str| {
        args[..input]
            .windows(2)
            .find(|w| w[0] == option)
            .map_or_else(|| panic!("{option} in {args:?}"), |w| w[1])
    };
    let formats = listed("-format_whitelist");
    assert!(
        !formats.contains("concat") && !formats.contains("hls"),
        "{formats}"
    );
    let codecs = listed("-codec_whitelist");
    assert!(
        !codecs.contains("png") && codecs.contains("flac"),
        "{codecs}"
    );
    assert_eq!(args[input + 1], song.display().to_string());
    for pair in [
        ["-map", "0:a:0"],
        ["-ac", "1"],
        ["-ar", "48000"],
        ["-t", "600"],
        ["-c:a", "pcm_s16le"],
    ] {
        assert!(has(&args[input..], pair), "{pair:?} in {args:?}");
    }
}

#[test]
fn ffmpeg_that_writes_too_much_is_stopped() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", "head -c 100000 /dev/zero >&2");
    let song = song(dir.path());
    let err = voice::music(&dir.path().join("ffmpeg"), &song, voice::MUSIC_TIMEOUT)
        .expect_err("too much");
    assert!(err.to_string().contains("wrote over 65536 bytes"), "{err}");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

/// Runs the ffmpeg of the `PATH` with `args` in `dir`; true when it
/// worked.
fn ffmpeg_in(dir: &Path, args: &[&str]) -> bool {
    Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error"])
        .args(args)
        .current_dir(dir)
        .status()
        .expect("ffmpeg on PATH")
        .success()
}

#[test]
fn real_ffmpeg_makes_music_of_audio_files_and_of_no_list_of_files() {
    let _serial = serial();
    let dir = TempDir::new();
    let at = dir.path();
    let sine = ["-f", "lavfi", "-i", "sine=frequency=440:duration=2"];
    for (name, codec) in [
        ("a.mp3", "libmp3lame"),
        ("a.ogg", "libvorbis"),
        ("a.opus", "libopus"),
        ("a.flac", "flac"),
        ("a.m4a", "aac"),
        ("alac.m4a", "alac"),
        ("a.wav", "pcm_s24le"),
    ] {
        assert!(
            ffmpeg_in(at, &[&sine[..], &["-c:a", codec, "-y", name]].concat()),
            "{name}"
        );
    }
    assert!(ffmpeg_in(
        at,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=64x64:d=1",
            "-frames:v",
            "1",
            "-y",
            "cover.png"
        ]
    ));
    assert!(ffmpeg_in(
        at,
        &[
            "-i",
            "a.mp3",
            "-i",
            "cover.png",
            "-map",
            "0",
            "-map",
            "1",
            "-c",
            "copy",
            "-disposition:v",
            "attached_pic",
            "-y",
            "cover.mp3"
        ]
    ));
    let hls = [&sine[..], &["-f", "hls", "-y", "list.m3u8"]].concat();
    assert!(ffmpeg_in(at, &hls));
    fs::write(
        at.join("list.ffconcat"),
        "ffconcat version 1.0\nfile 'a.mp3'\n",
    )
    .expect("write");
    // Without the whitelists, ffmpeg would read the files a list names
    for list in ["list.m3u8", "list.ffconcat"] {
        let plain = ["-i", list, "-f", "wav", "-y", "plain.wav"];
        assert!(ffmpeg_in(at, &plain), "{list}");
    }
    // The copy sits beside the files that a list names
    let music = |name: &str| {
        let copy = at.join(format!("1-x-{name}"));
        fs::copy(at.join(name), &copy).expect("copy");
        let made = voice::music(Path::new("ffmpeg"), &copy, voice::MUSIC_TIMEOUT);
        assert!(!copy.exists(), "{name}");
        made
    };
    for name in [
        "a.mp3",
        "a.ogg",
        "a.opus",
        "a.flac",
        "a.m4a",
        "alac.m4a",
        "a.wav",
        "cover.mp3",
    ] {
        let (wav, ms) = music(name).unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!((1900..=2200).contains(&ms), "{name}: {ms}");
        fs::remove_file(wav).expect("remove");
    }
    for name in ["list.m3u8", "list.ffconcat", "cover.png"] {
        assert!(music(name).is_err(), "{name}");
        assert!(!at.join(format!("1-x-{name}.wav")).exists(), "{name}");
    }
}

#[test]
fn file_without_audio_is_no_music_and_leaves_nothing() {
    let _serial = serial();
    let dir = TempDir::new();
    script(
        dir.path(),
        "ffmpeg",
        "for a; do out=$a; done; echo part > \"$out\"\n\
         echo \"Stream map '0:a:0' matches no streams.\" >&2\n\
         echo 'Error opening output files: Invalid argument' >&2; exit 234",
    );
    let song = song(dir.path());
    let err = voice::music(&dir.path().join("ffmpeg"), &song, voice::MUSIC_TIMEOUT)
        .expect_err("no audio");
    assert_eq!(err.to_string(), "no audio in it");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn failed_whisper_cleans_up() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(dir.path(), "echo err >&2\nexit 1");
    let audio = audio(dir.path());
    let err = whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect_err("fails");
    assert_eq!(err.to_string(), "whisper-cli: err");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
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
    whisper_cli(dir.path(), &format!("echo ran >> {}", log.display()));
    let audio = audio(dir.path());
    let err = whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect_err("fails");
    assert_eq!(err.to_string(), "ffmpeg: bad input");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
    assert!(!log.exists());
}

#[test]
fn hung_tool_is_named() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", "sleep 5");
    let audio = audio(dir.path());
    let hearing = Hearing {
        timeout: Duration::from_millis(200),
        ..hearing(dir.path())
    };
    let started = Instant::now();
    let err = whisper(&hearing, &audio, "model", "auto", "").expect_err("times out");
    assert_eq!(err.to_string(), "ffmpeg timed out");
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn hung_whisper_cli_times_out_by_the_length_of_the_voice_message() {
    let _serial = serial();
    let dir = TempDir::new();
    // 500 ms of 16 kHz mono 16-bit wav
    script(
        dir.path(),
        "ffmpeg",
        r#"for a; do out=$a; done; head -c 16000 /dev/zero > "$out""#,
    );
    script(dir.path(), "whisper-cli", "exec sleep 300");
    let audio = audio(dir.path());
    let started = Instant::now();
    let err = whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect_err("times out");
    let took = started.elapsed();
    assert_eq!(err.to_string(), "whisper-cli timed out");
    assert!(
        (Duration::from_secs(21)..Duration::from_secs(30)).contains(&took),
        "{took:?}"
    );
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

/// The files that hearing left in `dir` and in its work directory.
fn leftovers(dir: &Path) -> Vec<PathBuf> {
    let mut left = wavs(dir);
    if let Ok(work) = fs::read_dir(dir.join("work")) {
        left.extend(work.map(|e| e.expect("entry").path()));
    }
    left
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
    whisper_cli(dir.path(), STRETCHES);
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "first [… 4 s] second"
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
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

/// A whisper-cli that hears in the `n`th stretch the word of `n`, with
/// times from 100 to 300 ms.
const TIMED_STRETCHES: &str = r#"while [ "$1" != -f ]; do shift; done
case "$2" in
  *.0.wav) word=zero;;
  *.1.wav) word=one;;
  *) word=two;;
esac
printf '{"transcription": [{"offsets": {"from": 100, "to": 300}, "text": " %s", "tokens": [{"text": " %s", "p": 0.9, "offsets": {"from": 100, "to": 300}}]}]}' $word $word"#;

#[test]
fn pause_over_3_s_between_stretches_shows_its_length() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=3.0 lavfi.silence_end=4.5 \
         lavfi.silence_start=6.0 lavfi.silence_end=9.6",
    );
    script(dir.path(), "whisper-cli", TIMED_STRETCHES);
    let (heard, _) = voice::whisper(
        &hearing(dir.path()),
        &audio(dir.path()),
        "model",
        "auto",
        "",
        false,
        &|_| {},
    )
    .expect("whisper");
    assert_eq!(heard.text, "zero … one [\u{2026} 4 s] two");
    let words: Vec<(&str, u64, u64)> = heard
        .words
        .iter()
        .map(|w| {
            (
                w.word.as_str(),
                w.start.expect("timed"),
                w.end.expect("timed"),
            )
        })
        .collect();
    assert_eq!(
        words,
        [("zero", 100, 300), ("one", 4400, 4600), ("two", 9500, 9700)]
    );
    let pauses: Vec<(usize, u64)> = heard.pauses.iter().map(|p| (p.after, p.ms)).collect();
    assert_eq!(pauses, [(0, 1500), (1, 3600)]);
    assert_eq!(heard.span, Some((100, 9700)));
}

#[test]
fn stretches_cannot_join_into_a_mark_of_the_bot() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=3.0 lavfi.silence_end=4.5",
    );
    whisper_cli(
        dir.path(),
        r#"while [ "$1" != -f ]; do shift; done
case "$2" in
  *.0.wav) echo " wait [";;
  *) echo " 12 s] go";;
esac"#,
    );
    assert_eq!(
        whisper(
            &hearing(dir.path()),
            &audio(dir.path()),
            "model",
            "auto",
            ""
        )
        .expect("whisper"),
        "wait ( \u{2026} 12 s) go"
    );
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
    whisper_cli(dir.path(), STRETCHES);
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "first"
    );
    let runs = fs::read_to_string(&runs).expect("runs");
    assert!(
        runs.contains("-af atrim=start=1.300:end=8.200,asetpts=PTS-STARTPTS "),
        "{runs}"
    );
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn recording_without_silence_is_heard_whole() {
    let _serial = serial();
    let dir = TempDir::new();
    let runs = dir.path().join("runs");
    pausing_ffmpeg(dir.path(), &runs, "");
    whisper_cli(dir.path(), STRETCHES);
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "whole"
    );
    assert_eq!(fs::read_to_string(&runs).expect("runs").lines().count(), 1);
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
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
    whisper_cli(
        dir.path(),
        "case \"$*\" in *.1.wav*) echo err >&2; exit 1;; esac",
    );
    let audio = audio(dir.path());
    let err = whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect_err("fails");
    assert_eq!(err.to_string(), "whisper-cli: err");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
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
    whisper_cli(dir.path(), "sleep 0.6; echo heard");
    let audio = audio(dir.path());
    let hearing = Hearing {
        timeout: Duration::from_secs(1),
        ..hearing(dir.path())
    };
    let err = whisper(&hearing, &audio, "model", "auto", "").expect_err("times out");
    assert_eq!(err.to_string(), "whisper-cli timed out");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn whisper_writes_through_no_link_beside_the_recording() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=3.0 lavfi.silence_end=4.5",
    );
    whisper_cli(dir.path(), "echo heard");
    let call = dir.path().join("call");
    fs::create_dir(&call).expect("mkdir");
    let audio = call.join("1.wav");
    fs::write(&audio, "").expect("write");
    let target = dir.path().join("target");
    fs::write(&target, "kept").expect("write");
    for name in ["1.wav.wav", "1.wav.0.wav", "1.wav.1.wav"] {
        std::os::unix::fs::symlink(&target, call.join(name)).expect("link");
    }
    let heard = whisper(&hearing(dir.path()), &audio, "model", "auto", "");
    assert_eq!(fs::read_to_string(&target).expect("read"), "kept");
    assert_eq!(heard.expect("whisper"), "heard … heard");
}

#[test]
fn recording_that_is_a_symlink_is_refused() {
    let _serial = serial();
    let dir = TempDir::new();
    let runs = dir.path().join("runs");
    pausing_ffmpeg(dir.path(), &runs, "");
    whisper_cli(dir.path(), "echo heard");
    let secret = dir.path().join("secret");
    fs::write(&secret, "").expect("write");
    let audio = dir.path().join("a.wav");
    std::os::unix::fs::symlink(&secret, &audio).expect("link");
    whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect_err("refused");
    assert!(!runs.exists());
}

#[test]
fn ffmpeg_and_whisper_share_one_timeout() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=3.0 lavfi.silence_end=4.5",
    );
    let ffmpeg = dir.path().join("ffmpeg");
    let body = fs::read_to_string(&ffmpeg).expect("read");
    fs::write(&ffmpeg, body.replacen('\n', "\nsleep 0.6\n", 1)).expect("write");
    whisper_cli(dir.path(), "echo heard");
    let hearing = Hearing {
        timeout: Duration::from_secs(1),
        ..hearing(dir.path())
    };
    let err = whisper(&hearing, &audio(dir.path()), "model", "auto", "").expect_err("times out");
    assert_eq!(err.to_string(), "ffmpeg timed out");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn whisper_runs_on_the_gpu_that_is_set() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"while [ $# -gt 0 ] && [ "$1" != -dev ]; do shift; done; echo "device $2""#,
    );
    let hearing = Hearing {
        gpu: Some(1),
        ..hearing(dir.path())
    };
    assert_eq!(
        whisper(&hearing, &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "device 1"
    );
}

#[test]
fn failed_gpu_run_is_heard_on_the_cpu() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"case " $* " in *" -ng "*) echo "on the CPU";; *) echo "no device" >&2; exit 1;; esac"#,
    );
    let hearing = Hearing {
        gpu: Some(0),
        ..hearing(dir.path())
    };
    assert_eq!(
        whisper(&hearing, &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "on the CPU"
    );
}

#[test]
fn gpu_run_that_times_out_leaves_the_cpu_its_own_time() {
    let _serial = serial();
    let dir = TempDir::new();
    // 500 ms of 16 kHz mono 16-bit wav
    script(
        dir.path(),
        "ffmpeg",
        r#"for a; do out=$a; done; head -c 16000 /dev/zero > "$out""#,
    );
    whisper_cli(
        dir.path(),
        r#"case " $* " in *" -ng "*) echo "on the CPU";; *) exec sleep 300;; esac"#,
    );
    let hearing = Hearing {
        gpu: Some(0),
        ..hearing(dir.path())
    };
    assert_eq!(
        whisper(&hearing, &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "on the CPU"
    );
}

#[test]
fn no_gpu_set_leaves_the_choice_to_whisper() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"case " $* " in *" -dev "*|*" -ng "*) echo set;; *) echo unset;; esac"#,
    );
    assert_eq!(
        whisper(
            &hearing(dir.path()),
            &audio(dir.path()),
            "model",
            "auto",
            ""
        )
        .expect("whisper"),
        "unset"
    );
}

#[test]
fn whisper_gets_the_hint() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"while [ $# -gt 0 ] && [ "$1" != --prompt ]; do shift; done; echo " $2""#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(
            &hearing(dir.path()),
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
    whisper_cli(
        dir.path(),
        r#"case " $* " in *" --prompt "*) echo prompt;; *) echo none;; esac"#,
    );
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "none"
    );
}

/// What whisper-cli prints with `-ojf -of -`: a word of two tokens below
/// the bound, one at it, punctuation and special tokens heard unsure.
const HEARD_JSON: &str = r#"{"transcription": [
  {"text": " Restart herdr on Vladow, now.", "tokens": [
    {"text": "[_BEG_]", "p": 0.1},
    {"text": " Restart", "p": 0.9},
    {"text": " her", "p": 0.95},
    {"text": "dr", "p": 0.4},
    {"text": " on", "p": 0.99},
    {"text": " Vlad", "p": 0.8},
    {"text": "ow", "p": 0.39},
    {"text": ",", "p": 0.01},
    {"text": " now", "p": 0.97},
    {"text": ".", "p": 0.2},
    {"text": "[_TT_150]", "p": 0.01}
  ]},
  {"text": " [BLANK_AUDIO]", "tokens": [{"text": " [BLANK_AUDIO]", "p": 0.1}]}
]}"#;

/// A whisper-cli that prints [`HEARD_JSON`] for `-ojf -of -`, else
/// `plain`.
fn json_whisper(dir: &Path) {
    let json = dir.join("heard.json");
    fs::write(&json, HEARD_JSON).expect("write");
    script(
        dir,
        "whisper-cli",
        &format!(
            r#"case " $* " in *" -ojf -of - "*) cat {};; *) echo plain;; esac"#,
            json.display()
        ),
    );
}

#[test]
fn unsure_words_are_marked() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    json_whisper(dir.path());
    let hearing = Hearing {
        mark_unsure: true,
        ..hearing(dir.path())
    };
    assert_eq!(
        whisper(&hearing, &audio(dir.path()), "model", "auto", "").expect("whisper"),
        "Restart herdr on [Vladow?], now."
    );
}

#[test]
fn unmarked_text_has_no_marks() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    json_whisper(dir.path());
    assert_eq!(
        whisper(
            &hearing(dir.path()),
            &audio(dir.path()),
            "model",
            "auto",
            ""
        )
        .expect("whisper"),
        "Restart herdr on Vladow, now."
    );
}

#[test]
fn unreadable_json_fails() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    script(dir.path(), "whisper-cli", "echo plain");
    let err = whisper(
        &hearing(dir.path()),
        &audio(dir.path()),
        "model",
        "auto",
        "",
    )
    .expect_err("no JSON");
    assert!(err.to_string().starts_with("whisper-cli: "), "{err}");
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

/// A whisper-cli that names its VAD arguments, or `none`.
const VAD_ARGS: &str = r#"while [ $# -gt 0 ] && [ "$1" != --vad ]; do shift; done
echo "${*:-none}""#;

#[test]
fn vad_model_is_used_once_it_is_there() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(dir.path(), VAD_ARGS);
    let vad = dir.path().join("silero.bin");
    let with_vad = Hearing {
        vad: Some(vad.clone()),
        ..hearing(dir.path())
    };
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&with_vad, &audio, "model", "auto", "").expect("whisper"),
        "none"
    );
    fs::write(&vad, "").expect("write");
    assert_eq!(
        whisper(&with_vad, &audio, "model", "auto", "").expect("whisper"),
        format!("--vad -vm {} -vsd 1000 -vp 200", vad.display())
    );
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "auto", "").expect("whisper"),
        "none"
    );
}

#[test]
fn failed_vad_run_is_heard_without_vad() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"case " $* " in *" --vad "*) echo "bad VAD model" >&2; exit 1;; *) echo heard;; esac"#,
    );
    let vad = dir.path().join("silero.bin");
    fs::write(&vad, "").expect("write");
    for gpu in [None, Some(0)] {
        let hearing = Hearing {
            vad: Some(vad.clone()),
            gpu,
            ..hearing(dir.path())
        };
        let lines = RefCell::new(Vec::new());
        let log = |line: &str| lines.borrow_mut().push(line.to_owned());
        let (heard, runs) = voice::whisper(
            &hearing,
            &audio(dir.path()),
            "model",
            "auto",
            "",
            false,
            &log,
        )
        .expect("whisper");
        assert_eq!(heard.text, "heard", "{gpu:?}");
        let failed: Vec<bool> = runs.whisper.iter().map(|(_, failed)| *failed).collect();
        assert_eq!(failed, [true, false], "{gpu:?}");
        assert_eq!(
            lines.into_inner(),
            ["error: whisper-cli: bad VAD model; heard again without VAD"],
            "{gpu:?}"
        );
    }
}

/// A transcriber in `dir` with a model there, the vocabulary file
/// `vocabulary` and the VAD model `vad`; the lines of its journal.
fn transcriber(
    dir: &Path,
    vocabulary: Option<PathBuf>,
    vad: Option<PathBuf>,
) -> (Transcriber, Rc<RefCell<Vec<String>>>) {
    let model = dir.join("ggml.bin");
    fs::write(&model, "").expect("write");
    let lines = Rc::new(RefCell::new(Vec::new()));
    let log = {
        let lines = Rc::clone(&lines);
        move |line: &str| lines.borrow_mut().push(line.to_owned())
    };
    let hearing = Hearing {
        vad,
        ..hearing(dir)
    };
    let transcriber = Transcriber::new(hearing, model, "auto".into(), vocabulary, log);
    (transcriber, lines)
}

#[test]
fn vocabulary_is_read_at_each_voice_message() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(
        dir.path(),
        r#"while [ $# -gt 0 ] && [ "$1" != --prompt ]; do shift; done; echo " $2""#,
    );
    let file = dir.path().join("vocabulary");
    let (transcriber, lines) = transcriber(dir.path(), Some(file.clone()), None);
    let hear = || {
        transcriber
            .hear(&audio(dir.path()), false)
            .expect("heard")
            .0
            .text
    };
    fs::write(&file, "zorblat\n").expect("write");
    assert_eq!(hear(), "zorblat");
    fs::write(&file, "# names\nQuindle\nMira Vale\n").expect("write");
    assert_eq!(hear(), "Quindle, Mira Vale");
    fs::remove_file(&file).expect("rm");
    assert_eq!(hear(), "");
    assert_eq!(hear(), "");
    fs::write(&file, format!("{}\n", "zorblat".repeat(100)).repeat(2)).expect("write");
    assert_eq!(hear(), "");
    fs::write(&file, "zorblat\n").expect("write");
    hear();
    fs::remove_file(&file).expect("rm");
    hear();
    let missing = format!("vocabulary: {}: ", file.display());
    let lines = lines.borrow();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].starts_with(&missing), "{lines:?}");
    assert_eq!(lines[1], "vocabulary: 2 words do not fit");
    assert!(lines[2].starts_with(&missing), "{lines:?}");
}

#[test]
fn missing_vad_model_is_logged_once() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(dir.path(), "echo heard");
    let vad = dir.path().join("silero.bin");
    let (transcriber, lines) = transcriber(dir.path(), None, Some(vad.clone()));
    let hear = || {
        transcriber
            .hear(&audio(dir.path()), false)
            .expect("heard")
            .0
            .text
    };
    assert_eq!(hear(), "heard");
    assert_eq!(hear(), "heard");
    fs::write(&vad, "").expect("write");
    hear();
    fs::remove_file(&vad).expect("rm");
    hear();
    let missing = format!("vad: {}: missing; voice is heard without it", vad.display());
    assert_eq!(*lines.borrow(), [missing.clone(), missing]);
}

#[test]
fn missing_model_is_said_to_be_downloading_until_it_is_there() {
    let _serial = serial();
    let dir = TempDir::new();
    script(dir.path(), "ffmpeg", FFMPEG);
    whisper_cli(dir.path(), "echo heard");
    let model = dir.path().join("ggml.bin");
    let transcriber = Transcriber::new(
        hearing(dir.path()),
        model.clone(),
        "auto".into(),
        None,
        |_| {},
    );
    let err = transcriber
        .hear(&audio(dir.path()), false)
        .expect_err("no model yet");
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert!(err.to_string().contains("still downloading"), "{err}");
    fs::write(&model, "").expect("write");
    assert_eq!(
        transcriber
            .hear(&audio(dir.path()), false)
            .expect("heard")
            .0
            .text,
        "heard"
    );
}

#[test]
fn stretch_without_speech_is_left_out() {
    let _serial = serial();
    let dir = TempDir::new();
    pausing_ffmpeg(
        dir.path(),
        &dir.path().join("runs"),
        "lavfi.silence_start=2.0 lavfi.silence_end=3.5 lavfi.silence_start=6.0 lavfi.silence_end=7.25",
    );
    whisper_cli(
        dir.path(),
        r#"case "$*" in
  *.0.wav*--vad*) ;;
  *.0.wav*) echo " Sous-titrage Société Radio-Canada";;
  *.1.wav*) echo " restart it";;
  *) echo " restart it now";;
esac"#,
    );
    let vad = dir.path().join("silero.bin");
    fs::write(&vad, "").expect("write");
    let audio = audio(dir.path());
    assert_eq!(
        whisper(&hearing(dir.path()), &audio, "model", "en", "").expect("whisper"),
        "Sous-titrage Société Radio-Canada … restart it … restart it now"
    );
    let hearing = Hearing {
        vad: Some(vad),
        ..hearing(dir.path())
    };
    assert_eq!(
        whisper(&hearing, &audio, "model", "en", "").expect("whisper"),
        "restart it … restart it now"
    );
    assert_eq!(leftovers(dir.path()), Vec::<PathBuf>::new());
}

/// A 16-bit mono wav of `ms` of silence at 24 kHz, with a `LIST` chunk
/// before its data.
fn speech_wav(ms: u32) -> Vec<u8> {
    wav_at(24_000, ms)
}

/// `speech_wav` at `rate`.
fn wav_at(rate: u32, ms: u32) -> Vec<u8> {
    let size = ms * rate * 2 / 1000;
    let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0LIST\x05\0\0\0INFOx\0data");
    wav.extend(size.to_le_bytes());
    wav.resize(wav.len() + size as usize, 0);
    wav
}

/// A voice server on `socket` that answers one request with `reply`; the
/// request it got.
fn voice_server(socket: &Path, reply: Vec<u8>) -> thread::JoinHandle<String> {
    server_with(socket, reply, || {})
}

/// A server on `socket` that runs `before` once it has the whole request,
/// then answers it with `reply`; the request it got.
fn server_with(
    socket: &Path,
    reply: Vec<u8>,
    before: impl FnOnce() + Send + 'static,
) -> thread::JoinHandle<String> {
    let listener = UnixListener::bind(socket).expect("bind");
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let request = request_of(&mut stream);
        before();
        stream.write_all(&reply).expect("write");
        request
    })
}

/// A server on `socket` that answers a request with each of `replies` in
/// turn; the requests it got.
fn server_each(socket: &Path, replies: Vec<Vec<u8>>) -> thread::JoinHandle<Vec<String>> {
    let listener = UnixListener::bind(socket).expect("bind");
    thread::spawn(move || {
        replies
            .iter()
            .map(|reply| {
                let (mut stream, _) = listener.accept().expect("accept");
                let request = request_of(&mut stream);
                stream.write_all(reply).expect("write");
                request
            })
            .collect()
    })
}

/// The whole request on `stream`.
fn request_of(stream: &mut std::os::unix::net::UnixStream) -> String {
    let mut request = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let n = stream.read(&mut buf).expect("read");
        request.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&request);
        let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
            head.lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .and_then(|n| n.parse::<usize>().ok())
                .is_none_or(|n| n == body.len())
        });
        if n == 0 || whole {
            break;
        }
    }
    String::from_utf8(request).expect("utf-8")
}

fn http(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut reply = format!("HTTP/1.1 {status}\r\n{headers}\r\n").into_bytes();
    reply.extend_from_slice(body);
    reply
}

#[test]
fn voice_server_speaks_a_wav() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let wav = speech_wav(1500);
    let headers = format!(
        "Content-Type: audio/wav\r\nContent-Length: {}\r\n",
        wav.len()
    );
    let server = voice_server(&socket, http("200 OK", &headers, &wav));
    let out = dir.path().join("reply");
    let spoken = speak(
        &speaking(dir.path()),
        &socket,
        "Hello \"you\".",
        &out,
        Audio::Wav,
    );
    assert_eq!(spoken.expect("spoken"), (wav, 1500));
    let request = server.join().expect("server");
    assert!(
        request.starts_with("POST /v1/audio/speech HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(request.contains("\r\nConnection: close\r\n"), "{request}");
    assert!(
        request.ends_with(r#"{"model":"phonon","input":"Hello \"you\"."}"#),
        "{request}"
    );
}

#[test]
fn chunked_wav_is_spoken_through_ffmpeg_and_cleans_up() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let wav = speech_wav(500);
    let mut body = Vec::new();
    for part in wav.chunks(7000) {
        body.extend(format!("{:x}\r\n", part.len()).bytes());
        body.extend_from_slice(part);
        body.extend(b"\r\n");
    }
    body.extend(b"0\r\n\r\n");
    let server = voice_server(
        &socket,
        http("200 OK", "Transfer-Encoding: chunked\r\n", &body),
    );
    let runs = dir.path().join("runs");
    script(
        dir.path(),
        "ffmpeg",
        &format!(
            r#"echo "$*" >> {runs}; while [ "$1" != -i ]; do shift; done; cmp "$2" {dir}/sent.wav >> {runs}
for a; do out=$a; done; echo opus > "$out""#,
            runs = runs.display(),
            dir = dir.path().display()
        ),
    );
    fs::write(dir.path().join("sent.wav"), &wav).expect("write");
    let out = dir.path().join("reply");
    let (ogg, ms) = speak(&speaking(dir.path()), &socket, "Hi.", &out, Audio::Ogg).expect("spoken");
    assert_eq!((ogg.as_slice(), ms), (&b"opus\n"[..], 500));
    server.join().expect("server");
    let o = out.display();
    assert_eq!(
        fs::read_to_string(&runs).expect("runs"),
        format!(
            "-nostdin -loglevel error -i {o}.wav -ac 1 -c:a libopus -b:a 24k -application voip -y {o}.ogg\n"
        )
    );
    let left: Vec<_> = fs::read_dir(dir.path())
        .expect("list")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("reply"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn failed_encoding_is_the_error_of_speak() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let wav = speech_wav(500);
    let headers = format!("Content-Length: {}\r\n", wav.len());
    let server = voice_server(&socket, http("200 OK", &headers, &wav));
    script(dir.path(), "ffmpeg", r#"echo "no opus" >&2; exit 1"#);
    let out = dir.path().join("reply");
    // A file that cannot be removed
    fs::create_dir_all(dir.path().join("reply.ogg/x")).expect("mkdir");
    let err = speak(&speaking(dir.path()), &socket, "Hi.", &out, Audio::Ogg).expect_err("fails");
    server.join().expect("server");
    assert!(err.to_string().contains("no opus"), "{err}");
    assert!(!dir.path().join("reply.wav").exists());
}

/// `body` as one chunk of a chunked reply.
fn chunk(body: &[u8]) -> Vec<u8> {
    let mut chunk = format!("{:x}\r\n", body.len()).into_bytes();
    chunk.extend_from_slice(body);
    chunk.extend(b"\r\n");
    chunk
}

/// The JSON of the event of the voice server that carries `pcm`.
fn delta_json(pcm: &[u8]) -> String {
    use base64::Engine as _;
    let audio = base64::engine::general_purpose::STANDARD.encode(pcm);
    format!(r#"{{"type":"speech.audio.delta","audio":"{audio}"}}"#)
}

/// The event of the voice server that carries `pcm`, as one chunk.
fn delta(pcm: &[u8]) -> Vec<u8> {
    chunk(format!("data: {}", delta_json(pcm)).as_bytes())
        .into_iter()
        .chain(chunk(b"\n\n"))
        .collect()
}

/// The head of a stream of the voice server.
const STREAM_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n\
    Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n";

/// The end of a stream of the voice server that made all its audio.
fn stream_end() -> Vec<u8> {
    [
        chunk(b"data: {\"type\":\"speech.audio.done\",\"timing\":{\"ttft_ms\":30}}\n\n"),
        chunk(b"data: [DONE]\n\n"),
        b"0\r\n\r\n".to_vec(),
    ]
    .concat()
}

/// A voice server on `socket` that streams `first`, then `rest` once
/// `gate` opens; the request it got.
fn stream_server(
    socket: &Path,
    first: Vec<u8>,
    rest: Vec<u8>,
    gate: std::sync::mpsc::Receiver<()>,
) -> thread::JoinHandle<String> {
    let listener = UnixListener::bind(socket).expect("bind");
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let request = request_of(&mut stream);
        stream.write_all(&first).expect("write");
        let _ = gate.recv();
        let _ = stream.write_all(&rest);
        request
    })
}

/// The data size in the header of the wav `file`, and its audio.
fn grown(file: &Path) -> (u32, Vec<u8>) {
    let wav = fs::read(file).expect("the wav");
    let size = u32::from_le_bytes(wav[40..44].try_into().expect("a header"));
    (size, wav[44..].to_vec())
}

#[test]
fn voice_streams_into_a_wav_that_grows_and_the_first_audio_goes_before_the_rest() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let (first, rest) = (vec![1; 4800], vec![2; 9600]);
    let (open, gate) = std::sync::mpsc::channel();
    let server = stream_server(
        &socket,
        [STREAM_HEAD.to_vec(), delta(&first)].concat(),
        [delta(&rest), stream_end()].concat(),
        gate,
    );
    let file = dir.path().join("say-1.wav");
    let mut seen = None;
    let ms = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {
        seen = Some(grown(&file));
        open.send(()).expect("the server waits");
    })
    .expect("spoken");
    assert_eq!(seen, Some((voice::GROWING, first.clone())));
    assert_eq!(ms, 300);
    assert_eq!(grown(&file), (14_400, [first, rest].concat()));
    let wav = fs::read(&file).expect("the wav");
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(
        u32::from_le_bytes(wav[4..8].try_into().expect("size")),
        14_436
    );
    assert_eq!(
        u32::from_le_bytes(wav[24..28].try_into().expect("rate")),
        24_000
    );
    let request = server.join().expect("server");
    assert!(
        request.ends_with(
            r#"{"model":"phonon-stream","input":"Hi.","response_format":"pcm","stream_format":"sse"}"#
        ),
        "{request}"
    );
}

#[test]
fn stream_that_fails_midway_fails_and_its_wav_ends_with_what_came() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let failed = chunk(b"data: {\"type\":\"error\",\"error\":{\"message\":\"out of memory\"}}\n\n");
    let ends = [
        [failed, b"0\r\n\r\n".to_vec()].concat(),
        b"0\r\n\r\n".to_vec(),
        Vec::new(),
    ];
    for end in ends {
        let (open, gate) = std::sync::mpsc::channel();
        let server = stream_server(
            &socket,
            [STREAM_HEAD.to_vec(), delta(&[7; 480])].concat(),
            end.clone(),
            gate,
        );
        let file = dir.path().join("say-1.wav");
        let mut begun = false;
        let err = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {
            begun = true;
            open.send(()).expect("the server waits");
        })
        .expect_err("fails");
        server.join().expect("server");
        assert!(begun);
        let why = err.to_string();
        assert!(
            why.contains("out of memory") || why.contains("ends"),
            "{why}"
        );
        assert_eq!(grown(&file), (480, vec![7; 480]));
        fs::remove_file(&file).expect("remove");
        fs::remove_file(&socket).expect("remove");
    }
}

#[test]
fn voice_server_that_cannot_stream_makes_the_whole_wav_into_the_file() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let wav = speech_wav(500);
    let refused = br#"{"error":{"message":"unknown model id: phonon-stream"}}"#;
    let refused = http(
        "500 Internal Server Error",
        &format!("Content-Length: {}\r\n", refused.len()),
        refused,
    );
    let whole = http(
        "200 OK",
        &format!("Content-Length: {}\r\n", wav.len()),
        &wav,
    );
    let server = server_each(&socket, vec![refused, whole]);
    let file = dir.path().join("say-1.wav");
    let mut begun = 0;
    let ms = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {
        begun += 1;
    })
    .expect("spoken");
    assert_eq!((ms, begun), (500, 1));
    assert_eq!(fs::read(&file).expect("the wav"), wav);
    let requests = server.join().expect("server");
    assert!(requests[0].contains(r#""model":"phonon-stream""#));
    assert!(requests[1].ends_with(r#"{"model":"phonon","input":"Hi."}"#));
}

/// The reply of a voice server to a whole wav `wav`.
fn whole_reply(wav: &[u8]) -> Vec<u8> {
    http("200 OK", &format!("Content-Length: {}\r\n", wav.len()), wav)
}

#[test]
fn stream_that_fails_before_its_audio_gives_way_to_the_whole_wav() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let wav = speech_wav(500);
    let failed = [
        STREAM_HEAD.to_vec(),
        chunk(b"data: {\"type\":\"error\",\"error\":{\"message\":\"no audio\"}}\n\n"),
        b"0\r\n\r\n".to_vec(),
    ]
    .concat();
    let server = server_each(&socket, vec![failed, whole_reply(&wav)]);
    let file = dir.path().join("say-1.wav");
    let mut begun = 0;
    let ms = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {
        begun += 1;
    })
    .expect("spoken");
    assert_eq!((ms, begun), (500, 1));
    assert_eq!(fs::read(&file).expect("the wav"), wav);
    let requests = server.join().expect("server");
    assert!(requests[1].ends_with(r#"{"model":"phonon","input":"Hi."}"#));
}

#[test]
fn stream_that_stalls_after_its_audio_fails_and_its_wav_ends() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let (open, gate) = std::sync::mpsc::channel();
    let server = stream_server(
        &socket,
        [STREAM_HEAD.to_vec(), delta(&[7; 480])].concat(),
        Vec::new(),
        gate,
    );
    let file = dir.path().join("say-1.wav");
    let speaking = Speaking {
        stall: Duration::from_millis(200),
        ..speaking(dir.path())
    };
    let started = Instant::now();
    let err = voice::speak_into(&speaking, &socket, "Hi.", &file, true, || {}).expect_err("stalls");
    assert!(started.elapsed() < Duration::from_secs(5), "{err}");
    assert!(err.to_string().contains("timed out"), "{err}");
    assert_eq!(grown(&file), (480, vec![7; 480]));
    open.send(()).expect("the server waits");
    server.join().expect("server");
}

#[test]
fn stream_reads_events_whose_lines_end_in_cr_lf_and_refuses_one_too_long() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let mut body = Vec::new();
    for data in [
        delta_json(&[5; 480]),
        r#"{"type":"speech.audio.done"}"#.to_owned(),
        "[DONE]".to_owned(),
    ] {
        body.extend(chunk(format!("data: {data}\r\n\r\n").as_bytes()));
    }
    body.extend(b"0\r\n\r\n");
    let (open, gate) = std::sync::mpsc::channel();
    let server = stream_server(
        &socket,
        [STREAM_HEAD.to_vec(), body].concat(),
        Vec::new(),
        gate,
    );
    let file = dir.path().join("say-1.wav");
    let ms = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {})
        .expect("spoken");
    open.send(()).expect("the server waits");
    server.join().expect("server");
    assert_eq!((ms, grown(&file)), (10, (480, vec![5; 480])));
    fs::remove_file(&file).expect("remove");
    fs::remove_file(&socket).expect("remove");
    let long = chunk(&vec![b'a'; (1 << 20) + 1]);
    let (open, gate) = std::sync::mpsc::channel();
    let first = [STREAM_HEAD.to_vec(), delta(&[5; 480]), long].concat();
    let server = stream_server(&socket, first, Vec::new(), gate);
    let err = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {})
        .expect_err("too long");
    open.send(()).expect("the server waits");
    server.join().expect("server");
    assert!(err.to_string().contains("too long"), "{err}");
}

#[test]
fn speaker_streams_only_while_the_whole_wavs_of_the_server_are_at_its_rate() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let other = wav_at(22_050, 500);
    let server = server_each(&socket, vec![whole_reply(&other), whole_reply(&other)]);
    let out = dir.path().join("own/speech");
    let speaker = Speaker::new(speaking(dir.path()), socket, out);
    speaker.speak("Hi.", Audio::Wav).expect("a wav");
    let file = dir.path().join("say-1.wav");
    let ms = speaker.speak_into("Hi.", &file, || {}).expect("spoken");
    assert_eq!(ms, 500);
    assert_eq!(fs::read(&file).expect("the wav"), other);
    let requests = server.join().expect("server");
    assert!(
        requests[1].ends_with(r#"{"model":"phonon","input":"Hi."}"#),
        "{}",
        requests[1]
    );
}

#[test]
fn stream_does_not_write_through_a_link_in_place_of_its_file() {
    let _serial = serial();
    let dir = TempDir::new();
    // No server: the file comes before the request
    let socket = dir.path().join("speak.sock");
    let target = dir.path().join("target");
    fs::write(&target, "kept").expect("write");
    let file = dir.path().join("say-1.wav");
    std::os::unix::fs::symlink(&target, &file).expect("link");
    let spoken = voice::speak_into(&speaking(dir.path()), &socket, "Hi.", &file, true, || {});
    assert!(spoken.is_err_and(|err| !matches!(err, herdr_matrix::Error::Refused(_))));
    assert_eq!(fs::read_to_string(&target).expect("read"), "kept");
}

#[test]
fn failed_ffmpeg_is_the_error_of_whisper() {
    let _serial = serial();
    let dir = TempDir::new();
    // Leaves a file that cannot be removed
    script(
        dir.path(),
        "ffmpeg",
        r#"for a; do out=$a; done; mkdir -p "$out/x"; echo "bad audio" >&2; exit 1"#,
    );
    let err = whisper(
        &hearing(dir.path()),
        &audio(dir.path()),
        "model",
        "auto",
        "",
    )
    .expect_err("fails");
    assert!(err.to_string().contains("bad audio"), "{err}");
}

#[test]
fn voice_server_error_carries_its_message() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let body = br#"{"error":{"message":"unknown model id","type":"invalid_request_error"}}"#;
    let headers = format!("Content-Length: {}\r\n", body.len());
    let server = voice_server(&socket, http("400 Bad Request", &headers, body));
    let err = speak(
        &speaking(dir.path()),
        &socket,
        "Hi.",
        &dir.path().join("reply"),
        Audio::Wav,
    )
    .expect_err("fails");
    server.join().expect("server");
    assert_eq!(
        err.to_string(),
        "the voice server answered 400: unknown model id"
    );
}

#[test]
fn voice_server_reply_without_a_wav_fails() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let server = voice_server(&socket, http("200 OK", "", b"busy\n"));
    let err = speak(
        &speaking(dir.path()),
        &socket,
        "Hi.",
        &dir.path().join("reply"),
        Audio::Wav,
    )
    .expect_err("fails");
    server.join().expect("server");
    assert_eq!(err.to_string(), "the voice server sent no wav: busy");
}

#[test]
fn missing_voice_server_is_refused() {
    let dir = TempDir::new();
    let err = speak(
        &speaking(dir.path()),
        &dir.path().join("speak.sock"),
        "Hi.",
        &dir.path().join("reply"),
        Audio::Wav,
    )
    .expect_err("refused");
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert_eq!(
        err.to_string(),
        "the voice is not ready; it may still start or download"
    );
}

#[test]
fn voice_server_is_ready_when_its_health_is_ok() {
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    assert!(!voice::ready(&socket));
    let body = br#"{"status":"ok","models":1}"#;
    let headers = format!("Content-Length: {}\r\n", body.len());
    let server = voice_server(&socket, http("200 OK", &headers, body));
    assert!(voice::ready(&socket));
    let request = server.join().expect("server");
    assert!(request.starts_with("GET /health HTTP/1.1\r\n"), "{request}");
    fs::remove_file(&socket).expect("remove");
    let server = voice_server(&socket, http("503 Service Unavailable", "", b""));
    assert!(!voice::ready(&socket));
    server.join().expect("server");
}

#[test]
fn voice_server_that_does_not_answer_is_not_ready() {
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let _listener = UnixListener::bind(&socket).expect("bind");
    let started = Instant::now();
    assert!(!voice::ready(&socket));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn hung_voice_server_times_out() {
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let _listener = UnixListener::bind(&socket).expect("bind");
    let speaking = Speaking {
        timeout: Duration::from_millis(200),
        ..speaking(dir.path())
    };
    let started = Instant::now();
    let err = speak(
        &speaking,
        &socket,
        "Hi.",
        &dir.path().join("reply"),
        Audio::Wav,
    )
    .expect_err("times out");
    assert_eq!(err.to_string(), "the voice server timed out");
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn hung_voice_server_is_left_alone_for_a_while() {
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let accepting = listener.try_clone().expect("clone");
    // Accepts each connection and keeps it open, without a word
    thread::spawn(move || {
        let mut held = Vec::new();
        for stream in accepting.incoming() {
            held.push(stream);
        }
    });
    let speaking = Speaking {
        timeout: Duration::from_millis(200),
        ..speaking(dir.path())
    };
    let speaker = Speaker::new(speaking, socket, dir.path().join("speech/reply"));
    let err = speaker.speak("Hi.", Audio::Wav).expect_err("times out");
    assert_eq!(err.to_string(), "the voice server timed out");
    let started = Instant::now();
    let err = speaker.speak("Hi.", Audio::Wav).expect_err("left alone");
    assert!(started.elapsed() < Duration::from_millis(100));
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert_eq!(
        err.to_string(),
        "the voice server did not answer in time; the bot tries it again in 60 s"
    );
}

#[test]
fn speaker_beside_one_that_timed_out_leaves_the_server_alone_too() {
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
        }
    });
    let short = || Speaking {
        timeout: Duration::from_millis(200),
        ..speaking(dir.path())
    };
    let first = Speaker::new(short(), socket, dir.path().join("speech/reply"));
    let second = first.clone();
    let worker = thread::spawn(move || first.speak("Hi.", Audio::Wav).map(|_| ()));
    let err = worker.join().expect("joined").expect_err("times out");
    assert_eq!(err.to_string(), "the voice server timed out");
    let started = Instant::now();
    let err = second.speak("Hi.", Audio::Wav).expect_err("left alone");
    assert!(started.elapsed() < Duration::from_millis(100));
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
}

#[test]
fn failed_ffmpeg_of_speech_is_named_and_cleans_up() {
    let _serial = serial();
    let dir = TempDir::new();
    let socket = dir.path().join("speak.sock");
    let wav = speech_wav(100);
    let headers = format!("Content-Length: {}\r\n", wav.len());
    let server = voice_server(&socket, http("200 OK", &headers, &wav));
    script(
        dir.path(),
        "ffmpeg",
        "echo 'Unknown encoder libopus' >&2; exit 1",
    );
    let err = speak(
        &speaking(dir.path()),
        &socket,
        "Hello.",
        &dir.path().join("reply"),
        Audio::Ogg,
    )
    .expect_err("fails");
    server.join().expect("server");
    assert_eq!(err.to_string(), "ffmpeg: Unknown encoder libopus");
    for suffix in ["wav", "ogg"] {
        assert!(
            !dir.path().join(format!("reply.{suffix}")).exists(),
            "{suffix}"
        );
    }
}

/// The root mean square of the 16-bit samples of `wav`.
fn rms(wav: &[u8]) -> f64 {
    let at = wav.windows(4).position(|w| w == b"data").expect("data") + 8;
    let samples: Vec<f64> = wav[at..]
        .chunks_exact(2)
        .map(|s| f64::from(i16::from_le_bytes([s[0], s[1]])))
        .collect();
    let n = f64::from(u32::try_from(samples.len().max(1)).expect("short"));
    (samples.iter().map(|s| s * s).sum::<f64>() / n).sqrt()
}

/// The real voice server on the socket `HERDR_MATRIX_TEST_SPEAK_SOCKET`
/// names: a wav that is not silent, and an Ogg of it by the ffmpeg on
/// `PATH`.
#[test]
#[ignore = "needs a voice server: set HERDR_MATRIX_TEST_SPEAK_SOCKET"]
fn real_voice_server_speaks() {
    let socket = std::env::var_os("HERDR_MATRIX_TEST_SPEAK_SOCKET")
        .expect("HERDR_MATRIX_TEST_SPEAK_SOCKET names the socket of a voice server");
    let dir = TempDir::new();
    let speaking = Speaking {
        timeout: Duration::from_mins(1),
        ..Speaking::default()
    };
    let text = "Hello. The tests pass, and the build is ready for tonight.";
    let out = dir.path().join("reply");
    let started = Instant::now();
    let (wav, ms) = speak(&speaking, Path::new(&socket), text, &out, Audio::Wav).expect("wav");
    let took = started.elapsed();
    let rms = rms(&wav);
    eprintln!(
        "real voice: {ms} ms of audio in {} ms, RTF {:.3}, RMS {rms:.0}",
        took.as_millis(),
        took.as_secs_f64() / Duration::from_millis(ms).as_secs_f64()
    );
    assert!(ms > 1000 && rms > 300.0, "{ms} ms, RMS {rms}");
    let (ogg, ogg_ms) = speak(&speaking, Path::new(&socket), text, &out, Audio::Ogg).expect("ogg");
    assert!(ogg.starts_with(b"OggS") && ogg_ms > 1000, "{ogg_ms}");
    let file = dir.path().join("say-1.wav");
    let started = Instant::now();
    let mut first = None;
    let ms = voice::speak_into(&speaking, Path::new(&socket), text, &file, true, || {
        first = Some(started.elapsed());
    })
    .expect("stream");
    let first = first.expect("begun");
    let level = crate::rms(&fs::read(&file).expect("the wav"));
    eprintln!(
        "real stream: first audio in {} ms, {ms} ms of audio in {} ms, RMS {level:.0}",
        first.as_millis(),
        started.elapsed().as_millis()
    );
    assert!(ms > 1000 && level > 300.0, "{ms} ms, RMS {level}");
    assert_ne!(grown(&file).0, voice::GROWING);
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
    queue_by("send", cache, pane, args)
}

/// `herdr-matrix <verb>` in a pane, as `send` runs it.
fn queue_by(verb: &str, cache: &Path, pane: Option<&str>, args: &[&str]) -> (Option<i32>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"));
    command
        .arg(verb)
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
        assert_eq!(entry.get("play"), None);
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

/// The entries of the queue `dir`, each with its copy.
fn queued_files(dir: &Path) -> Vec<(serde_json::Value, Vec<u8>)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .expect("a queue")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension() == Some("json".as_ref()))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| {
            let entry = serde_json::from_slice(&fs::read(p).expect("read")).expect("JSON");
            (entry, fs::read(p.with_extension("data")).expect("a copy"))
        })
        .collect()
}

#[test]
fn play_command_queues_a_copy_to_play() {
    let _serial = serial();
    let dir = TempDir::new();
    let song = dir.path().join("song.mp3");
    fs::write(&song, "music").expect("write");
    let song = song.display().to_string();
    assert_eq!(
        queue_by("play", dir.path(), Some("w1:p2"), &[&song, "The", "song"]),
        (Some(0), String::new())
    );
    let queued = queued_files(&dir.path().join("herdr-matrix/uploads"));
    let [(entry, data)] = &queued[..] else {
        panic!("{queued:?}");
    };
    assert_eq!(
        (
            &entry["pane"],
            &entry["name"],
            &entry["caption"],
            &entry["play"]
        ),
        (
            &"w1:p2".into(),
            &"song.mp3".into(),
            &"The song".into(),
            &true.into()
        )
    );
    assert_eq!(data, b"music");
    let own = dir.path().join("uploads/nora");
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .args(["play", &song])
        .env_clear()
        .env("HERDR_MATRIX_UPLOADS", &own)
        .output()
        .expect("ran");
    assert_eq!(
        (out.status.code(), String::from_utf8_lossy(&out.stderr)),
        (Some(0), "".into())
    );
    let queued = queued_files(&own);
    assert_eq!(
        (&queued[0].0["pane"], &queued[0].0["play"]),
        (&"".into(), &true.into())
    );
}

#[test]
fn play_command_refuses_as_send_does_and_a_file_over_64_mib() {
    let _serial = serial();
    let dir = TempDir::new();
    let song = dir.path().join("song.mp3");
    fs::write(&song, "music").expect("write");
    let big = dir.path().join("big.flac");
    fs::File::create(&big)
        .and_then(|f| f.set_len(voice::AUDIO_MAX + 1))
        .expect("a sparse file");
    let empty = dir.path().join("empty.mp3");
    fs::write(&empty, "").expect("write");
    let shown = |p: &Path| p.display().to_string();
    for (pane, path, want) in [
        (
            None,
            shown(&song),
            "play works only in a herdr pane: HERDR_PANE_ID is not set".to_owned(),
        ),
        (
            Some("w1:p2"),
            shown(&empty),
            format!("{}: empty", empty.display()),
        ),
        (
            Some("w1:p2"),
            shown(&big),
            format!("{}: larger than 64 MiB", big.display()),
        ),
    ] {
        assert_eq!(
            queue_by("play", dir.path(), pane, &[&path]),
            (Some(1), format!("herdr-matrix: {want}\n")),
            "{path}"
        );
    }
    let (code, err) = queue_by("play", dir.path(), Some("w1:p2"), &[]);
    assert_eq!(code, Some(2));
    assert!(err.starts_with("usage: herdr-matrix"), "{err}");
    assert!(!dir.path().join("herdr-matrix/uploads").exists());
}

/// `herdr-matrix react` with `XDG_CACHE_HOME` and the variables `vars`;
/// its exit code, stdout and stderr.
fn react(cache: &Path, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    agent_command("react", cache, vars, args)
}

/// `herdr-matrix status` as `react` runs `herdr-matrix react`.
fn status(cache: &Path, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    agent_command("status", cache, vars, args)
}

/// `herdr-matrix poll` as `react` runs `herdr-matrix react`.
fn poll(cache: &Path, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    agent_command("poll", cache, vars, args)
}

/// `herdr-matrix <command>` with `XDG_CACHE_HOME` and the variables
/// `vars`; its exit code, stdout and stderr.
fn agent_command(
    command: &str,
    cache: &Path,
    vars: &[(&str, &str)],
    args: &[&str],
) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .arg(command)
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
fn status_command_queues() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [
        &["Planning", " the day."][..],
        &["--clear"],
        &["a\u{202e}b"],
    ] {
        assert_eq!(
            status(dir.path(), &pane, args),
            (Some(0), String::new(), String::new()),
            "{args:?}"
        );
    }
    let mut queued: Vec<String> = entries(&dir.path().join("herdr-matrix/status"))
        .into_iter()
        .map(|e| format!("{} {}", e["pane"], e["text"]))
        .collect();
    queued.sort_unstable();
    assert_eq!(
        queued,
        [
            "\"w1:p2\" \"Planning  the day.\"",
            "\"w1:p2\" \"ab\"",
            "\"w1:p2\" null",
        ]
    );
    let own = dir.path().join("status/nora");
    let confined = [("HERDR_MATRIX_STATUS", own.to_str().expect("UTF-8"))];
    assert_eq!(
        status(dir.path(), &confined, &["Mine."]),
        (Some(0), String::new(), String::new())
    );
    assert_eq!(entries(&own)[0]["pane"], "");
}

#[test]
fn status_command_refuses() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [&["-h"][..], &["--help"]] {
        let (code, out, err) = status(dir.path(), &pane, args);
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.contains("herdr-matrix status <text>"), "{out}");
    }
    for args in [&[][..], &["--clear", "now"]] {
        let (code, _, err) = status(dir.path(), &pane, args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(err.starts_with("usage: herdr-matrix"), "{args:?}: {err}");
    }
    let long = "x".repeat(2001);
    for (text, why) in [
        (" ", "the text is empty"),
        ("[Matrix] hi", "a line of the text starts with [Matrix]"),
        (long.as_str(), "the text is longer than 2000 characters"),
    ] {
        assert_eq!(
            status(dir.path(), &pane, &[text]),
            (Some(1), String::new(), format!("herdr-matrix: {why}\n")),
            "{why}"
        );
    }
    assert_eq!(
        status(dir.path(), &[], &["Busy."]),
        (
            Some(1),
            String::new(),
            "herdr-matrix: status works only in a herdr pane: HERDR_PANE_ID is not set\n".into()
        )
    );
    assert!(!dir.path().join("herdr-matrix/status").exists());
}

#[test]
fn poll_command_queues() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    assert_eq!(
        poll(dir.path(), &pane, &["Which  one?", "Red", "Light\nblue"]),
        (Some(0), String::new(), String::new())
    );
    let queued = entries(&dir.path().join("herdr-matrix/polls"));
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["pane"], "w1:p2");
    assert_eq!(queued[0]["question"], "Which one?");
    assert_eq!(
        queued[0]["options"],
        serde_json::json!(["Red", "Light blue"])
    );
    let own = dir.path().join("polls/nora");
    let confined = [("HERDR_MATRIX_POLLS", own.to_str().expect("UTF-8"))];
    let six = ["Six?", "1", "2", "3", "4", "5", "6"];
    assert_eq!(
        poll(dir.path(), &confined, &six),
        (Some(0), String::new(), String::new())
    );
    assert_eq!(entries(&own)[0]["pane"], "");
}

#[test]
fn poll_command_refuses() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [&["-h"][..], &["--help"]] {
        let (code, out, err) = poll(dir.path(), &pane, args);
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.contains("herdr-matrix poll <question>"), "{out}");
    }
    let (code, _, err) = poll(dir.path(), &pane, &[]);
    assert_eq!(code, Some(2));
    assert!(err.starts_with("usage: herdr-matrix"), "{err}");
    let long = "x".repeat(101);
    let longer = "q".repeat(301);
    for (args, why) in [
        (&["One?"][..], "a poll has 2 to 6 options, not 0"),
        (&["One?", "Yes"], "a poll has 2 to 6 options, not 1"),
        (
            &["Many?", "1", "2", "3", "4", "5", "6", "7"],
            "a poll has 2 to 6 options, not 7",
        ),
        (&[" ", "Yes", "No"], "the question is empty"),
        (
            &["[Matrix] hi", "Yes", "No"],
            "the question starts with [Matrix]",
        ),
        (
            &[longer.as_str(), "Yes", "No"],
            "the question is longer than 300 characters",
        ),
        (&["Which?", "Yes", ""], "option 2 is empty"),
        (
            &["Which?", long.as_str(), "No"],
            "option 1 is longer than 100 characters",
        ),
        (
            &["Which?", "Yes", "yes"],
            "option 2 is the same as one before",
        ),
    ] {
        assert_eq!(
            poll(dir.path(), &pane, args),
            (Some(1), String::new(), format!("herdr-matrix: {why}\n")),
            "{why}"
        );
    }
    assert_eq!(
        poll(dir.path(), &[], &["Which?", "Yes", "No"]),
        (
            Some(1),
            String::new(),
            "herdr-matrix: poll works only in a herdr pane: HERDR_PANE_ID is not set\n".into()
        )
    );
    assert!(!dir.path().join("herdr-matrix/polls").exists());
}

/// `herdr-matrix wake` with `XDG_CACHE_HOME` and the variables `vars`, in
/// `cwd`; its exit code, stdout and stderr.
fn wake_in(
    cwd: &Path,
    cache: &Path,
    vars: &[(&str, &str)],
    args: &[&str],
) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .arg("wake")
        .args(args)
        .current_dir(cwd)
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

fn wake(cache: &Path, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    wake_in(cache, cache, vars, args)
}

#[test]
fn wake_command_queues() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [
        &["at", "2099-01-01 09:00", "Check", "the mail."][..],
        &["every", "Mon 09:00", "Look."],
    ] {
        let (code, out, err) = wake(dir.path(), &pane, args);
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(
            out.starts_with("Wake ") && out.contains(" queued."),
            "{out}"
        );
    }
    let (code, out, _) = wake(dir.path(), &pane, &["cancel", "abc"]);
    assert_eq!(code, Some(0));
    assert!(out.starts_with("Cancel of wake abc queued."), "{out}");
    let mut queued: Vec<String> = entries(&dir.path().join("herdr-matrix/wakes"))
        .into_iter()
        .map(|e| {
            format!(
                "{} {} {} {} {}",
                e["pane"], e["do"], e["schedule"], e["calendar"], e["text"]
            )
        })
        .collect();
    queued.sort_unstable();
    assert_eq!(
        queued,
        [
            r#""w1:p2" "cancel" null null null"#,
            r#""w1:p2" "set" "at" "2099-01-01 09:00" "Check the mail.""#,
            r#""w1:p2" "set" "every" "Mon 09:00" "Look.""#,
        ]
    );
    let own = dir.path().join("wakes/nora");
    let confined = [("HERDR_MATRIX_WAKES", own.to_str().expect("UTF-8"))];
    let (code, _, _) = wake(dir.path(), &confined, &["at", "2099-01-01", "Hi."]);
    assert_eq!(code, Some(0));
    assert_eq!(entries(&own)[0]["pane"], "");
}

#[test]
fn wake_command_refuses() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    for args in [&["-h"][..], &["--help"]] {
        let (code, out, err) = wake(dir.path(), &pane, args);
        assert_eq!((code, err.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.contains("herdr-matrix wake at <when>"), "{out}");
    }
    for args in [
        &[][..],
        &["at"],
        &["at", "hourly"],
        &["every", "hourly"],
        &["soon", "hourly", "x"],
        &["list", "x"],
        &["cancel"],
        &["cancel", "a", "b"],
    ] {
        let (code, _, err) = wake(dir.path(), &pane, args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(err.starts_with("usage: herdr-matrix"), "{args:?}: {err}");
    }
    for (args, why) in [
        (
            &["at", "bogus", "x"][..],
            "bogus: not a systemd calendar expression",
        ),
        (
            &["every", "minutely", "x"],
            "minutely comes more often than every 15 minutes",
        ),
        (
            &["at", "2020-01-01 10:00", "x"],
            "2020-01-01 10:00 never comes",
        ),
        (
            &["every", "2099-01-01 09:00", "x"],
            "2099-01-01 09:00 comes once: use wake at",
        ),
        (&["at", "hourly", " "], "the text is empty"),
        (
            &["at", "hourly", "[Matrix]", "go"],
            "a line of the text starts with [Matrix]",
        ),
        (
            &["at", &"x".repeat(257), "x"],
            "the expression is longer than 256 characters",
        ),
    ] {
        assert_eq!(
            wake(dir.path(), &pane, args),
            (Some(1), String::new(), format!("herdr-matrix: {why}\n")),
            "{args:?}"
        );
    }
    assert_eq!(
        wake(dir.path(), &[], &["at", "hourly", "x"]),
        (
            Some(1),
            String::new(),
            "herdr-matrix: wake works only in a herdr pane: HERDR_PANE_ID is not set\n".into()
        )
    );
    assert!(!dir.path().join("herdr-matrix/wakes").exists());
}

#[test]
fn wake_list_shows_the_wakes_of_this_agent() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    assert_eq!(
        wake(dir.path(), &pane, &["list"]),
        (Some(0), "No wakes for this folder.\n".into(), String::new())
    );
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    fs::create_dir_all(a.join("sub")).expect("mkdir");
    let shared = dir.path().join("herdr-matrix/wakes");
    fs::create_dir_all(&shared).expect("mkdir");
    let wake_of = |id: &str, cwd: &Path, text: &str| {
        serde_json::json!({"id": id, "cwd": cwd, "schedule": "every", "calendar": "hourly",
            "text": text, "set": 1.0, "next": 4_000_000_000.0})
    };
    let list = serde_json::json!({
        "wakes": [wake_of("w1", &a, "Look."), wake_of("w2", &b, "Other.")],
        "refused": [{"id": "x", "why": "the text is empty", "at": 1.0}]});
    fs::write(shared.join("wakes.list"), list.to_string()).expect("write");
    let (code, out, _) = wake_in(&a.join("sub"), dir.path(), &pane, &["list"]);
    assert_eq!(code, Some(0));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert!(
        lines[0].starts_with("w1: every hourly, next 2096-"),
        "{out}"
    );
    assert!(lines[0].ends_with(": Look."), "{out}");
    assert_eq!(lines[1], "Refused x: the text is empty");
    let (_, out, _) = wake(dir.path(), &pane, &["list"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[..2],
        ["No wakes for this folder.", "Wakes of other agents:"],
        "{out}"
    );
    assert!(
        lines[2].starts_with("w1: ") && lines[2].contains(&format!(" in {}: ", a.display())),
        "{out}"
    );
    assert!(
        lines[3].starts_with("w2: ") && lines[3].contains(&format!(" in {}: ", b.display())),
        "{out}"
    );
    assert_eq!(lines[4..], ["Refused x: the text is empty"], "{out}");
    let own = dir.path().join("wakes/nora");
    fs::create_dir_all(&own).expect("mkdir");
    let list = serde_json::json!({"wakes": [wake_of("n1", Path::new("/w/n"), "Mine.")]});
    fs::write(own.join("wakes.list"), list.to_string()).expect("write");
    let confined = [("HERDR_MATRIX_WAKES", own.to_str().expect("UTF-8"))];
    let (_, out, _) = wake(dir.path(), &confined, &["list"]);
    assert!(out.starts_with("n1: every hourly, next "), "{out}");
    assert!(out.ends_with(": Mine.\n"), "{out}");
}

/// `herdr-matrix owner` and `args` with `XDG_CACHE_HOME` and the
/// variables `vars`; its exit code, stdout and stderr.
fn owner(cache: &Path, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .arg("owner")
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

#[test]
fn owner_seen_prints_what_the_bot_saw_or_unknown() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    assert_eq!(
        owner(dir.path(), &pane, &["seen"]),
        (
            Some(0),
            "Chat: unknown\nLast message or reaction: unknown\nRead receipt: unknown\nPresence: unknown\nTyping: unknown\n".into(),
            String::new()
        )
    );
    let ago = |hours: f64| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock")
            .as_secs_f64()
            - hours * 3600.0
    };
    let shared = dir.path().join("herdr-matrix/seen");
    fs::create_dir_all(&shared).expect("mkdir");
    let file = serde_json::json!({"own": true, "message": ago(1.0),
        "receipt": {"event": "$b", "ts": ago(2.0), "newest": false},
        "presence": {"presence": "online", "last_active": ago(3.0), "currently_active": null,
            "got": ago(4.0)},
        "typing": {"now": false, "since": ago(5.0)}});
    fs::write(shared.join("w1:p2.json"), file.to_string()).expect("write");
    let (code, out, err) = owner(dir.path(), &pane, &["seen"]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    let lines: Vec<&str> = out.lines().collect();
    let shape = |line: &str, start: &str, end: &str| {
        assert!(
            line.starts_with(start) && line.contains(" UTC, ") && line.ends_with(end),
            "{line}"
        );
    };
    assert_eq!(lines.len(), 5, "{out}");
    assert_eq!(lines[0], "Chat: own chat");
    shape(lines[1], "Last message or reaction: ", ", 1 h 0 min ago");
    shape(
        lines[2],
        "Read receipt: $b, ",
        ", 2 h 0 min ago, at the bot's newest message: no",
    );
    shape(
        lines[3],
        "Presence: online, last active ",
        ", 4 h 0 min ago",
    );
    assert!(
        lines[3].contains(", 3 h 0 min ago, active now: unknown, got "),
        "{out}"
    );
    shape(lines[4], "Typing: no since ", ", 5 h 0 min ago");
    let own = dir.path().join("agents/nora/seen.json");
    fs::create_dir_all(own.parent().expect("a folder")).expect("mkdir");
    fs::write(&own, serde_json::json!({"own": false}).to_string()).expect("write");
    let confined = [("HERDR_MATRIX_SEEN", own.to_str().expect("UTF-8"))];
    let (code, out, _) = owner(dir.path(), &confined, &["seen"]);
    assert_eq!(code, Some(0));
    assert!(
        out.starts_with("Chat: main chat\nLast message or reaction: unknown\n"),
        "{out}"
    );
}

#[test]
fn owner_seen_refuses() {
    let _serial = serial();
    let dir = TempDir::new();
    assert_eq!(
        owner(dir.path(), &[], &["seen"]),
        (
            Some(1),
            String::new(),
            "herdr-matrix: owner seen works only in a herdr pane: HERDR_PANE_ID is not set\n"
                .into()
        )
    );
    assert_eq!(
        owner(dir.path(), &[("HERDR_PANE_ID", "../x")], &["seen"]),
        (
            Some(1),
            String::new(),
            "herdr-matrix: ../x: not a pane id\n".into()
        )
    );
    for args in [&[][..], &["seen", "x"], &["gone"]] {
        let (code, _, err) = owner(dir.path(), &[("HERDR_PANE_ID", "w1:p2")], args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(err.starts_with("usage: herdr-matrix"), "{args:?}: {err}");
    }
    let (code, out, _) = owner(dir.path(), &[], &["--help"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("herdr-matrix owner seen"), "{out}");
    let shared = dir.path().join("herdr-matrix/seen");
    fs::create_dir_all(&shared).expect("mkdir");
    fs::write(shared.join("w1:p2.json"), "not JSON").expect("write");
    let (code, _, err) = owner(dir.path(), &[("HERDR_PANE_ID", "w1:p2")], &["seen"]);
    assert_eq!(code, Some(1));
    assert!(err.starts_with("herdr-matrix: "), "{err}");
}

/// `herdr-matrix hook` with `XDG_CACHE_HOME`, the variables `vars` and
/// `input` on stdin; its exit code, stdout and stderr.
fn hook(cache: &Path, vars: &[(&str, &str)], input: &[u8]) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_herdr-matrix"))
        .arg("hook")
        .env_clear()
        .env("XDG_CACHE_HOME", cache)
        .envs(vars.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ran");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("written");
    let out = child.wait_with_output().expect("ran");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn hook_command_queues_the_event_of_its_pane() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    let silent = (Some(0), String::new(), String::new());
    let prompt = br#"{"session_id": "s", "transcript_path": "/t.jsonl", "cwd": "/w",
        "hook_event_name": "UserPromptSubmit", "prompt_id": "p-1", "prompt": "[Matrix]\nHi"}"#;
    let stop = br#"{"hook_event_name": "Stop", "prompt_id": "p-1", "stop_hook_active": false,
        "last_assistant_message": "Done.", "background_tasks": [], "session_crons": []}"#;
    assert_eq!(hook(dir.path(), &pane, prompt), silent);
    assert_eq!(hook(dir.path(), &pane, stop), silent);
    let queued = entries(&dir.path().join("herdr-matrix/events"));
    let fields: Vec<String> = queued
        .iter()
        .map(|e| format!("{} {} {} {}", e["pane"], e["event"], e["prompt"], e["text"]))
        .collect();
    assert_eq!(
        fields,
        [
            "\"w1:p2\" \"UserPromptSubmit\" \"p-1\" \"[Matrix]\\nHi\"",
            "\"w1:p2\" \"Stop\" \"p-1\" \"Done.\""
        ]
    );
    let own = dir.path().join("events/nora");
    let confined = [
        ("HERDR_MATRIX_EVENTS", own.to_str().expect("UTF-8")),
        ("HERDR_PANE_ID", "w1:p9"),
    ];
    assert_eq!(hook(dir.path(), &confined, stop), silent);
    assert_eq!(entries(&own)[0]["pane"], "");
}

#[test]
fn hook_command_exits_0_and_says_nothing_when_it_fails() {
    let _serial = serial();
    let dir = TempDir::new();
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    let silent = (Some(0), String::new(), String::new());
    let long = format!(
        r#"{{"hook_event_name": "Stop", "last_assistant_message": "{}"}}"#,
        "x".repeat(512 * 1024)
    );
    for input in [
        &b""[..],
        b"{",
        b"not JSON",
        br#"{"hook_event_name": "PermissionRequest", "tool_name": "Bash"}"#,
        br#"{"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion"}"#,
        br#"{"hook_event_name": "Stop", "prompt_id": "../x"}"#,
        long.as_bytes(),
    ] {
        assert_eq!(
            hook(dir.path(), &pane, input),
            silent,
            "{}",
            String::from_utf8_lossy(&input[..input.len().min(80)])
        );
    }
    let stop = br#"{"hook_event_name": "Stop", "prompt_id": "p-1"}"#;
    assert_eq!(hook(dir.path(), &[], stop), silent);
    let nowhere = [("HERDR_PANE_ID", "w1:p2"), ("XDG_CACHE_HOME", "")];
    assert_eq!(hook(Path::new(""), &nowhere, stop), silent);
    assert!(!dir.path().join("herdr-matrix/events").exists());
    let (code, out, err) = run(&["hook", "--help"], &[], "");
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert!(out.contains("herdr-matrix hook"), "{out}");
    let (code, _, err) = run(&["hook", "extra"], &[], "");
    assert_eq!(code, Some(2));
    assert!(err.starts_with("usage: herdr-matrix"), "{err}");
}

#[test]
fn hook_command_reads_a_long_input_to_its_end() {
    let _serial = serial();
    let dir = TempDir::new();
    let long = format!(
        r#"{{"hook_event_name": "Stop", "last_assistant_message": "{}"}}"#,
        "x".repeat(2 << 20)
    );
    let pane = [("HERDR_PANE_ID", "w1:p2")];
    let silent = (Some(0), String::new(), String::new());
    assert_eq!(hook(dir.path(), &pane, long.as_bytes()), silent);
    assert!(!dir.path().join("herdr-matrix/events").exists());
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

const GUIDE: &str = include_str!("../docs/guide.md");
const REFERENCE: &str = include_str!("../docs/REFERENCE.md");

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
    for word in [
        herdr_matrix::bot::MARK,
        herdr_matrix::bot::VOICE,
        herdr_matrix::bot::SPOKEN,
        herdr_matrix::bot::CALL,
        herdr_matrix::bot::SILENT,
    ] {
        assert!(GUIDE.contains(word), "{word}");
    }
    for command in [
        "send",
        "react",
        "status",
        "poll",
        "wake",
        "owner seen",
        "chats",
        "guide",
    ] {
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
