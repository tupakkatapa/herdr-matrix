//! Voice messages: whisper.cpp hears them, Phonon on audio.cpp speaks them.

use std::cell::RefCell;
use std::fs;
use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::process::{Ran, run_bounded};
use crate::{Error, Result, files};

/// How long ffmpeg and whisper-cli take at most for one voice message
pub const HEAR_TIMEOUT: Duration = Duration::from_mins(2);
/// The time to hear a recording beside twice its length
const HEAR_BASE: Duration = Duration::from_secs(20);
/// How long the voice server and ffmpeg take at most for one voice message
pub const SPEAK_TIMEOUT: Duration = Duration::from_mins(1);

/// How whisper.cpp hears: its programs, by name on `PATH` unless set, and
/// its settings.
pub struct Hearing {
    pub ffmpeg: PathBuf,
    pub whisper: PathBuf,
    /// How long all runs for one voice message may take together, at
    /// most; see [`hear_limit`]
    pub timeout: Duration,
    /// The GPU that whisper-cli uses, by its number; None leaves the
    /// choice to whisper-cli
    pub gpu: Option<u32>,
    /// The Silero VAD model with which whisper-cli hears only speech; None,
    /// or a file that is not there yet, hears all of a stretch
    pub vad: Option<PathBuf>,
    /// Mark the words that whisper is unsure of as `[word?]`
    pub mark_unsure: bool,
    /// The private directory that ffmpeg and whisper-cli read and write
    /// in
    pub work: PathBuf,
    /// The whisper server that keeps the model loaded; None runs
    /// whisper-cli for each run
    pub warm: Option<Arc<Warm>>,
}

impl Default for Hearing {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".into(),
            whisper: "whisper-cli".into(),
            timeout: HEAR_TIMEOUT,
            gpu: None,
            vad: None,
            mark_unsure: false,
            work: std::env::temp_dir().join("herdr-matrix-hear"),
            warm: None,
        }
    }
}

/// A server that timed out within less than this is not left alone: so
/// short a time says nothing of the server
const REST_BUDGET: Duration = Duration::from_secs(10);

/// whisper-server on a unix socket, which keeps the model loaded, shared by
/// the threads that hear. It hears one run at a time. One that timed out is
/// left alone for a while, as the voice server is. Its failure goes to the
/// journal once, until it answers again.
pub struct Warm {
    socket: PathBuf,
    busy: Mutex<()>,
    rest: Mutex<Rest>,
    /// How long requests go without VAD after one with VAD failed
    vad_rest: Mutex<Rest>,
    failing: AtomicBool,
}

impl Warm {
    #[must_use]
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            busy: Mutex::default(),
            rest: Mutex::default(),
            vad_rest: Mutex::default(),
            failing: AtomicBool::default(),
        }
    }

    /// The rest, also after a thread panicked while it held it.
    fn rest(&self) -> std::sync::MutexGuard<'_, Rest> {
        self.rest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The rest from VAD, also after a thread panicked while it held it.
    fn vad_rest(&self) -> std::sync::MutexGuard<'_, Rest> {
        self.vad_rest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What the server hears in the wav `input` with the form `fields`, by
    /// `deadline`. None when `input` is no wav, or the server is busy with
    /// another run, is left alone, or fails before it times out:
    /// whisper-cli hears the run then. The run goes to `runs`, a failure to
    /// `log`.
    ///
    /// # Errors
    /// When the server times out: whisper-cli, with the same model, would
    /// not hear it sooner.
    fn hear(
        &self,
        input: &Path,
        fields: &[(&str, &str)],
        deadline: Instant,
        runs: &RefCell<Runs>,
        log: &dyn Fn(&str),
    ) -> Result<Option<Printed>> {
        // whisper-server opens what is no wav as the name of a file
        let audio = fs::read(input)?;
        if !is_wav(&audio) {
            return Ok(None);
        }
        let _busy = match self.busy.try_lock() {
            Ok(busy) => busy,
            Err(TryLockError::Poisoned(busy)) => busy.into_inner(),
            Err(TryLockError::WouldBlock) => return Ok(None),
        };
        let started = Instant::now();
        if self.rest().left(started).is_some() {
            return Ok(None);
        }
        let heard = self.heard(&audio, fields, deadline, runs, log);
        let timed_out =
            matches!(&heard, Err(Error::Io(err)) if err.kind() == std::io::ErrorKind::TimedOut);
        let budget = deadline.saturating_duration_since(started);
        let mut rest = self.rest();
        *rest = rest.after(Instant::now(), timed_out && budget >= REST_BUDGET);
        drop(rest);
        match heard {
            Ok(printed) => {
                if self.failing.swap(false, Ordering::Relaxed) {
                    log("whisper server answers again");
                }
                Ok(Some(printed))
            }
            Err(err) => {
                if !self.failing.swap(true, Ordering::Relaxed) {
                    log(&format!(
                        "error: whisper server: {err}; whisper-cli hears until it answers"
                    ));
                }
                if timed_out { Err(err) } else { Ok(None) }
            }
        }
    }

    /// What the server hears in the wav `audio` with the form `fields`, by
    /// `deadline`. A request with VAD that fails with 500, as with a
    /// corrupt VAD model, goes again without VAD. The requests after it go
    /// without VAD while the server is left alone with VAD, as with a time-out;
    /// `log` says so once. Each request goes to `runs`.
    fn heard(
        &self,
        audio: &[u8],
        fields: &[(&str, &str)],
        deadline: Instant,
        runs: &RefCell<Runs>,
        log: &dyn Fn(&str),
    ) -> Result<Printed> {
        let without: Vec<(&str, &str)> = fields
            .iter()
            .map(|&(name, value)| (name, if name == "vad" { "false" } else { value }))
            .collect();
        let mut started = Instant::now();
        let vad_rest = *self.vad_rest();
        let vad = fields.contains(&("vad", "true")) && vad_rest.left(started).is_none();
        let mut asked = self.ask(audio, if vad { fields } else { &without }, deadline);
        let vad_failed = match &asked {
            Ok((500, body)) if vad => Some(message(body)),
            _ => None,
        };
        if vad {
            let mut rest = self.vad_rest();
            *rest = rest.after(Instant::now(), vad_failed.is_some());
        }
        if let Some(why) = vad_failed {
            runs.borrow_mut().whisper.push((ms_since(started), true));
            if vad_rest.0.is_none() {
                log(&format!(
                    "error: {WHISPER_SERVER} answered 500: {why}; heard again without VAD"
                ));
            }
            started = Instant::now();
            asked = self.ask(audio, &without, deadline);
        }
        let heard = asked.and_then(|(status, body)| {
            if (200..300).contains(&status) {
                verbose(&body)
            } else {
                Err(Error::Tool(format!(
                    "{WHISPER_SERVER} answered {status}: {}",
                    message(&body)
                )))
            }
        });
        runs.borrow_mut()
            .whisper
            .push((ms_since(started), heard.is_err()));
        heard
    }

    /// The status and body of the answer to `POST /inference` for the wav
    /// `audio` and the form `fields`, by `deadline`.
    fn ask(
        &self,
        audio: &[u8],
        fields: &[(&str, &str)],
        deadline: Instant,
    ) -> Result<(u16, Vec<u8>)> {
        let body = form(fields, audio)
            .ok_or_else(|| Error::Tool("the recording holds the boundary of the form".into()))?;
        let stream = std::os::unix::net::UnixStream::connect(&self.socket)?;
        let mut request = format!(
            "POST /inference HTTP/1.1\r\nHost: localhost\r\n\
             Content-Type: multipart/form-data; boundary={BOUNDARY}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend(body);
        exchange(stream, &request, deadline, WHISPER_SERVER)
    }
}

const WHISPER_SERVER: &str = "the whisper server";
const VOICE_SERVER: &str = "the voice server";

/// The boundary of the parts of a form
const BOUNDARY: &str = "herdr-matrix-form-1f6b2d94c7e3a580";

/// A multipart form of `fields` and the wav `audio` as its `file`; none
/// when [`BOUNDARY`] is in one of them.
fn form(fields: &[(&str, &str)], audio: &[u8]) -> Option<Vec<u8>> {
    if fields.iter().any(|(_, value)| value.contains(BOUNDARY))
        || find(audio, BOUNDARY.as_bytes()).is_some()
    {
        return None;
    }
    let mut body = Vec::with_capacity(audio.len() + 1024);
    for (name, value) in fields {
        body.extend(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .bytes(),
        );
    }
    body.extend(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .bytes(),
    );
    body.extend_from_slice(audio);
    body.extend(format!("\r\n--{BOUNDARY}--\r\n").bytes());
    Some(body)
}

/// How the voice server's speech becomes a voice message: ffmpeg, by name
/// on `PATH` unless set.
#[derive(Clone)]
pub struct Speaking {
    pub ffmpeg: PathBuf,
    /// How long the voice server and ffmpeg together may take
    pub timeout: Duration,
    /// How long a stream may send nothing once its audio began
    pub stall: Duration,
}

impl Default for Speaking {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".into(),
            timeout: SPEAK_TIMEOUT,
            stall: STREAM_STALL,
        }
    }
}

/// How long the runs that heard a recording took, in ms: ffmpeg's
/// conversion and cut, each run of whisper-cli, true for one that failed
/// and ran again, and the load time that each run of whisper-cli that
/// worked printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runs {
    pub convert: u64,
    pub cut: u64,
    pub whisper: Vec<(u64, bool)>,
    pub load: Vec<u64>,
}

impl Runs {
    /// Adds the runs of `other`.
    pub fn add(&mut self, other: &Self) {
        self.convert += other.convert;
        self.cut += other.cut;
        self.whisper.extend_from_slice(&other.whisper);
        self.load.extend_from_slice(&other.load);
    }
}

/// The load time, in ms, in the timings that whisper-cli printed on
/// `stderr`.
fn load_time(stderr: &str) -> Option<u64> {
    let line = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("whisper_print_timings:"))
        .find_map(|line| line.trim_start().strip_prefix("load time"))?;
    let ms: f64 = line
        .trim_start()
        .strip_prefix('=')?
        .trim()
        .strip_suffix("ms")?
        .trim()
        .parse()
        .ok()?;
    rounded_ms(ms / 1000.0)
}

/// `seconds` in whole ms; none when negative.
fn rounded_ms(seconds: f64) -> Option<u64> {
    let took = Duration::try_from_secs_f64(seconds).ok()?;
    u64::try_from((took.as_micros() + 500) / 1000).ok()
}

