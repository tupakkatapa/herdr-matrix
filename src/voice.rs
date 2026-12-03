//! Voice messages: whisper.cpp hears them, Phonon on audio.cpp speaks them.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::process::{Ran, run_bounded};
use crate::{Error, Result, files};

/// How long ffmpeg and whisper-cli take at most for one voice message
pub const HEAR_TIMEOUT: Duration = Duration::from_mins(2);
/// How long the voice server and ffmpeg take at most for one voice message
pub const SPEAK_TIMEOUT: Duration = Duration::from_mins(1);

/// How whisper.cpp hears: its programs, by name on `PATH` unless set, and
/// its settings.
pub struct Hearing {
    pub ffmpeg: PathBuf,
    pub whisper: PathBuf,
    /// How long all runs for one voice message may take together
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
        }
    }
}

/// How the voice server's speech becomes a voice message: ffmpeg, by name
/// on `PATH` unless set.
#[derive(Clone)]
pub struct Speaking {
    pub ffmpeg: PathBuf,
    /// How long the voice server and ffmpeg together may take
    pub timeout: Duration,
}

impl Default for Speaking {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".into(),
            timeout: SPEAK_TIMEOUT,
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
    let took = Duration::try_from_secs_f64(ms / 1000.0).ok()?;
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

/// How long the bot leaves a voice server alone after it timed out; each
/// next time-out in a row doubles it
const REST_FIRST: Duration = Duration::from_mins(1);
const REST_MAX: Duration = Duration::from_mins(30);

/// Until when the voice server is left alone after it timed out, and for
/// how long.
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
}

