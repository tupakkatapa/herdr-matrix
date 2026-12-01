//! Voice messages: whisper.cpp hears them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::process::{Ran, run_timed};
use crate::{Error, Result};

pub const TOOL_TIMEOUT: Duration = Duration::from_mins(2);

/// The programs that hear, by name on `PATH` unless set.
pub struct Bins {
    pub ffmpeg: PathBuf,
    pub whisper: PathBuf,
    /// How long each may take
    pub timeout: Duration,
    /// The GPU that whisper-cli uses, by its number; None leaves the
    /// choice to whisper-cli
    pub gpu: Option<u32>,
}

impl Default for Bins {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".into(),
            whisper: "whisper-cli".into(),
            timeout: TOOL_TIMEOUT,
            gpu: None,
        }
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
    let ran = run_timed(program, args, timeout)?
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
/// A silence that starts this near, in ms, to the start of a recording, or
/// ends this near to its end, is cut and is no pause
const EDGE: u64 = 100;
/// The bytes of 1 ms of 16 kHz mono 16-bit wav
const BYTES_PER_MS: u64 = 32;
/// The most characters of the vocabulary that whisper gets. whisper keeps
/// 224 tokens of its prompt and drops the first ones beyond; 600
/// characters stay below that also for names that split into many tokens.
pub const HINT_MAX: usize = 600;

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
/// each to a file of its own in `pieces`.
fn cut(
    bins: &Bins,
    audio: &Path,
    wav: &str,
    parts: &[(u64, u64)],
    length: u64,
    pieces: &mut Vec<PathBuf>,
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
    run_tool(&bins.ffmpeg, &args, bins.timeout).map(drop)
}

/// ms as seconds for ffmpeg.
fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// What is said in a recording, by whisper.cpp in `language`, with the
/// words of `hint` as its prompt. A pause shows as `…`; silence at the
/// start and end is cut.
///
/// With a GPU set, a run of whisper-cli that fails runs again on the CPU.
///
/// # Errors
/// When ffmpeg or whisper-cli fails.
pub fn whisper(
    bins: &Bins,
    audio: &Path,
    model: &str,
    language: &str,
    hint: &str,
) -> Result<String> {
    let wav = suffixed(audio, ".wav");
    let mut pieces = Vec::new();
    let heard = hear(bins, audio, &wav, model, language, hint, &mut pieces);
    for file in std::iter::once(&wav).chain(&pieces) {
        if file.exists() {
            fs::remove_file(file)?;
        }
    }
    heard
}

/// [`whisper`] by way of `wav`, with each stretch of speech it cuts in
/// `pieces`.
fn hear(
    bins: &Bins,
    audio: &Path,
    wav: &Path,
    model: &str,
    language: &str,
    hint: &str,
    pieces: &mut Vec<PathBuf>,
) -> Result<String> {
    let wav_arg = wav.to_string_lossy().into_owned();
    let filter = format!("silencedetect=noise={NOISE}:d={PAUSE},ametadata=mode=print:file=-");
    let ran = run_tool(
        &bins.ffmpeg,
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
        bins.timeout,
    )?;
    let length = fs::metadata(wav)?.len() / BYTES_PER_MS;
    let parts = stretches(&silences(&ran.stdout), length);
    let inputs = if parts == [(0, length)] {
        vec![wav]
    } else {
        cut(bins, audio, &wav_arg, &parts, length, pieces)?;
        pieces.iter().map(PathBuf::as_path).collect()
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .to_string();
    let deadline = Instant::now() + bins.timeout;
    let mut said = Vec::new();
    for input in &inputs {
        let input = input.to_string_lossy();
        let mut args = vec![
            "-m", model, "-f", &input, "-l", language, "-nt", "-t", &threads,
        ];
        if !hint.is_empty() {
            args.extend(["--prompt", hint]);
        }
        let left = || deadline.saturating_duration_since(Instant::now());
        let device = bins.gpu.map(|gpu| gpu.to_string());
        let ran = match &device {
            None => run_tool(&bins.whisper, &args, left())?,
            Some(device) => {
                let on_gpu = [&args[..], &["-dev", device]].concat();
                match run_tool(&bins.whisper, &on_gpu, left()) {
                    Ok(ran) => ran,
                    // A GPU that is absent, full or broken must not lose
                    // the recording
                    Err(err) => {
                        eprintln!("error: {err}; the CPU hears it");
                        run_tool(&bins.whisper, &[&args[..], &["-ng"]].concat(), left())?
                    }
                }
            }
        };
        let heard = ran.stdout.replace("[BLANK_AUDIO]", "");
        let heard = heard.split_whitespace().collect::<Vec<_>>().join(" ");
        if !heard.is_empty() {
            said.push(heard);
        }
    }
    Ok(said.join(&format!(" {MARK} ")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn hint_skips_comments_blanks_and_control_characters() {
        let (hint, left) = hint("# names\nzorblat\n\n  Quindle  \r\nMira\u{7} Vale\n#Bob\n");
        assert_eq!((hint.as_str(), left), ("zorblat, Quindle, Mira Vale", 0));
        assert_eq!(super::hint(""), (String::new(), 0));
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