/// The ms since `started`.
fn ms_since(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Hears voice messages with a whisper.cpp model, and the words of a
/// vocabulary file that it reads at each message.
pub struct Transcriber {
    hearing: Hearing,
    model: PathBuf,
    language: String,
    vocabulary: Option<PathBuf>,
    log: Box<dyn Fn(&str)>,
    /// The last notes on the vocabulary and on the VAD model, logged once
    /// each until they change
    logged: RefCell<[Option<String>; 2]>,
}

impl Transcriber {
    /// Hears in `language` with `model` as `hearing` sets, with the words
    /// of `vocabulary`; its journal goes to `log`.
    pub fn new(
        hearing: Hearing,
        model: PathBuf,
        language: String,
        vocabulary: Option<PathBuf>,
        log: impl Fn(&str) + 'static,
    ) -> Self {
        Self {
            hearing,
            model,
            language,
            vocabulary,
            log: Box::new(log),
            logged: RefCell::default(),
        }
    }

    /// What is said in the voice message `audio`, or in the utterance of a
    /// call, `whole`, as [`whisper`] hears it, and its runs. A vocabulary that cannot be read is logged once and
    /// left out. A VAD model that is not there yet is logged once; whisper
    /// hears without it.
    ///
    /// # Errors
    /// [`Error::Refused`] while the model downloads; else as [`whisper`].
    pub fn hear(&self, audio: &Path, whole: bool) -> Result<(Heard, Runs)> {
        if !self.model.exists() {
            return Err(Error::Refused(
                "the model is still downloading; try again in a few minutes".into(),
            ));
        }
        let (hint, note) = match &self.vocabulary {
            None => (String::new(), None),
            Some(file) => match fs::read_to_string(file) {
                Err(err) => (
                    String::new(),
                    Some(format!("vocabulary: {}: {err}", file.display())),
                ),
                Ok(text) => {
                    let (hint, left) = hint(&text);
                    (
                        hint,
                        (left > 0).then(|| format!("vocabulary: {left} words do not fit")),
                    )
                }
            },
        };
        let missing = self
            .hearing
            .vad
            .as_ref()
            .filter(|vad| !vad.exists())
            .map(|vad| format!("vad: {}: missing; voice is heard without it", vad.display()));
        for (logged, note) in self.logged.borrow_mut().iter_mut().zip([note, missing]) {
            if note != *logged {
                if let Some(line) = &note {
                    (self.log)(line);
                }
                *logged = note;
            }
        }
        whisper(
            &self.hearing,
            audio,
            &self.model.to_string_lossy(),
            &self.language,
            &hint,
            whole,
            &*self.log,
        )
    }
}

/// How long the bot leaves a server alone after it timed out; each next
/// time-out in a row doubles it
const REST_FIRST: Duration = Duration::from_mins(1);
const REST_MAX: Duration = Duration::from_mins(30);

/// Until when a server is left alone after it timed out, and for how long.
#[derive(Clone, Copy, Debug, Default)]
struct Rest(Option<(Instant, Duration)>);

impl Rest {
    /// What is left of it at `now`; none when it is over.
    fn left(self, now: Instant) -> Option<Duration> {
        self.0
            .and_then(|(until, _)| until.checked_duration_since(now))
    }

    /// The rest after a try that ended at `now`: a time-out starts it, or
    /// doubles the one before, `REST_MAX` at most; another end stops it.
    fn after(self, now: Instant, timed_out: bool) -> Self {
        Self(timed_out.then(|| {
            let rest = self
                .0
                .map_or(REST_FIRST, |(_, rest)| rest.saturating_mul(2))
                .min(REST_MAX);
            (now + rest, rest)
        }))
    }
}

/// Speaks by the voice server on a socket, by way of files at a path in a
/// private directory. Its clones, on other threads too, leave a server
/// that timed out alone together.
#[derive(Clone)]
pub struct Speaker {
    speaking: Speaking,
    socket: PathBuf,
    out: PathBuf,
    rest: Arc<Mutex<Rest>>,
    /// The rate of the last whole wav of the server, 0 before one came
    rate: Arc<AtomicU32>,
}

impl Speaker {
    #[must_use]
    pub fn new(speaking: Speaking, socket: PathBuf, out: PathBuf) -> Self {
        Self {
            speaking,
            socket,
            out,
            rest: Arc::default(),
            rate: Arc::default(),
        }
    }

    /// The rest, also after a thread panicked while it held it.
    fn rest(&self) -> std::sync::MutexGuard<'_, Rest> {
        self.rest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `text` as [`speak`] says it. A voice server that timed out is left
    /// alone for a while, so that a hung one does not hold up each answer.
    ///
    /// # Errors
    /// [`Error::Refused`] while the voice server is left alone; when the
    /// directory of the files cannot be made; else as [`speak`].
    pub fn speak(&self, text: &str, audio: Audio) -> Result<(Vec<u8>, u64)> {
        let spoken = self.rested(|| {
            files::private_dir(self.out.parent().unwrap_or(&self.out))?;
            speak(&self.speaking, &self.socket, text, &self.out, audio)
        });
        if let Some(rate) = spoken
            .as_ref()
            .ok()
            .filter(|_| audio == Audio::Wav)
            .and_then(|(wav, _)| wav_rate(wav))
        {
            self.rate.store(rate, Ordering::Relaxed);
        }
        spoken
    }

    /// `text` into the new wav `file` as [`speak_into`] says it, left alone
    /// as `speak` says. It streams while the last whole wav of the server
    /// was at `STREAM_RATE`, or none came yet.
    ///
    /// # Errors
    /// [`Error::Refused`] while the voice server is left alone; else as
    /// [`speak_into`].
    pub fn speak_into(&self, text: &str, file: &Path, begun: impl FnOnce()) -> Result<u64> {
        let rate = self.rate.load(Ordering::Relaxed);
        let streams = rate == 0 || rate == STREAM_RATE;
        self.rested(|| speak_into(&self.speaking, &self.socket, text, file, streams, begun))
    }

    /// What `run` does with the voice server, unless it is left alone; a
    /// run that times out leaves it alone.
    fn rested<T>(&self, run: impl FnOnce() -> Result<T>) -> Result<T> {
        let rest = *self.rest();
        if let Some(left) = rest.left(Instant::now()) {
            return Err(Error::Refused(format!(
                "the voice server did not answer in time; the bot tries it again in {} s",
                left.as_secs_f64().ceil()
            )));
        }
        let started = Instant::now();
        let spoken = run();
        let timed_out = spoken.is_err() && started.elapsed() >= self.speaking.timeout;
        let mut rest = self.rest();
        *rest = rest.after(Instant::now(), timed_out);
        spoken
    }
}

/// Runs a tool to its end; its failure names the tool and its last
/// complaint.
///
/// # Errors
/// When the tool cannot start, fails or takes longer than `timeout`.
pub fn run_tool(program: &Path, args: &[&str], timeout: Duration) -> Result<Ran> {
    let name = program
        .file_name()
        .map_or_else(|| program.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned();
    let ran = run_bounded(program, args, timeout, u64::MAX)?
        .ok_or_else(|| Error::Tool(format!("{name} timed out")))?;
    if ran.code != 0 {
        let why = ran
            .stderr
            .trim()
            .lines()
            .last()
            .unwrap_or("failed")
            .to_owned();
        return Err(Error::Tool(format!("{name}: {why}")));
    }
    Ok(ran)
}

/// The shortest silence that is a pause, in seconds
const PAUSE: u64 = 1;
/// The loudest sound that is silence
const NOISE: &str = "-35dB";
/// The silence, in ms, that a stretch of speech keeps at a cut
const PAD: u64 = 200;
/// The most pauses a recording shows: each stretch of speech is one run
/// of whisper-cli
const MAX_PAUSES: usize = 8;
/// What marks a pause in the text
const MARK: &str = "…";
/// The longest pause, in ms, that the text shows as `…` at most; a longer
/// one shows its length
pub const PAUSE_SHOWN: u64 = 3000;
/// A silence that starts this near, in ms, to the start of a recording, or
/// ends this near to its end, is cut and is no pause
const EDGE: u64 = 100;
/// The bytes of 1 ms of 16 kHz mono 16-bit wav
const BYTES_PER_MS: u64 = 32;
/// A word with a token that whisper heard with a lower probability is
/// unsure. Set by measurement: no word of clean speech, and few right words
/// of phone recordings, also with a vocabulary as the prompt, fall below it.
const UNSURE: f64 = 0.4;
/// The most characters of the vocabulary that whisper gets. whisper keeps
/// 224 tokens of its prompt and drops the first ones beyond; 600
/// characters stay below that also for names that split into many tokens.
pub const HINT_MAX: usize = 600;

/// The mark of a pause of `ms`, in whole seconds: `[… 12 s]`.
#[must_use]
pub fn pause_mark(ms: u64) -> String {
    format!("[{MARK} {} s]", ms.saturating_add(500) / 1000)
}

/// A word that whisper heard, with its start and end in ms from the start
/// of the recording when whisper gave them. Inside its segment of whisper,
/// the times are approximate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Word {
    pub word: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<u64>,
}

/// A pause of `ms` after the word `after` of the words of a [`Heard`]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pause {
    pub after: usize,
    pub ms: u64,
}

/// What is said in a recording: its text, with the marks of the bot; the
/// words of whisper, with times when it gave them; the pauses between its
/// segments of whisper, stretches or utterances; and the start of its
/// first segment and the end of its last one, in ms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    pub text: String,
    pub words: Vec<Word>,
    pub pauses: Vec<Pause>,
    pub span: Option<(u64, u64)>,
}

impl Heard {
    /// Adds `part` to the text, after a space.
    fn push(&mut self, part: &str) {
        let part = part.trim();
        if part.is_empty() {
            return;
        }
        self.text.truncate(self.text.trim_end().len());
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        self.text.push_str(part);
    }

    /// Adds a pause of `ms` after what it holds, none before its first
    /// word: to its pauses, and to its text as its mark when longer than
    /// [`PAUSE_SHOWN`], else as `short`.
    fn pause(&mut self, ms: u64, short: &str) {
        if self.text.is_empty() {
            return;
        }
        if let Some(after) = self.words.len().checked_sub(1) {
            self.pauses.push(Pause { after, ms });
        }
        if ms > PAUSE_SHOWN {
            self.push(&pause_mark(ms));
        } else {
            self.push(short);
        }
    }

    /// Adds `other`, whose times count from `shift` ms after the start of
    /// this one, after a pause of `pause` ms when it is known; one no longer
    /// than [`PAUSE_SHOWN`] shows as `short`.
    pub fn extend(&mut self, other: Self, pause: Option<u64>, short: &str, shift: u64) {
        if other.text.trim().is_empty() {
            return;
        }
        if let Some(ms) = pause {
            self.pause(ms, short);
        }
        let before = self.words.len();
        self.push(&other.text);
        self.pauses.extend(other.pauses.into_iter().map(|p| Pause {
            after: p.after + before,
            ms: p.ms,
        }));
        self.words.extend(other.words.into_iter().map(|w| Word {
            start: w.start.map(|start| start + shift),
            end: w.end.map(|end| end + shift),
            ..w
        }));
        let span = other.span.map(|(from, to)| (from + shift, to + shift));
        self.span = match (self.span, span) {
            (Some((from, _)), Some((_, to))) => Some((from, to)),
            (span, other) => span.or(other),
        };
    }
}