impl Speaker {
    #[must_use]
    pub fn new(speaking: Speaking, socket: PathBuf, out: PathBuf) -> Self {
        Self {
            speaking,
            socket,
            out,
            rest: Arc::default(),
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
        let rest = *self.rest();
        if let Some(left) = rest.left(Instant::now()) {
            return Err(Error::Refused(format!(
                "the voice server did not answer in time; the bot tries it again in {} s",
                left.as_secs_f64().ceil()
            )));
        }
        files::private_dir(self.out.parent().unwrap_or(&self.out))?;
        let started = Instant::now();
        let spoken = speak(&self.speaking, &self.socket, text, &self.out, audio);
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

/// What is said in a recording, by whisper.cpp in `language`, with the
/// words of `hint` as its prompt, within `hearing.timeout`. A pause shows
/// as `…`, one longer than [`PAUSE_SHOWN`] as its length, `[… 12 s]`;
/// silence at the start and end is cut. The square brackets of what whisper
/// heard are round: only the bot marks in them. A stretch in which the VAD
/// model of `hearing` hears no speech is left out. With
/// `hearing.mark_unsure`, a word that whisper is unsure of shows as
/// `[word?]`.
///
/// A run of whisper-cli with the VAD model that fails runs again without
/// it. With a GPU set, a run that fails then runs again on the CPU. Each
/// such failure goes to `log`. The text comes with its runs.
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
    let deadline = Instant::now() + hearing.timeout;
    let copy = private_copy(audio, &hearing.work)?;
    let audio = copy.as_path();
    let wav = suffixed(audio, ".wav");
    let mut pieces = Vec::new();
    let mut runs = Runs::default();
    let parts = if whole {
        Ok(Vec::new())
    } else {
        split(hearing, audio, &wav, &mut pieces, &mut runs, deadline)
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
        let said = transcribe(hearing, &inputs, model, language, hint, log, deadline);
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
fn private_copy(audio: &Path, dir: &Path) -> Result<PathBuf> {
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
/// ends by `deadline`, and its time goes to `runs`.
fn split(
    hearing: &Hearing,
    audio: &Path,
    wav: &Path,
    pieces: &mut Vec<PathBuf>,
    runs: &mut Runs,
    deadline: Instant,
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
    let parts = stretches(&silences(&ran.stdout), length);
    if parts == [(0, length)] {
        return Ok(parts);
    }
    let started = Instant::now();
    cut(hearing, audio, &wav_arg, &parts, length, pieces, deadline)?;
    runs.cut = ms_since(started);
    Ok(parts)
}

/// What whisper-cli hears in `inputs`, one run each, all by `deadline`,
/// joined by the mark of the pause between them; and the runs of
/// whisper-cli. Each input holds the stretch of the recording, start and
/// end in ms, that comes with it.
fn transcribe(
    hearing: &Hearing,
    inputs: &[(&Path, (u64, u64))],
    model: &str,
    language: &str,
    hint: &str,
    log: &dyn Fn(&str),
    deadline: Instant,
) -> Result<(Heard, Runs)> {
    let runs = RefCell::new(Runs::default());
    let timed = |args: &[&str]| {
        let started = Instant::now();
        let ran = run_tool(
            &hearing.whisper,
            args,
            deadline.saturating_duration_since(started),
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
    let mut heard = Heard::default();
    let mut before: Option<u64> = None;
    for &(input, (start, end)) in inputs {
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
        let said = transcript(&ran.stdout, hearing.mark_unsure)?;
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

/// What one run of whisper-cli heard, by the JSON it printed, with times
/// from the start of its input; an unsure word as `[word?]` when
/// `mark_unsure`. A pause shows only between two segments, whose times are
/// those of the input: whisper times the tokens in the time it heard, which
/// VAD shortens.
fn transcript(json: &str, mark_unsure: bool) -> Result<Heard> {
    let mut heard = Heard::default();
    for s in spoken(json)? {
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
    Ok(heard)
}

/// What whisper-cli prints with `-ojf -of -`.
#[derive(Deserialize)]
struct Printed {
    transcription: Vec<Segment>,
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

/// The words of the JSON that whisper-cli printed, a control character in
/// it a space. Its square brackets become round ones, so that no word can
/// pass for a mark of the bot; a word that is only `[BLANK_AUDIO]` goes.
fn spoken(json: &str) -> Result<Vec<Spoken>> {
    // whisper-cli escapes only `"` and `\` in its strings
    let json = json.replace(char::is_control, " ");
    let printed: Printed =
        serde_json::from_str(&json).map_err(|err| Error::Tool(format!("whisper-cli: {err}")))?;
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
    Ok(said)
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
    std::os::unix::net::UnixStream::connect(socket)
        .map_err(Error::from)
        .and_then(|stream| exchange(stream, request, Instant::now() + READY_TIMEOUT))
        .is_ok_and(|(status, _)| (200..300).contains(&status))
}

/// The wav that the voice server on `socket` makes of `text`, by `POST
/// /v1/audio/speech`.
fn synthesize(socket: &Path, text: &str, deadline: Instant) -> Result<Vec<u8>> {
    use std::io::ErrorKind;

    let stream = std::os::unix::net::UnixStream::connect(socket).map_err(|err| {
        if matches!(
            err.kind(),
            ErrorKind::NotFound | ErrorKind::ConnectionRefused
        ) {
            Error::Refused("the voice is not ready; it may still start or download".into())
        } else {
            err.into()
        }
    })?;
    let body = serde_json::json!({"model": SPEAK_MODEL, "input": text}).to_string();
    let request = format!(
        "POST /v1/audio/speech HTTP/1.1\r\nHost: localhost\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, body) = exchange(stream, &request, deadline)?;
    if !(200..300).contains(&status) {
        return Err(Error::Tool(format!(
            "the voice server answered {status}: {}",
            message(&body)
        )));
    }
    if !(body.starts_with(b"RIFF") && body.get(8..12) == Some(b"WAVE")) {
        return Err(Error::Tool(format!(
            "the voice server sent no wav: {}",
            message(&body)
        )));
    }
    Ok(body)
}

/// The status and body of the reply of the voice server on `stream` to
/// `request`, by `deadline`.
fn exchange(
    mut stream: std::os::unix::net::UnixStream,
    request: &str,
    deadline: Instant,
) -> Result<(u16, Vec<u8>)> {
    use std::io::{ErrorKind, Read as _, Write as _};

    let timed_out = || Error::Tool("the voice server timed out".into());
    let left =
        || Some(deadline.saturating_duration_since(Instant::now())).filter(|left| !left.is_zero());
    stream.set_write_timeout(Some(left().ok_or_else(timed_out)?))?;
    stream.write_all(request.as_bytes())?;
    let mut data = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        stream.set_read_timeout(Some(left().ok_or_else(timed_out)?))?;
        let n = match stream.read(&mut chunk) {
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err(timed_out());
            }
            n => n?,
        };
        data.extend_from_slice(&chunk[..n]);
        if let Some(reply) = reply(&data, n == 0)? {
            return Ok(reply);
        }
    }
}

/// Bytes of a reply of the voice server at most: some 20 minutes of speech
const REPLY_MAX: usize = 64 * 1024 * 1024;

/// The position of `needle` in `data`.
fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

/// The status and body of the HTTP reply in `data`, once it is whole; the
/// server closed the connection after it when `closed`.
fn reply(data: &[u8], closed: bool) -> Result<Option<(u16, Vec<u8>)>> {
    let bad = |why: &str| Error::Tool(format!("the voice server: {why}"));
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
    let head = String::from_utf8_lossy(&data[..end]);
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

/// The body of the chunked `data` once its last chunk is there, else
/// none. The chunks are copied once, when all are there.
///
/// # Errors
/// When `data` is no chunked body.
fn dechunk(data: &[u8]) -> Result<Option<Vec<u8>>> {
    let bad = || Error::Tool("the voice server: bad chunk".into());
    let mut chunks = Vec::new();
    let mut at = 0;
    loop {
        let Some(eol) = find(&data[at..], b"\r\n") else {
            return Ok(None);
        };
        let size = std::str::from_utf8(&data[at..at + eol]).map_err(|_| bad())?;
        let size = size.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| bad())?;
        at += eol + 2;
        if size == 0 {
            return Ok(Some(chunks.concat()));
        }
        let end = at.checked_add(size).ok_or_else(bad)?;
        let Some(eol) = data.get(end..).and_then(|rest| rest.get(..2)) else {
            return Ok(None);
        };
        if eol != b"\r\n" {
            return Err(bad());
        }
        chunks.push(&data[at..end]);
        at = end + 2;
    }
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
    let mut at = 12;
    let mut bytes_per_second = None;
    while let Some(head) = wav.get(at..at + 8) {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let size = usize::try_from(size).map_err(|_| bad())?;
        let body = &wav[at + 8..];
        match &head[..4] {
            b"fmt " => {
                bytes_per_second = body
                    .get(8..12)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .filter(|rate| *rate > 0);
            }
            b"data" => {
                let rate = bytes_per_second.ok_or_else(bad)?;
                // A server that streams may leave the size unset
                let size = size.min(body.len());
                return Ok(u64::try_from(size).map_err(|_| bad())? * 1000 / u64::from(rate));
            }
            _ => {}
        }
        at = at
            .saturating_add(8)
            .saturating_add(size)
            .saturating_add(size % 2);
    }
    Err(bad())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        transcript(json, true).expect("read").text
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
        let heard = transcript(json, true).expect("read");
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
        let heard = transcript(json, true).expect("read");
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
        let words = spoken(json).expect("read");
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
        let spans: Vec<_> = spoken(&json)
            .expect("read")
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
            assert_eq!(err.to_string(), format!("the voice server: {why}"));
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