/// The vocabulary for whisper from a file with one word or phrase a line,
/// `#` starting a comment: the words, in file order, that fit in
/// [`HINT_MAX`] characters, and how many did not fit.
#[must_use]
pub fn hint(text: &str) -> (String, usize) {
    let mut hint = String::new();
    let mut left = 0;
    for line in text.lines() {
        let word: String = line.chars().filter(|c| !c.is_control()).collect();
        let word = word.trim();
        if word.is_empty() || word.starts_with('#') {
            continue;
        }
        let sep = if hint.is_empty() { "" } else { ", " };
        if left == 0 && hint.chars().count() + sep.len() + word.chars().count() <= HINT_MAX {
            hint.push_str(sep);
            hint.push_str(word);
        } else {
            left += 1;
        }
    }
    (hint, left)
}

/// True for a transcript without words: empty, or marks such as
/// `[BLANK_AUDIO]` or `(silence)` alone.
#[must_use]
pub fn no_words(text: &str) -> bool {
    let mut depth = 0_u32;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            c if depth == 0 && c.is_alphanumeric() => return false,
            _ => {}
        }
    }
    true
}

/// Seconds as ffmpeg prints them, in ms; a negative or unreadable value
/// is 0.
fn millis(seconds: &str) -> u64 {
    let (whole, fraction) = seconds
        .trim()
        .split_once('.')
        .unwrap_or((seconds.trim(), ""));
    let Ok(whole) = whole.parse::<u64>() else {
        return 0;
    };
    let fraction: String = fraction.chars().chain("000".chars()).take(3).collect();
    fraction
        .parse::<u64>()
        .map_or(0, |ms| whole.saturating_mul(1000).saturating_add(ms))
}

/// The silences, start and end in ms, that ffmpeg's `silencedetect`
/// printed; the last one may have no end.
fn silences(printed: &str) -> Vec<(u64, Option<u64>)> {
    let mut found: Vec<(u64, Option<u64>)> = Vec::new();
    for line in printed.lines() {
        if let Some(start) = line.strip_prefix("lavfi.silence_start=") {
            found.push((millis(start), None));
        } else if let Some(end) = line.strip_prefix("lavfi.silence_end=")
            && let Some((_, open @ None)) = found.last_mut()
        {
            *open = Some(millis(end));
        }
    }
    found
}

/// The stretches of speech, start and end in ms, of a recording of
/// `length` ms with `silences`.
fn stretches(silences: &[(u64, Option<u64>)], length: u64) -> Vec<(u64, u64)> {
    let (mut start, mut end) = (0, length);
    let mut pauses = Vec::new();
    for &(from, to) in silences {
        let leading = from < EDGE;
        let trailing = to.is_none_or(|to| to.saturating_add(EDGE) >= length);
        if leading && trailing {
            return Vec::new();
        }
        match to {
            Some(to) if leading => start = to.saturating_sub(PAD),
            Some(to) if !trailing => pauses.push((from, to)),
            _ => end = from.saturating_add(PAD).min(length),
        }
    }
    pauses.sort_by_key(|&(from, to)| std::cmp::Reverse(to.saturating_sub(from)));
    pauses.truncate(MAX_PAUSES);
    pauses.sort_unstable();
    let mut parts = Vec::new();
    for (from, to) in pauses {
        parts.push((start, from.saturating_add(PAD)));
        start = to.saturating_sub(PAD);
    }
    parts.push((start, end));
    parts
}

/// `path` with `suffix` after its name.
fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Cuts the stretches `parts` out of `wav`, a recording of `length` ms,
/// each to a file of its own in `pieces`, by `deadline`.
fn cut(
    hearing: &Hearing,
    audio: &Path,
    wav: &str,
    parts: &[(u64, u64)],
    length: u64,
    pieces: &mut Vec<PathBuf>,
    deadline: Instant,
) -> Result<()> {
    if parts.is_empty() {
        return Ok(());
    }
    let mut args: Vec<String> = [
        "-nostdin",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-i",
        wav,
    ]
    .map(str::to_owned)
    .into();
    for (i, &(start, end)) in parts.iter().enumerate() {
        let mut trim = Vec::new();
        if start > 0 {
            trim.push(format!("start={}", seconds(start)));
        }
        if end < length {
            trim.push(format!("end={}", seconds(end)));
        }
        let mut filter = format!("atrim={}", trim.join(":"));
        if start > 0 {
            filter.push_str(",asetpts=PTS-STARTPTS");
        }
        let path = suffixed(audio, &format!(".{i}.wav"));
        args.extend(["-af".into(), filter, "-y".into()]);
        args.push(path.to_string_lossy().into_owned());
        pieces.push(path);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_tool(
        &hearing.ffmpeg,
        &args,
        deadline.saturating_duration_since(Instant::now()),
    )
    .map(drop)
}

/// ms as seconds for ffmpeg.
fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// How long hearing a recording of `length` ms may take: [`HEAR_BASE`]
/// and twice its length, `cap` at most.
fn hear_limit(length: u64, cap: Duration) -> Duration {
    (HEAR_BASE + Duration::from_millis(length.saturating_mul(2))).min(cap)
}

/// What is said in a recording, by whisper.cpp in `language`, with the
/// words of `hint` as its prompt, within [`hear_limit`] of its length. A
/// pause shows as `…`, one longer than [`PAUSE_SHOWN`] as its length,
/// `[… 12 s]`; silence at the start and end is cut. The square brackets of
/// what whisper heard are round: only the bot marks in them. A stretch in
/// which the VAD model of `hearing` hears no speech is left out. With
/// `hearing.mark_unsure`, a word that whisper is unsure of shows as
/// `[word?]`.
///
/// With `hearing.warm`, the whisper server hears each run first, with the
/// same settings and all of the time left. When it is busy or fails before
/// that time is out, whisper-cli runs it; when it times out, the recording
/// fails. A run of whisper-cli
/// with the VAD model that fails runs again without it. With a GPU set, a
/// run that fails then runs again on the CPU. Each such failure goes to
/// `log`, one of the server once until it answers again. The text comes
/// with its runs.
///
/// `audio` may be in a directory that another program writes, such as the
/// call helper's: ffmpeg and whisper-cli work on a copy in `hearing.work`.
/// An utterance of a call, `whole`, is already a wav that whisper-cli
/// reads, cut at its pauses: whisper hears it as it is, with no ffmpeg.
///
/// # Errors
/// When `audio` is not a regular file by itself, or ffmpeg or whisper-cli
/// fails.
pub fn whisper(
    hearing: &Hearing,
    audio: &Path,
    model: &str,
    language: &str,
    hint: &str,
    whole: bool,
    log: &dyn Fn(&str),
) -> Result<(Heard, Runs)> {
    let started = Instant::now();
    let mut deadline = started + hearing.timeout;
    let copy = private_copy(audio, &hearing.work)?;
    let audio = copy.as_path();
    let wav = suffixed(audio, ".wav");
    let mut pieces = Vec::new();
    let mut runs = Runs::default();
    let parts = if whole {
        fs::metadata(audio).map_err(Error::from).map(|meta| {
            let length = meta.len().saturating_sub(WAV_HEAD) / BYTES_PER_MS;
            deadline = started + hear_limit(length, hearing.timeout);
            Vec::new()
        })
    } else {
        split(
            hearing,
            audio,
            &wav,
            &mut pieces,
            &mut runs,
            started,
            &mut deadline,
        )
    };
    let heard = parts.and_then(|parts| {
        let inputs: Vec<(&Path, (u64, u64))> = if whole {
            vec![(audio, (0, 0))]
        } else if pieces.is_empty() {
            parts
                .into_iter()
                .map(|part| (wav.as_path(), part))
                .collect()
        } else {
            pieces.iter().map(PathBuf::as_path).zip(parts).collect()
        };
        let limit = deadline.saturating_duration_since(started);
        let cap = started + hearing.timeout;
        let said = transcribe(hearing, &inputs, model, language, hint, log, (limit, cap));
        said.map(|(said, heard)| {
            runs.add(&heard);
            said
        })
    });
    let removed = remove_all([&copy, &wav].into_iter().chain(&pieces));
    let heard = heard?;
    removed?;
    Ok((heard, runs))
}

/// The largest recording the bot hears, a voice message or an utterance
/// of a call, in bytes
pub const AUDIO_MAX: u64 = 64 << 20;

/// A copy of `audio` in `dir`, a private directory. `audio` is opened as a
/// regular file and never through a symlink. One larger than [`AUDIO_MAX`]
/// is refused, also one that grows past it while it is copied.
///
/// # Errors
/// When `audio` is no regular file or too large, or the copy fails.
pub fn private_copy(audio: &Path, dir: &Path) -> Result<PathBuf> {
    let from = files::open_inside(audio.parent().unwrap_or(audio), audio)?;
    let too_big = || {
        Error::Refused(format!(
            "the recording is larger than {} MiB",
            AUDIO_MAX >> 20
        ))
    };
    if from.metadata()?.len() > AUDIO_MAX {
        return Err(too_big());
    }
    let mut from = std::io::Read::take(from, AUDIO_MAX + 1);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let name = audio.file_name().unwrap_or_default().to_string_lossy();
    let copy = files::store(dir, now, &name, &mut |to| {
        std::io::copy(&mut from, to)?;
        Ok(())
    })?;
    if fs::metadata(&copy)?.len() > AUDIO_MAX {
        files::remove(&copy)?;
        return Err(too_big());
    }
    Ok(copy)
}

/// The longest music that a call plays: a longer file plays its start
pub const MUSIC_MAX: Duration = Duration::from_mins(10);
/// How long ffmpeg may take to make the music of a call
pub const MUSIC_TIMEOUT: Duration = Duration::from_mins(1);
/// The demuxers that ffmpeg may open for music: audio files, and no list
/// that names other files, as `concat` or `hls` do
const MUSIC_FORMATS: &str = "mp3,ogg,flac,wav,aac,mov,mp4,m4a,3gp,3g2,mj2,matroska,webm";
/// The decoders that ffmpeg may use for music: audio only, so no picture
/// or video decoder reads what an agent wrote
const MUSIC_CODECS: &str = "mp3float,mp3,vorbis,libvorbis,opus,libopus,flac,aac,aac_fixed,alac,\
                            pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_f64le,pcm_u8,pcm_s16be,\
                            pcm_s24be";
/// Bytes that ffmpeg may write to its output and its errors for music
const MUSIC_OUTPUT_MAX: u64 = 64 << 10;
/// Bytes of a ms of the music: 48 kHz, mono, 16-bit
const MUSIC_BYTES_PER_MS: u64 = 96;
/// Bytes of the head of a wav
const WAV_HEAD: u64 = 44;

/// `audio`, a file in a private directory of the bot, as the music of a
/// call: a wav beside it at 48 kHz, mono and 16-bit, at about −23 LUFS,
/// of its first audio stream and at most [`MUSIC_MAX`] long; its length
/// in ms. ffmpeg opens only `audio`, as one of `MUSIC_FORMATS` with one
/// of `MUSIC_CODECS`, runs at most `timeout`, and is stopped when it
/// writes more than `MUSIC_OUTPUT_MAX`. `audio` is removed; so is the
/// wav, when it fails.
///
/// # Errors
/// [`Error::Refused`] when `audio` has no audio stream; else when ffmpeg
/// fails, or takes longer than `timeout`.
pub fn music(ffmpeg: &Path, audio: &Path, timeout: Duration) -> Result<(PathBuf, u64)> {
    let wav = suffixed(audio, ".wav");
    let made = make_music(ffmpeg, audio, &wav, timeout);
    let mut gone = vec![audio.to_path_buf()];
    if made.is_err() {
        gone.push(wav.clone());
    }
    let removed = remove_all(&gone);
    let ms = made?;
    removed?;
    Ok((wav, ms))
}

fn make_music(ffmpeg: &Path, audio: &Path, wav: &Path, timeout: Duration) -> Result<u64> {
    let most = MUSIC_MAX.as_secs().to_string();
    let ran = run_bounded(
        ffmpeg,
        &[
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            MUSIC_FORMATS,
            "-codec_whitelist",
            MUSIC_CODECS,
            "-i",
            &audio.to_string_lossy(),
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-af",
            "loudnorm=I=-23",
            "-ac",
            "1",
            "-ar",
            "48000",
            "-t",
            &most,
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "-y",
            &wav.to_string_lossy(),
        ],
        timeout,
        MUSIC_OUTPUT_MAX,
    )?
    .ok_or_else(|| Error::Tool("ffmpeg timed out".into()))?;
    if ran.code != 0 {
        if ran.stderr.contains("matches no streams") {
            return Err(Error::Refused("no audio in it".into()));
        }
        let why = ran.stderr.trim().lines().last().unwrap_or("failed");
        return Err(Error::Tool(format!("ffmpeg: {why}")));
    }
    let len = fs::metadata(wav)?.len();
    Ok(len.saturating_sub(WAV_HEAD) / MUSIC_BYTES_PER_MS)
}

/// Removes those of `files` that are there; the first failure is the
/// error, after the others are removed.
fn remove_all<'a>(files: impl IntoIterator<Item = &'a PathBuf>) -> Result<()> {
    let mut removed = Ok(());
    for file in files {
        if let Err(err) = files::remove(file)
            && removed.is_ok()
        {
            removed = Err(err.into());
        }
    }
    removed
}

/// Converts `audio` to `wav` and cuts each stretch of speech in it to a
/// file in `pieces`; the stretches, start and end in ms. When the one
/// stretch is the whole `wav`, there are no pieces. Each run of ffmpeg
/// ends by `deadline`, and its time goes to `runs`. Once the length of
/// `wav` is known, `deadline` is [`hear_limit`] of it after `begun`.
fn split(
    hearing: &Hearing,
    audio: &Path,
    wav: &Path,
    pieces: &mut Vec<PathBuf>,
    runs: &mut Runs,
    begun: Instant,
    deadline: &mut Instant,
) -> Result<Vec<(u64, u64)>> {
    let started = Instant::now();
    let wav_arg = wav.to_string_lossy().into_owned();
    let filter = format!("silencedetect=noise={NOISE}:d={PAUSE},ametadata=mode=print:file=-");
    let ran = run_tool(
        &hearing.ffmpeg,
        &[
            "-nostdin",
            "-loglevel",
            "error",
            // A playlist in the recording would open its addresses
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            &audio.to_string_lossy(),
            "-af",
            &filter,
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
            "-y",
            &wav_arg,
        ],
        deadline.saturating_duration_since(Instant::now()),
    )?;
    runs.convert = ms_since(started);
    let length = fs::metadata(wav)?.len() / BYTES_PER_MS;
    *deadline = begun + hear_limit(length, hearing.timeout);
    let parts = stretches(&silences(&ran.stdout), length);
    if parts == [(0, length)] {
        return Ok(parts);
    }
    let started = Instant::now();
    cut(hearing, audio, &wav_arg, &parts, length, pieces, *deadline)?;
    runs.cut = ms_since(started);
    Ok(parts)
}

/// What whisper-cli hears in `inputs`, one run each, joined by the mark of
/// the pause between them; and the runs of whisper-cli. Each input holds
/// the stretch of the recording, start and end in ms, that comes with it.
/// Each run, a retry too, gets `limit`, and ends by `cap` at the latest.
fn transcribe(
    hearing: &Hearing,
    inputs: &[(&Path, (u64, u64))],
    model: &str,
    language: &str,
    hint: &str,
    log: &dyn Fn(&str),
    (limit, cap): (Duration, Instant),
) -> Result<(Heard, Runs)> {
    let runs = RefCell::new(Runs::default());
    let by = || (Instant::now() + limit).min(cap);
    let timed = |args: &[&str]| {
        let started = Instant::now();
        let ran = run_tool(
            &hearing.whisper,
            args,
            by().saturating_duration_since(started),
        );
        let mut runs = runs.borrow_mut();
        runs.whisper.push((ms_since(started), ran.is_err()));
        if let Some(load) = ran.as_ref().ok().and_then(|ran| load_time(&ran.stderr)) {
            runs.load.push(load);
        }
        ran
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .to_string();
    let vad = hearing
        .vad
        .as_deref()
        .filter(|vad| vad.exists())
        .map(Path::to_string_lossy);
    // whisper-cli's own 100 ms of silence and 30 ms of pad cut words apart
    // in phone recordings
    let (pause, pad) = ((PAUSE * 1000).to_string(), PAD.to_string());
    let cli = |input: &Path| {
        let input = input.to_string_lossy();
        // The JSON goes to stdout in place of the text. `-nt` would also
        // stop whisper from decoding timestamps, and leave the times of the
        // words a guess
        let mut args = vec![
            "-m", model, "-f", &input, "-l", language, "-t", &threads, "-ojf", "-of", "-",
        ];
        if !hint.is_empty() {
            args.extend(["--prompt", hint]);
        }
        // A VAD model that fails, such as a corrupt one or one that the build
        // cannot use, must not lose the recording
        let run = |on: &[&str]| {
            let Some(vad) = &vad else {
                return timed(&[&args[..], on].concat());
            };
            let with_vad = ["--vad", "-vm", vad, "-vsd", &pause, "-vp", &pad];
            timed(&[&args[..], on, &with_vad].concat()).or_else(|err| {
                log(&format!("error: {err}; heard again without VAD"));
                timed(&[&args[..], on].concat())
            })
        };
        let device = hearing.gpu.map(|gpu| gpu.to_string());
        let ran = match &device {
            None => run(&[])?,
            Some(device) => match run(&["-dev", device]) {
                Ok(ran) => ran,
                // A GPU that is absent, full or broken must not lose the
                // recording
                Err(err) => {
                    log(&format!("error: {err}; the CPU hears it"));
                    run(&["-ng"])?
                }
            },
        };
        cli_json(&ran.stdout)
    };
    let vad_on = if vad.is_some() { "true" } else { "false" };
    let fields = server_fields(language, hint, vad_on, &pause, &pad);
    let mut heard = Heard::default();
    let mut before: Option<u64> = None;
    for &(input, (start, end)) in inputs {
        let warm = match &hearing.warm {
            Some(warm) => warm.hear(input, &fields, by(), &runs, log)?,
            None => None,
        };
        let said = transcript(
            &match warm {
                Some(printed) => printed,
                None => cli(input)?,
            },
            hearing.mark_unsure,
        );
        // The stretches keep `PAD` of the silence at each cut. A stretch
        // without words is part of the pause around it
        let pause = before.map(|before| (start + 2 * PAD).saturating_sub(before));
        if !said.text.is_empty() {
            before = Some(end);
        }
        heard.extend(said, pause, MARK, start);
    }
    Ok((heard, runs.into_inner()))
}

/// The form fields with which whisper-server hears as whisper-cli does in
/// `language`, with the words of `hint`, with VAD when `vad` is `"true"`
/// and its silence and pad in ms. whisper-server keeps the fields of a
/// request that failed for the next one, so these are all that it reads.
fn server_fields<'a>(
    language: &'a str,
    hint: &'a str,
    vad: &'a str,
    silence: &'a str,
    pad: &'a str,
) -> [(&'static str, &'a str); 33] {
    [
        ("response_format", "verbose_json"),
        ("language", language),
        ("detect_language", "false"),
        ("translate", "false"),
        ("prompt", hint),
        ("offset_t", "0"),
        ("offset_n", "0"),
        ("duration", "0"),
        ("max_context", "-1"),
        // whisper-server wraps segments at 60 characters unless set
        ("max_len", "1000000"),
        ("split_on_word", "false"),
        // whisper-server decodes greedily with 2 candidates; whisper-cli
        // searches 5 beams of 5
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
        // Else its verbose JSON detects the language again
        ("no_language_probabilities", "true"),
        ("vad", vad),
        ("vad_threshold", "0.5"),
        ("vad_min_speech_duration_ms", "250"),
        ("vad_min_silence_duration_ms", silence),
        // `FLT_MAX`: no limit
        ("vad_max_speech_duration_s", "3.40282346e38"),
        ("vad_speech_pad_ms", pad),
        ("vad_samples_overlap", "0.1"),
    ]
}

/// What one run of whisper heard, by what it `printed`, with times from
/// the start of its input; an unsure word as `[word?]` when `mark_unsure`.
/// A pause shows only between two segments, whose times are those of the
/// input: whisper times the tokens in the time it heard, which VAD
/// shortens.
fn transcript(printed: &Printed, mark_unsure: bool) -> Heard {
    let mut heard = Heard::default();
    for s in spoken(printed) {
        if let Some(ms) = s.pause {
            heard.pause(ms, "");
        }
        heard.push(&if mark_unsure && s.unsure {
            mark(&s.word)
        } else {
            s.word.clone()
        });
        if let Some((from, to)) = s.segment {
            heard.span = Some((heard.span.map_or(from, |(start, _)| start), to));
        }
        heard.words.push(Word {
            word: s.word,
            start: s.span.map(|(start, _)| start),
            end: s.span.map(|(_, end)| end),
        });
    }
    heard
}

/// What whisper-cli prints with `-ojf -of -`.
#[derive(Deserialize)]
struct Printed {
    transcription: Vec<Segment>,
}

/// The JSON that whisper-cli printed, a control character in it a space.
fn cli_json(json: &str) -> Result<Printed> {
    // whisper-cli escapes only `"` and `\` in its strings
    let json = json.replace(char::is_control, " ");
    serde_json::from_str(&json).map_err(|err| Error::Tool(format!("whisper-cli: {err}")))
}

/// What whisper-server answers with `response_format=verbose_json`
#[derive(Deserialize)]
struct Verbose {
    segments: Vec<VerboseSegment>,
}

/// Its start and end in seconds
#[derive(Deserialize)]
struct VerboseSegment {
    text: String,
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
    #[serde(default)]
    words: Vec<VerboseWord>,
}

/// A token, with its start and end in seconds, -0.01 when whisper gives
/// none
#[derive(Deserialize)]
struct VerboseWord {
    word: String,
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
    probability: f64,
}

/// The verbose JSON of whisper-server as whisper-cli prints it, a control
/// character in its text a space.
fn verbose(body: &[u8]) -> Result<Printed> {
    let read: Verbose = serde_json::from_slice(body)
        .map_err(|err| Error::Tool(format!("{WHISPER_SERVER}: {err}")))?;
    let clean = |text: &str| text.replace(char::is_control, " ");
    let offsets = |start: Option<f64>, end: Option<f64>| {
        Some(Offsets {
            from: rounded_ms(start?)?,
            to: rounded_ms(end?)?,
        })
    };
    let transcription = read
        .segments
        .into_iter()
        .map(|segment| Segment {
            offsets: offsets(segment.start, segment.end),
            text: clean(&segment.text),
            tokens: segment
                .words
                .into_iter()
                .map(|word| Token {
                    text: clean(&word.word),
                    p: word.probability,
                    offsets: offsets(word.start, word.end),
                })
                .collect(),
        })
        .collect();
    Ok(Printed { transcription })
}

#[derive(Deserialize)]
struct Segment {
    /// Its start and end in ms
    #[serde(default)]
    offsets: Option<Offsets>,
    text: String,
    #[serde(default)]
    tokens: Vec<Token>,
}

#[derive(Deserialize)]
struct Token {
    text: String,
    p: f64,
    /// Its start and end in ms, when whisper gives them
    #[serde(default)]
    offsets: Option<Offsets>,
}

#[derive(Clone, Copy, Deserialize)]
struct Offsets {
    from: u64,
    to: u64,
}

/// A word of one run of whisper-cli: as heard, true when whisper is unsure
/// of it, and its start and end in ms in the run, when whisper gave them;
/// the pause before it, when it is the first word of a segment; and the
/// start and end of its segment.
#[derive(Debug, PartialEq)]
struct Spoken {
    word: String,
    unsure: bool,
    span: Option<(u64, u64)>,
    pause: Option<u64>,
    segment: Option<(u64, u64)>,
}

/// The words that whisper `printed`. Their square brackets become round
/// ones, so that no word can pass for a mark of the bot; a word that is
/// only `[BLANK_AUDIO]` goes.
fn spoken(printed: &Printed) -> Vec<Spoken> {
    let mut said = Vec::new();
    let mut before: Option<u64> = None;
    for segment in &printed.transcription {
        let bounds = segment.offsets.map(|o| (o.from, o.to));
        let mut pause = before
            .zip(bounds)
            .map(|(end, (start, _))| start.saturating_sub(end));
        let count = said.len();
        let words: Vec<&str> = segment.text.split_whitespace().collect();
        let timed = token_words(&segment.tokens);
        // A character split over two tokens is no character in either: a
        // split space joins two words
        let timed = if timed.len() == words.len() {
            timed
        } else {
            vec![(1.0, None); words.len()]
        };
        let first = timed
            .iter()
            .find_map(|(_, span)| span.map(|(from, _)| from));
        for (word, (p, span)) in words.into_iter().zip(timed) {
            let span = span
                .zip(bounds)
                .zip(first)
                .map(|(((from, to), (start, _)), first)| {
                    (
                        start + from.saturating_sub(first),
                        start + to.saturating_sub(first),
                    )
                });
            let word: String = word
                .replace("[BLANK_AUDIO]", "")
                .chars()
                .map(|c| match c {
                    '[' | '\u{ff3b}' => '(',
                    ']' | '\u{ff3d}' => ')',
                    c => c,
                })
                .collect();
            if !word.is_empty() {
                said.push(Spoken {
                    word,
                    unsure: p < UNSURE,
                    span,
                    pause: pause.take(),
                    segment: bounds,
                });
            }
        }
        // A segment without words, such as `[BLANK_AUDIO]` or a cough, is
        // part of the pause around it
        if said.len() > count {
            before = bounds.map(|(_, end)| end);
        }
    }
    said
}

/// Each word of `tokens`: the probability of its least probable token
/// with a letter or a digit, else 1, and its start and end in ms, when
/// whisper gave them for each of its tokens. A special token, such as
/// `[_BEG_]`, is no part of a word.
fn token_words(tokens: &[Token]) -> Vec<(f64, Option<(u64, u64)>)> {
    let mut words: Vec<(f64, Option<(u64, u64)>)> = Vec::new();
    let mut open = false;
    for token in tokens.iter().filter(|t| !t.text.starts_with("[_")) {
        let counts = token.text.chars().any(char::is_alphanumeric);
        let span = token.offsets.map(|o| (o.from, o.to));
        for c in token.text.chars() {
            if c.is_whitespace() {
                open = false;
                continue;
            }
            if !open {
                words.push((1.0, span));
                open = true;
            }
            if let Some((p, timed)) = words.last_mut() {
                if counts {
                    *p = p.min(token.p);
                }
                *timed = timed.zip(span).map(|((from, _), (_, to))| (from, to));
            }
        }
    }
    words
}

/// `word` as `[word?]`, with the punctuation around it outside.
fn mark(word: &str) -> String {
    let not_word = |c: char| !c.is_alphanumeric();
    let core = word.trim_matches(not_word);
    if core.is_empty() {
        return word.to_owned();
    }
    let start = word.len() - word.trim_start_matches(not_word).len();
    let end = start + core.len();
    format!("{}[{core}?]{}", &word[..start], &word[end..])
}

/// The form of spoken audio: a voice message, or the wav of the voice
/// server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audio {
    Ogg,
    Wav,
}

/// The id of the model in the config of the voice server
pub const SPEAK_MODEL: &str = "phonon";

/// `text` as audio by the audio.cpp server on the unix socket `socket`,
/// for a voice message then by ffmpeg in Ogg Opus: its bytes and its
/// length in ms. Its files are `out` with a suffix; none is left.
///
/// # Errors
/// [`Error::Refused`] while no server listens on `socket`; else when the
/// server or ffmpeg fails, or both together take longer than
/// `speaking.timeout`.
pub fn speak(
    speaking: &Speaking,
    socket: &Path,
    text: &str,
    out: &Path,
    audio: Audio,
) -> Result<(Vec<u8>, u64)> {
    let deadline = Instant::now() + speaking.timeout;
    let wav = synthesize(socket, text, deadline)?;
    let length = wav_length(&wav)?;
    if audio == Audio::Wav {
        return Ok((wav, length));
    }
    let files = [".wav", ".ogg"].map(|suffix| suffixed(out, suffix));
    let encoded = encode(speaking, &wav, &files, deadline);
    let removed = remove_all(&files);
    let encoded = encoded?;
    removed?;
    Ok((encoded, length))
}

/// `wav` in Ogg Opus by ffmpeg, by way of the wav and ogg `files`.
fn encode(
    speaking: &Speaking,
    wav: &[u8],
    files: &[PathBuf; 2],
    deadline: Instant,
) -> Result<Vec<u8>> {
    fs::write(&files[0], wav)?;
    let [input, ogg] = files.each_ref().map(|file| file.to_string_lossy());
    run_tool(
        &speaking.ffmpeg,
        &[
            "-nostdin",
            "-loglevel",
            "error",
            "-i",
            &input,
            "-ac",
            "1",
            "-c:a",
            "libopus",
            "-b:a",
            "24k",
            "-application",
            "voip",
            "-y",
            &ogg,
        ],
        deadline.saturating_duration_since(Instant::now()),
    )?;
    Ok(fs::read(&files[1])?)
}

/// How long the voice server has to answer whether it is ready
const READY_TIMEOUT: Duration = Duration::from_millis(300);

/// True while the voice server on `socket` answers `GET /health` with a
/// success, within `READY_TIMEOUT`.
#[must_use]
pub fn ready(socket: &Path) -> bool {
    let request = "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    UnixStream::connect(socket)
        .map_err(Error::from)
        .and_then(|stream| {
            exchange(
                stream,
                request.as_bytes(),
                Instant::now() + READY_TIMEOUT,
                VOICE_SERVER,
            )
        })
        .is_ok_and(|(status, _)| (200..300).contains(&status))
}

/// A connection to the voice server on `socket`.
fn connect(socket: &Path) -> Result<UnixStream> {
    use std::io::ErrorKind;

    UnixStream::connect(socket).map_err(|err| {
        if matches!(
            err.kind(),
            ErrorKind::NotFound | ErrorKind::ConnectionRefused
        ) {
            Error::Refused("the voice is not ready; it may still start or download".into())
        } else {
            err.into()
        }
    })
}

/// The request `POST /v1/audio/speech` of the JSON `body`.
fn speech_request(body: &serde_json::Value) -> String {
    let body = body.to_string();
    format!(
        "POST /v1/audio/speech HTTP/1.1\r\nHost: localhost\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The wav that the voice server on `socket` makes of `text`, by `POST
/// /v1/audio/speech`.
fn synthesize(socket: &Path, text: &str, deadline: Instant) -> Result<Vec<u8>> {
    let stream = connect(socket)?;
    let request = speech_request(&serde_json::json!({"model": SPEAK_MODEL, "input": text}));
    let (status, body) = exchange(stream, request.as_bytes(), deadline, VOICE_SERVER)?;
    if !(200..300).contains(&status) {
        return Err(Error::Tool(format!(
            "{VOICE_SERVER} answered {status}: {}",
            message(&body)
        )));
    }
    if !is_wav(&body) {
        return Err(Error::Tool(format!(
            "{VOICE_SERVER} sent no wav: {}",
            message(&body)
        )));
    }
    Ok(body)
}

/// True when `data` starts as a wav.
fn is_wav(data: &[u8]) -> bool {
    data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE")
}

/// The status and body of the reply of `server` on `stream` to `request`,
/// by `deadline`.
fn exchange(
    mut stream: UnixStream,
    request: &[u8],
    deadline: Instant,
    server: &str,
) -> Result<(u16, Vec<u8>)> {
    send(&mut stream, request, deadline, server)?;
    let mut data = Vec::new();
    loop {
        let n = receive(&mut stream, &mut data, deadline, server)?;
        let reply = reply(&data, n == 0).map_err(|err| Error::Tool(format!("{server}: {err}")));
        if let Some(reply) = reply? {
            return Ok(reply);
        }
    }
}

/// The error of `server` that did not answer by its deadline.
fn timed_out(server: &str) -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("{server} timed out"),
    ))
}

/// The time left until `deadline` for `server`.
fn left(deadline: Instant, server: &str) -> Result<Duration> {
    Some(deadline.saturating_duration_since(Instant::now()))
        .filter(|left| !left.is_zero())
        .ok_or_else(|| timed_out(server))
}

/// Writes `request` to `server` on `stream` by `deadline`.
fn send(stream: &mut UnixStream, request: &[u8], deadline: Instant, server: &str) -> Result<()> {
    use std::io::{ErrorKind, Write as _};

    stream.set_write_timeout(Some(left(deadline, server)?))?;
    match stream.write_all(request) {
        Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Err(timed_out(server))
        }
        written => Ok(written?),
    }
}

/// Adds to `data` what `server` sends next on `stream`, by `deadline`: the
/// number of bytes, 0 once it closed the connection.
fn receive(
    stream: &mut UnixStream,
    data: &mut Vec<u8>,
    deadline: Instant,
    server: &str,
) -> Result<usize> {
    use std::io::{ErrorKind, Read as _};

    let mut chunk = vec![0; 64 * 1024];
    stream.set_read_timeout(Some(left(deadline, server)?))?;
    let n = match stream.read(&mut chunk) {
        Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            return Err(timed_out(server));
        }
        n => n?,
    };
    data.extend_from_slice(&chunk[..n]);
    Ok(n)
}

/// The id of the model in the config of the voice server that streams
pub const STREAM_MODEL: &str = "phonon-stream";
/// The sample rate of the audio of `STREAM_MODEL`, which its stream does
/// not say: Phonon's
pub const STREAM_RATE: u32 = 24_000;
/// How long a stream may send nothing once its audio began
const STREAM_STALL: Duration = Duration::from_secs(5);
/// Bytes of one event of a stream at most
const EVENT_MAX: usize = 1 << 20;
/// The data size in the header of a wav that the voice still writes
pub const GROWING: u32 = u32::MAX;

/// `text` spoken into the new wav file `file` as the audio.cpp server on
/// `socket` makes it, by `STREAM_MODEL` when it `streams`: `begun` runs
/// once the file holds the first audio. While the voice writes it, the
/// sizes in its header are `GROWING`; they are set once it stops, also
/// when it fails. A stream that fails before its first audio, as one that
/// a server without `STREAM_MODEL` refuses, gives way to the whole wav by
/// `SPEAK_MODEL` in the time left, which goes into the file at once. Its
/// length in ms.
///
/// # Errors
/// [`Error::Refused`] while no server listens on `socket`; else when the
/// file cannot be made or written, the server fails, it takes longer than
/// `speaking.timeout`, or its stream sends nothing for `speaking.stall`.
pub fn speak_into(
    speaking: &Speaking,
    socket: &Path,
    text: &str,
    file: &Path,
    streams: bool,
    begun: impl FnOnce(),
) -> Result<u64> {
    let deadline = Instant::now() + speaking.timeout;
    // The helper can write in the directory, and a symlink it left there
    // may point anywhere
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)?;
    let mut out = Growing {
        file,
        bytes: None,
        begun: Some(begun),
    };
    if streams {
        let streamed = stream(socket, text, (deadline, speaking.stall), &mut out);
        let audible = out.begun.is_none();
        let closed = out.close();
        match streamed {
            Ok(Some(length)) => {
                closed?;
                return Ok(length);
            }
            Err(err) if audible => return Err(err),
            _ => {}
        }
    }
    let wav = synthesize(socket, text, deadline)?;
    let length = wav_length(&wav)?;
    {
        use std::os::unix::fs::FileExt as _;
        // A header that the stream began to write goes
        out.file.set_len(0)?;
        out.file.write_all_at(&wav, 0)?;
    }
    out.begin();
    Ok(length)
}

/// The new wav file that the voice writes as it makes the audio, and how
/// many bytes of audio it holds, none before its header; `begun` runs once
/// it holds some.
struct Growing<F: FnOnce()> {
    file: fs::File,
    bytes: Option<u64>,
    begun: Option<F>,
}

impl<F: FnOnce()> Growing<F> {
    fn begin(&mut self) {
        if let Some(begun) = self.begun.take() {
            begun();
        }
    }

    /// Adds `pcm` to the audio of the file, which starts with a header of
    /// `GROWING` sizes.
    fn write(&mut self, pcm: &[u8]) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        if self.bytes.is_none() {
            self.file.write_all(&wav_head(STREAM_RATE, GROWING))?;
        }
        self.file.write_all(pcm)?;
        *self.bytes.get_or_insert(0) += pcm.len() as u64;
        self.begin();
        Ok(())
    }

    /// Sets the sizes in the header of the file it streamed into.
    fn close(&mut self) -> Result<()> {
        use std::os::unix::fs::FileExt as _;

        let Some(bytes) = self.bytes else {
            return Ok(());
        };
        let bytes = u32::try_from(bytes).unwrap_or(GROWING - 1);
        self.file.write_all_at(&wav_head(STREAM_RATE, bytes), 0)?;
        Ok(())
    }
}

/// The 44 bytes of the header of a 16-bit mono wav at `rate` with `data`
/// bytes of audio.
fn wav_head(rate: u32, data: u32) -> [u8; 44] {
    let mut head = [0; 44];
    let parts: [&[u8]; 12] = [
        b"RIFF",
        &data.saturating_add(36).to_le_bytes(),
        b"WAVEfmt ",
        &16_u32.to_le_bytes(),
        &1_u16.to_le_bytes(),
        &1_u16.to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * 2).to_le_bytes(),
        &2_u16.to_le_bytes(),
        &16_u16.to_le_bytes(),
        b"data",
        &data.to_le_bytes(),
    ];
    let mut at = 0;
    for part in parts {
        head[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    head
}

/// Streams `text` by `STREAM_MODEL` of the voice server on `socket` into
/// `out`, as server-sent events of 16-bit PCM in base64, by `deadline`, and
/// with no `stall` once its audio began: its length in ms, none when the
/// server answers with an HTTP error.
fn stream(
    socket: &Path,
    text: &str,
    (deadline, stall): (Instant, Duration),
    out: &mut Growing<impl FnOnce()>,
) -> Result<Option<u64>> {
    let bad = |why: &str| Error::Tool(format!("{VOICE_SERVER}: {why}"));
    let mut stream = connect(socket)?;
    let request = speech_request(&serde_json::json!({
        "model": STREAM_MODEL,
        "input": text,
        "response_format": "pcm",
        "stream_format": "sse",
    }));
    send(&mut stream, request.as_bytes(), deadline, VOICE_SERVER)?;
    let mut data = Vec::new();
    let mut received = 0;
    let mut more = |data: &mut Vec<u8>, began: bool| -> Result<bool> {
        let by = if began {
            deadline.min(Instant::now() + stall)
        } else {
            deadline
        };
        let n = receive(&mut stream, data, by, VOICE_SERVER)?;
        received += n;
        if received > REPLY_MAX {
            return Err(bad("the reply is too long"));
        }
        Ok(n > 0)
    };
    let end = loop {
        if let Some(end) = find(&data, b"\r\n\r\n") {
            break end;
        }
        if !more(&mut data, false)? {
            return Err(bad("no reply"));
        }
    };
    let (status, _, chunked) = head(&data[..end])?;
    if !(200..300).contains(&status) {
        return Ok(None);
    }
    if !chunked {
        return Err(bad("the stream is not chunked"));
    }
    let mut body = data.split_off(end + 4);
    let mut events = Vec::new();
    let mut done = false;
    loop {
        let (mut at, mut ended) = (0, false);
        while let Some((chunk, used)) = next_chunk(&body[at..])? {
            ended = chunk.is_empty();
            // The lines of an event may end in CR LF
            events.extend(chunk.iter().filter(|&&b| b != b'\r'));
            at += used;
            if ended {
                break;
            }
        }
        body.drain(..at);
        let mut from = 0;
        while let Some(end) = find(&events[from..], b"\n\n") {
            left(deadline, VOICE_SERVER)?;
            done |= stream_event(&events[from..from + end], out)?;
            from += end + 2;
        }
        events.drain(..from);
        if events.len() > EVENT_MAX || body.len() > EVENT_MAX + 64 {
            return Err(bad("an event is too long"));
        }
        if ended {
            break;
        }
        if !more(&mut body, out.bytes.is_some())? {
            return Err(bad("the stream ends early"));
        }
    }
    let Some(bytes) = out.bytes.filter(|_| done) else {
        return Err(bad("the stream ends without its audio"));
    };
    Ok(Some(bytes * 1000 / u64::from(STREAM_RATE * 2)))
}

/// Acts on the server-sent `event` of a stream: its audio goes to `out`.
/// True for the event that ends the audio.
fn stream_event(event: &[u8], out: &mut Growing<impl FnOnce()>) -> Result<bool> {
    use base64::Engine as _;

    let bad = |why: &str| Error::Tool(format!("{VOICE_SERVER}: {why}"));
    let text = String::from_utf8_lossy(event);
    let data: String = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect();
    if data.is_empty() || data == "[DONE]" {
        return Ok(false);
    }
    let json: serde_json::Value =
        serde_json::from_str(&data).map_err(|_| bad("an event is no JSON"))?;
    match json["type"].as_str() {
        Some("speech.audio.delta") => {
            let audio = json["audio"].as_str().unwrap_or_default();
            let pcm = base64::engine::general_purpose::STANDARD
                .decode(audio)
                .map_err(|_| bad("the audio is no base64"))?;
            out.write(&pcm)?;
            Ok(false)
        }
        Some("speech.audio.done") => Ok(true),
        Some("error") => Err(bad(&message(data.as_bytes()))),
        _ => Ok(false),
    }
}

/// Bytes of a reply of a server at most: some 20 minutes of speech
const REPLY_MAX: usize = 64 * 1024 * 1024;

/// The position of `needle` in `data`.
fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

/// The status and body of the HTTP reply in `data`, once it is whole; the
/// server closed the connection after it when `closed`.
fn reply(data: &[u8], closed: bool) -> Result<Option<(u16, Vec<u8>)>> {
    let bad = |why: &str| Error::Tool(why.into());
    if data.len() > REPLY_MAX {
        return Err(bad("the reply is too long"));
    }
    let Some(end) = find(data, b"\r\n\r\n") else {
        return if closed {
            Err(bad("no reply"))
        } else {
            Ok(None)
        };
    };
    let (status, length, chunked) = head(&data[..end])?;
    let rest = &data[end + 4..];
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(length) = length {
        rest.get(..length).map(<[u8]>::to_vec)
    } else {
        closed.then(|| rest.to_vec())
    };
    match body {
        Some(body) => Ok(Some((status, body))),
        None if closed => Err(bad("the reply ends early")),
        None => Ok(None),
    }
}

/// The status of the HTTP reply with the head `head`, the length of its
/// body, and whether the body is chunked.
fn head(head: &[u8]) -> Result<(u16, Option<usize>, bool)> {
    let bad = |why: &str| Error::Tool(why.into());
    let head = String::from_utf8_lossy(head);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| bad("no status"))?;
    let (mut length, mut chunked) = (None, false);
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| bad("bad length"))?,
            );
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.trim().eq_ignore_ascii_case("chunked");
        }
    }
    Ok((status, length, chunked))
}

/// The body of the chunked `data` once its last chunk is there, else
/// none. The chunks are copied once, when all are there.
///
/// # Errors
/// When `data` is no chunked body.
fn dechunk(data: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut chunks = Vec::new();
    let mut at = 0;
    loop {
        let Some((chunk, used)) = next_chunk(&data[at..])? else {
            return Ok(None);
        };
        if chunk.is_empty() {
            return Ok(Some(chunks.concat()));
        }
        chunks.push(chunk);
        at += used;
    }
}

/// The first chunk of the chunked `data`, once it is whole, and the bytes
/// up to its end; the last chunk is empty.
///
/// # Errors
/// When `data` is no chunked body.
fn next_chunk(data: &[u8]) -> Result<Option<(&[u8], usize)>> {
    let bad = || Error::Tool("bad chunk".into());
    let Some(eol) = find(data, b"\r\n") else {
        return Ok(None);
    };
    let size = std::str::from_utf8(&data[..eol]).map_err(|_| bad())?;
    let size = size.split(';').next().unwrap_or_default().trim();
    let size = usize::from_str_radix(size, 16).map_err(|_| bad())?;
    let at = eol + 2;
    if size == 0 {
        return Ok(Some((&[], at)));
    }
    let end = at.checked_add(size).ok_or_else(bad)?;
    let Some(eol) = data.get(end..).and_then(|rest| rest.get(..2)) else {
        return Ok(None);
    };
    if eol != b"\r\n" {
        return Err(bad());
    }
    Ok(Some((&data[at..end], end + 2)))
}

/// What the server said in `body`: the message of its JSON error, else
/// the start of its text.
fn message(body: &[u8]) -> String {
    let json: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    match json["error"]["message"].as_str().or(json["error"].as_str()) {
        Some(said) => said.to_owned(),
        None => String::from_utf8_lossy(body)
            .trim()
            .chars()
            .take(200)
            .collect(),
    }
}

/// The length in ms of `wav`, by its `fmt ` and `data` chunks.
fn wav_length(wav: &[u8]) -> Result<u64> {
    let bad = || Error::Tool("the voice server sent no readable wav".into());
    let (fmt, size) = wav_chunks(wav).ok_or_else(bad)?;
    let rate = fmt
        .get(8..12)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .filter(|rate| *rate > 0)
        .ok_or_else(bad)?;
    Ok(u64::try_from(size).map_err(|_| bad())? * 1000 / u64::from(rate))
}

/// The sample rate of `wav`, by its `fmt ` chunk.
fn wav_rate(wav: &[u8]) -> Option<u32> {
    let (fmt, _) = wav_chunks(wav)?;
    fmt.get(4..8)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The body of the `fmt ` chunk of `wav`, and the bytes of its `data`
/// chunk, which comes after it.
fn wav_chunks(wav: &[u8]) -> Option<(&[u8], usize)> {
    let mut at = 12;
    let mut fmt = None;
    while let Some(head) = wav.get(at..at + 8) {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let size = usize::try_from(size).ok()?;
        let body = &wav[at + 8..];
        match &head[..4] {
            b"fmt " => fmt = Some(body),
            // A server that streams may leave the size unset
            b"data" => return Some((fmt?, size.min(body.len()))),
            _ => {}
        }
        at = at
            .saturating_add(8)
            .saturating_add(size)
            .saturating_add(size % 2);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hear_limit_is_twenty_seconds_and_twice_the_length_at_most_the_cap() {
        assert_eq!(hear_limit(0, HEAR_TIMEOUT), Duration::from_secs(20));
        assert_eq!(hear_limit(1500, HEAR_TIMEOUT), Duration::from_secs(23));
        assert_eq!(hear_limit(60_000, HEAR_TIMEOUT), HEAR_TIMEOUT);
        assert_eq!(hear_limit(u64::MAX, HEAR_TIMEOUT), HEAR_TIMEOUT);
    }

    #[test]
    fn load_time_is_read_from_the_timings_of_whisper() {
        let stderr = "whisper_init_from_file_with_params_no_state: loading model from 'm.bin'
whisper_model_load: CPU total size =   574.04 MB
system_info: n_threads = 8 / 16 | WHISPER : COREML = 0 | OPENVINO = 0 |

main: processing 'u.wav' (52480 samples, 3.3 sec), 8 threads, 1 processors, 5 beams + best of 5, lang = en, task = transcribe, timestamps = 0 ...

whisper_print_timings:     load time =   412.62 ms
whisper_print_timings:     fallbacks =   0 p /   0 h
whisper_print_timings:      mel time =     3.21 ms
whisper_print_timings:   sample time =    17.80 ms /    52 runs (     0.34 ms per run)
whisper_print_timings:   encode time =   590.11 ms /     1 runs (   590.11 ms per run)
whisper_print_timings:    total time =  1104.95 ms
";
        assert_eq!(load_time(stderr), Some(413));
        assert_eq!(
            load_time("whisper_print_timings:     load time =  x ms"),
            None
        );
        assert_eq!(load_time(""), None);
    }

    #[test]
    fn rest_doubles_with_each_time_out_in_a_row_up_to_its_cap() {
        let start = Instant::now();
        let mut rest = Rest::default();
        let mut at = start;
        let mut spans = Vec::new();
        for _ in 0..7 {
            rest = rest.after(at, true);
            spans.push(rest.left(at).expect("rests").as_secs() / 60);
            at += Duration::from_hours(1);
            assert_eq!(rest.left(at), None);
        }
        assert_eq!(spans, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn rest_ends_with_a_try_that_does_not_time_out() {
        let start = Instant::now();
        let rest = Rest::default().after(start, true).after(start, true);
        assert_eq!(rest.left(start), Some(REST_FIRST * 2));
        assert_eq!(rest.left(start + REST_FIRST), Some(REST_FIRST));
        let rest = rest.after(start, false);
        assert_eq!(rest.left(start), None);
        assert_eq!(rest.after(start, true).left(start), Some(REST_FIRST));
    }

    #[test]
    fn seconds_are_read_as_millis() {
        for (text, ms) in [
            ("1.076563", 1076),
            ("2.8", 2800),
            ("5", 5000),
            (" 12.25\n", 12250),
            ("-0.012", 0),
            ("1e-05", 0),
            ("x", 0),
        ] {
            assert_eq!(millis(text), ms, "{text}");
        }
    }

    #[test]
    fn silences_are_read_from_what_ffmpeg_prints() {
        let printed = "frame:60   pts:61440   pts_time:3.84\n\
                       lavfi.silence_start=-0.01\n\
                       lavfi.silence_end=1.5\n\
                       lavfi.silence_duration=1.51\n\
                       lavfi.silence_start=9.499375\n";
        assert_eq!(silences(printed), [(0, Some(1500)), (9499, None)]);
        assert_eq!(silences(""), []);
    }

    #[test]
    fn no_silence_is_one_stretch() {
        assert_eq!(stretches(&[], 10_000), [(0, 10_000)]);
    }

    #[test]
    fn inner_pause_splits() {
        assert_eq!(
            stretches(&[(3000, Some(4500))], 10_000),
            [(0, 3200), (4300, 10_000)]
        );
    }

    #[test]
    fn silence_at_the_ends_is_cut() {
        assert_eq!(
            stretches(&[(0, Some(1500)), (8000, Some(9950))], 10_000),
            [(1300, 8200)]
        );
        assert_eq!(stretches(&[(8000, None)], 10_000), [(0, 8200)]);
        assert_eq!(stretches(&[(50, None)], 10_000), []);
    }

    #[test]
    fn longest_pauses_are_kept_in_time_order() {
        let silences: Vec<(u64, Option<u64>)> = (1..=10)
            .map(|i| (i * 10_000, Some(i * 10_000 + 1000 + i * 10)))
            .collect();
        let parts = stretches(&silences, 200_000);
        assert_eq!(parts.len(), MAX_PAUSES + 1);
        assert_eq!(parts[0], (0, 30_200));
        assert_eq!(parts[1], (30_830, 40_200));
        assert_eq!(parts[MAX_PAUSES], (100_900, 200_000));
    }

    #[test]
    fn mark_leaves_punctuation_outside() {
        for (word, marked) in [
            ("Vladow", "[Vladow?]"),
            ("Vladow,", "[Vladow?],"),
            ("\"don't.\"", "\"[don't?].\""),
            ("käännä...", "[käännä?]..."),
            ("...", "..."),
            ("", ""),
        ] {
            assert_eq!(mark(word), marked, "{word}");
        }
    }

    /// The text of `json`, as whisper-cli prints it, with unsure words
    /// marked.
    fn said(json: &str) -> String {
        heard(json).text
    }

    /// What whisper-cli heard by `json`, with unsure words marked.
    fn heard(json: &str) -> Heard {
        transcript(&cli_json(json).expect("read"), true)
    }

    /// A segment of whisper-cli, its start and end in ms, and its words,
    /// each with its start and end in ms
    type Printed<'a> = ((u64, u64), &'a [(&'a str, u64, u64)]);

    /// What whisper-cli prints for `segments`, each word sure.
    fn printed(segments: &[Printed]) -> String {
        let segments: Vec<serde_json::Value> = segments
            .iter()
            .map(|&((from, to), words)| {
                let tokens: Vec<serde_json::Value> = words
                    .iter()
                    .map(|(word, from, to)| {
                        serde_json::json!({"text": format!(" {word}"), "p": 0.9,
                            "offsets": {"from": from, "to": to}})
                    })
                    .collect();
                let text: String = words.iter().flat_map(|(word, ..)| [" ", word]).collect();
                serde_json::json!({"offsets": {"from": from, "to": to}, "text": text,
                    "tokens": tokens})
            })
            .collect();
        serde_json::json!({"transcription": segments}).to_string()
    }

    #[test]
    fn words_that_tokens_split_apart_are_left_unmarked() {
        let json = r#"{"transcription": [{"text": " a\u00a0b", "tokens": [
            {"text": " a", "p": 0.1}, {"text": "\ufffd", "p": 0.1}, {"text": "\ufffdb", "p": 0.1}
        ]}]}"#;
        assert_eq!(said(json), "a b");
        assert_eq!(said(r#"{"transcription": []}"#), "");
    }

    #[test]
    fn pause_mark_rounds_to_whole_seconds() {
        assert_eq!(pause_mark(3001), "[\u{2026} 3 s]");
        assert_eq!(pause_mark(12_499), "[\u{2026} 12 s]");
        assert_eq!(pause_mark(12_500), "[\u{2026} 13 s]");
    }

    #[test]
    fn pause_longer_than_shown_between_segments_shows_its_length() {
        let json = printed(&[
            ((0, 700), &[("Read", 0, 300), ("this.", 300, 700)]),
            (
                (12_400, 20_000),
                &[
                    ("Now", 12_400, 12_700),
                    ("go", 17_700, 17_900),
                    ("on.", 17_900, 18_200),
                ],
            ),
            ((22_900, 23_200), &[("Yes.", 22_900, 23_200)]),
        ]);
        assert_eq!(said(&json), "Read this. [\u{2026} 12 s] Now go on. Yes.");
    }

    #[test]
    fn segment_without_words_is_part_of_the_pause() {
        let json = include_str!("../tests/fixtures/whisper/segments.json");
        let heard = heard(json);
        assert_eq!(heard.text, "Read this. [\u{2026} 12 s] Now [go?].");
        assert_eq!(
            heard.pauses,
            [Pause {
                after: 1,
                ms: 11_700
            }]
        );
        let words: Vec<_> = heard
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
            [
                ("Read", 0, 300),
                ("this.", 300, 700),
                ("Now", 12_400, 12_700),
                ("go.", 12_700, 13_100)
            ]
        );
        assert_eq!(heard.span, Some((0, 13_100)));
    }

    #[test]
    fn pause_comes_after_the_word_before_it_with_times_or_not() {
        let json = r#"{"transcription": [
            {"offsets": {"from": 0, "to": 300}, "text": " a", "tokens": [
                {"text": " a", "p": 0.9, "offsets": {"from": 0, "to": 300}}]},
            {"offsets": {"from": 400, "to": 700}, "text": " b c", "tokens": [
                {"text": " b", "p": 0.9}, {"text": "�", "p": 0.9}, {"text": "�c", "p": 0.9}]},
            {"offsets": {"from": 5000, "to": 5300}, "text": " d", "tokens": [
                {"text": " d", "p": 0.9, "offsets": {"from": 5000, "to": 5300}}]}
        ]}"#;
        let heard = heard(json);
        assert_eq!(heard.text, "a b c [\u{2026} 4 s] d");
        let pauses = [Pause { after: 0, ms: 100 }, Pause { after: 2, ms: 4300 }];
        assert_eq!(heard.pauses, pauses);
        let words: Vec<_> = heard.words.iter().map(|w| w.word.as_str()).collect();
        assert_eq!(words, ["a", "b", "c", "d"]);
    }

    #[test]
    fn word_without_times_has_none() {
        let json = r#"{"transcription": [{"offsets": {"from": 0, "to": 13000},
            "text": " Read this. Now", "tokens": [
            {"text": " Read", "p": 0.9, "offsets": {"from": 0, "to": 300}},
            {"text": " this", "p": 0.9},
            {"text": ".", "p": 0.9, "offsets": {"from": 600, "to": 700}},
            {"text": " Now", "p": 0.9, "offsets": {"from": 12400, "to": 12700}}
        ]}]}"#;
        assert_eq!(said(json), "Read this. Now");
        let words = spoken(&cli_json(json).expect("read"));
        assert_eq!(words[1].span, None);
        assert_eq!(words[2].span, Some((12_400, 12_700)));
    }

    #[test]
    fn token_times_count_from_the_start_of_their_segment() {
        // VAD leaves silence out of the time of the tokens, but not of the
        // segments
        let json = printed(&[
            ((0, 800), &[("a", 0, 300), ("b", 300, 800)]),
            ((9000, 9600), &[("c", 1000, 1200), ("d", 1200, 1600)]),
        ]);
        assert_eq!(said(&json), "a b [\u{2026} 8 s] c d");
        let spans: Vec<_> = spoken(&cli_json(&json).expect("read"))
            .into_iter()
            .map(|s| s.span)
            .collect();
        assert_eq!(
            spans,
            [
                Some((0, 300)),
                Some((300, 800)),
                Some((9000, 9200)),
                Some((9200, 9600))
            ]
        );
    }

    #[test]
    fn verbose_json_of_the_server_reads_as_the_json_of_whisper_cli() {
        let server = br#"{"segments": [{"id": 0, "text": " run\u0001the tests", "start": 0.0,
            "end": 1.2000000000000002, "words": [
            {"word": " run", "start": 0.0, "end": 0.30000000000000004, "probability": 0.9},
            {"word": "\u0001the", "start": -0.01, "end": -0.01, "probability": 0.2},
            {"word": " tests", "start": 0.6, "end": 1.2000000000000002, "probability": 0.9}
        ]}, {"id": 1, "text": " [BLANK_AUDIO]", "start": 1.2, "end": 9.0}]}"#;
        let cli = "{\"transcription\": [{\"offsets\": {\"from\": 0, \"to\": 1200},
            \"text\": \" run\u{1}the tests\", \"tokens\": [
            {\"text\": \" run\", \"p\": 0.9, \"offsets\": {\"from\": 0, \"to\": 300}},
            {\"text\": \"\u{1}the\", \"p\": 0.2},
            {\"text\": \" tests\", \"p\": 0.9, \"offsets\": {\"from\": 600, \"to\": 1200}}
        ]}, {\"offsets\": {\"from\": 1200, \"to\": 9000}, \"text\": \" [BLANK_AUDIO]\"}]}";
        let words = spoken(&verbose(server).expect("read"));
        assert_eq!(words, spoken(&cli_json(cli).expect("read")));
        assert_eq!(words[1].span, None);
        assert!(words[1].unsure);
        assert_eq!(words[2].span, Some((600, 1200)));
        assert!(verbose(b"{\"error\": \"busy\"}").is_err());
    }

    #[test]
    fn control_characters_in_the_json_are_spaces() {
        let json = "{\"transcription\": [{\"text\": \" run\u{1}the\ttests\r\"}]}";
        assert_eq!(said(json), "run the tests");
    }

    #[test]
    fn whisper_cannot_make_a_mark_of_the_bot() {
        let json = printed(&[(
            (0, 1200),
            &[
                ("Wait", 0, 300),
                ("[[\u{2026}", 300, 400),
                ("1", 400, 500),
                ("s]\u{2026}", 500, 600),
                ("12", 600, 700),
                ("s]", 700, 800),
                ("\u{ff3b}\u{2026}\u{200b}3", 800, 900),
                ("S\u{ff3d}", 900, 1000),
                ("[sure?]", 1000, 1100),
                ("on", 1100, 1200),
            ],
        )]);
        assert_eq!(
            said(&json),
            "Wait ((\u{2026} 1 s)\u{2026} 12 s) (\u{2026}\u{200b}3 S) (sure?) on"
        );
        let music = said(r#"{"transcription": [{"text": " [MUSIC] (wind)"}]}"#);
        assert_eq!(music, "(MUSIC) (wind)");
        assert!(no_words(&music));
    }

    #[test]
    fn hint_skips_comments_blanks_and_control_characters() {
        let (hint, left) = hint("# names\nzorblat\n\n  Quindle  \r\nMira\u{7} Vale\n#Bob\n");
        assert_eq!((hint.as_str(), left), ("zorblat, Quindle, Mira Vale", 0));
        assert_eq!(super::hint(""), (String::new(), 0));
    }

    /// A wav of 16-bit mono at 24 kHz with `chunk` before its `data` of
    /// `size` bytes.
    fn wav(chunk: &[u8], size: u32) -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(24_000_u32.to_le_bytes());
        wav.extend(48_000_u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0");
        wav.extend(chunk);
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        wav.resize(wav.len() + 4800, 0);
        wav
    }

    #[test]
    fn wav_length_is_read_from_its_chunks() {
        assert_eq!(wav_length(&wav(b"", 4800)).expect("length"), 100);
        assert_eq!(
            wav_length(&wav(b"LIST\x03\0\0\0abc\0", 4800)).expect("length"),
            100
        );
        assert_eq!(wav_length(&wav(b"", u32::MAX)).expect("length"), 100);
        for bad in [&b"RIFF"[..], b"", &wav(b"", 4800)[..36]] {
            assert!(wav_length(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reply_is_whole_by_its_length_its_chunks_or_its_end() {
        let full = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc";
        assert_eq!(
            reply(full, false).expect("read"),
            Some((200, b"abc".to_vec()))
        );
        assert_eq!(reply(&full[..full.len() - 1], false).expect("read"), None);
        assert!(reply(&full[..full.len() - 1], true).is_err());
        let chunked = b"HTTP/1.1 500 Oops\r\ntransfer-encoding: chunked\r\n\r\n2;x=y\r\nab\r\n1\r\nc\r\n0\r\n\r\n";
        assert_eq!(
            reply(chunked, false).expect("read"),
            Some((500, b"abc".to_vec()))
        );
        assert_eq!(
            reply(&chunked[..chunked.len() - 5], false).expect("read"),
            None
        );
        let open = b"HTTP/1.1 200 OK\r\n\r\nab";
        assert_eq!(reply(open, false).expect("read"), None);
        assert_eq!(
            reply(open, true).expect("read"),
            Some((200, b"ab".to_vec()))
        );
        assert!(
            reply(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
                false
            )
            .is_err()
        );
        assert!(reply(b"", true).is_err());
    }

    #[test]
    fn reply_takes_its_length_of_the_body() {
        assert_eq!(
            reply(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcdef", false).expect("read"),
            Some((200, b"abc".to_vec()))
        );
    }

    #[test]
    fn reply_without_status_or_length_is_bad() {
        for (data, why) in [
            (&b"HTTP/1.1\r\n\r\n"[..], "no status"),
            (b"nonsense\r\n\r\n", "no status"),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\nabc",
                "bad length",
            ),
        ] {
            let err = reply(data, false).expect_err("bad");
            assert_eq!(err.to_string(), why);
        }
    }

    #[test]
    fn chunk_without_its_line_end_is_bad() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcXY0\r\n\r\n";
        assert!(reply(chunked, false).is_err());
        let early = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r";
        assert_eq!(reply(early, false).expect("read"), None);
    }

    #[test]
    fn reply_longer_than_its_limit_is_bad() {
        let mut data = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        data.resize(REPLY_MAX + 1, b'a');
        assert!(reply(&data, false).is_err());
    }

    #[test]
    fn message_is_the_error_of_the_json_else_the_text() {
        assert_eq!(message(br#"{"error":{"message":"no","type":"t"}}"#), "no");
        assert_eq!(message(br#"{"error":"busy"}"#), "busy");
        assert_eq!(message(b" down \n"), "down");
    }

    #[test]
    fn hint_stops_at_its_limit() {
        let word = "zorblat".repeat(10);
        let text = format!("{word}\n").repeat(12);
        let (hint, left) = hint(&text);
        assert!(hint.chars().count() <= HINT_MAX, "{}", hint.len());
        assert_eq!(hint.matches(&word).count(), 8);
        assert_eq!(left, 4);
    }
}
