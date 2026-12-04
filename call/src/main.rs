use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use futures_util::StreamExt as _;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use livekit::options::TrackPublishOptions;
use livekit::participant::ParticipantTrackPermission;
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use spot::{Spot, Spotter};

mod spot;

/// The rate of the published track
const PLAY_RATE: u32 = 48_000;
/// The audio the published track buffers ahead, in ms
const PLAY_QUEUE_MS: u32 = 100;
/// The rate the owner is heard at
const HEAR_RATE: u32 = 16_000;
const HEAR_SPEC: WavSpec = WavSpec {
    channels: 1,
    sample_rate: HEAR_RATE,
    bits_per_sample: 16,
    sample_format: SampleFormat::Int,
};

/// The step of the speech detector, in ms
const STEP_MS: u32 = 10;
/// Speech starts once the voiced steps outweigh the unvoiced ones by this
/// much, in ms; a shorter sound is no utterance
const START_MS: u32 = 300;
/// Silence that ends an utterance, in ms
const END_MS: u32 = 700;
/// The longest utterance, in ms; a longer one is cut
const MAX_MS: u32 = 60_000;
/// How far back from its limit a long utterance is cut, in ms
const CUT_MS: u32 = 1000;
/// What an utterance keeps before its start and after its end, in ms
const PRE_MS: u32 = 200;
const TAIL_MS: u32 = 200;
/// How far above the noise floor a step starts speech, and keeps it, in dB
const START_DB: f64 = 10.0;
const KEEP_DB: f64 = 6.0;
/// The lowest noise floor, in dB of full scale
const FLOOR_MIN_DB: f64 = -60.0;
/// How fast the noise floor rises, in dB a second; it falls at once
const FLOOR_RISE_DB: f64 = 1.0;

/// The notes of the cue that the agent works, rising: Hz and ms
const CUE_NOTES: [(u32, u32); 2] = [(660, 110), (880, 130)];
/// The notes of the tone that the voice cannot speak, falling and lower
const FAILED_NOTES: [(u32, u32); 2] = [(440, 150), (294, 220)];
/// The notes before a line of the bot: two short high blips
const NOTICE_NOTES: [(u32, u32); 2] = [(1175, 50), (1175, 50)];
/// The notes of the wake in keyword mode, rising and higher than the cue
const WAKE_NOTES: [(u32, u32); 2] = [(988, 90), (1319, 110)];
/// The note of the sleep: one, low and soft
const SLEEP_NOTES: [(u32, u32); 1] = [(247, 260)];
/// The note of a window that an answer opens: one, soft
const FOLLOW_NOTES: [(u32, u32); 1] = [(784, 140)];
/// The note of a step that is done: one, soft, between the sleep and the
/// follow-up, and longer than the follow-up
const DONE_NOTES: [(u32, u32); 1] = [(523, 220)];
/// The peak of the cue, of full scale
const CUE_PEAK: i64 = 4000;
/// The peak of the sleep, the follow-up and the done note, below the
/// failed tone
const SOFT_PEAK: i64 = 2000;
/// The fade at each end of a note, in ms
const CUE_FADE_MS: u32 = 10;
/// The share of its volume that a clip keeps while the owner speaks over
/// it, in percent
const DUCK_PERCENT: i32 = 25;
/// The owner's speech over a clip of the bot, in loud ms, after which the
/// bot stops when it is just over the gate; asleep, at any margin
const HUSH_MS: u32 = 600;
/// How far over the gate speech is clearly his, in dB: from there on, his
/// speech stops the bot after the `hush_ms` of the join line,
/// `HUSH_CLEAR_MS` unless it says, and its bounds; between the gate and
/// this margin, after a time on a straight line to `HUSH_MS`. Shorter
/// speech only ducks the bot
const CLEAR_DB: f64 = 10.0;
const HUSH_CLEAR_MS: u32 = 250;
const HUSH_CLEAR_MIN_MS: u32 = 100;
const HUSH_CLEAR_MAX_MS: u32 = 600;
/// How far above the level of what played in the last `ECHO_MS` a voiced
/// step counts toward `HUSH_MS`, in dB: the echo of the clip through his
/// speaker cannot be louder than the clip
const ECHO_MARGIN_DB: f64 = 10.0;
const ECHO_MS: u32 = 300;
/// The longest time from a step pushed to the track to its echo in the
/// owner's audio, in ms
const LAG_MAX_MS: u32 = 400;
/// How far below what plays its echo can be heard in the owner's audio,
/// in dB, unless the join line says, and the bounds of that
const ECHO_COUPLING_DB: f64 = -15.0;
const ECHO_COUPLING_MIN: f64 = -40.0;
const ECHO_COUPLING_MAX: f64 = 0.0;

/// The owner's audio that the helper keeps while it waits for the keyword,
/// in ms: enough for the keyword
const RING_MS: u32 = 2000;
/// How often the spotter starts afresh on the ring while asleep, in ms
const SPOT_FRESH_MS: u32 = 60_000;
/// How long after the last frame of the call played its echo may still be
/// in the owner's audio, in ms: the spotter hears nothing until then
const SPOT_TAIL_MS: u32 = 500;
/// The quiet after which the window closes, in ms, unless the join line
/// says, and the bounds of that
const FOLLOW_MS: u32 = 8000;
const FOLLOW_MIN_MS: u32 = 2000;
const FOLLOW_MAX_MS: u32 = 60_000;
/// How long the windows that one keyword opens stay open, together
const AWAKE_MAX: Duration = Duration::from_mins(2);
/// The score at which the spotter hears the keyword, from 0 to 1, unless
/// the join line says
const KEYWORD_THRESHOLD: f32 = 0.25;

/// What the helper hears of the owner: all he says, or only what follows
/// the keyword.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Open,
    Keyword,
}

#[derive(Deserialize)]
struct Join {
    url: String,
    token: String,
    /// The start of the identity of the owner in the room, `<user id>:`
    owner: String,
    /// Where the utterances go
    dir: PathBuf,
    /// How far below what plays its echo can be heard, in dB
    #[serde(default = "echo_coupling")]
    echo_coupling: f64,
    #[serde(default)]
    listen: Mode,
    /// The tokens of the keyword, as the model spells them
    #[serde(default)]
    keyword: Option<String>,
    /// The directory of the keyword model
    #[serde(default)]
    keyword_model: Option<PathBuf>,
    #[serde(default = "keyword_threshold")]
    keyword_threshold: f32,
    #[serde(default = "follow_ms")]
    follow_ms: u32,
    /// How long speech well over the gate takes to stop the bot, in ms
    #[serde(default = "hush_ms")]
    hush_ms: u32,
}

fn echo_coupling() -> f64 {
    ECHO_COUPLING_DB
}

fn keyword_threshold() -> f32 {
    KEYWORD_THRESHOLD
}

fn follow_ms() -> u32 {
    FOLLOW_MS
}

fn hush_ms() -> u32 {
    HUSH_CLEAR_MS
}

/// A tone the bot asks for, or the helper plays on its own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Working,
    Failed,
    Notice,
    Wake,
    Sleep,
    Follow,
    Done,
}

/// What the bot asks of the music.
#[derive(Debug, PartialEq)]
enum Music {
    /// Play this wav under the voice, in place of the music before
    Play(PathBuf),
    Pause,
    Resume,
    Stop,
}

/// A line of the bot after the join line.
#[derive(Debug, PartialEq)]
enum Command {
    Say(PathBuf),
    Cue(Tone),
    Music(Music),
    Hush,
    /// Hear all, or only after this keyword, tokens of the model
    Listen(Mode, Option<String>),
    /// Close the window now
    Sleep,
    /// Open the window, or keep it open, as after the keyword
    Follow,
    Quit,
    Other,
}

fn parse_command(line: &str) -> Command {
    let Ok(line) = serde_json::from_str::<Value>(line) else {
        return Command::Other;
    };
    let set = |key: &str| line.get(key) == Some(&Value::Bool(true));
    let text = |key: &str| line.get(key).and_then(Value::as_str);
    let keyword = || text("keyword").map(str::to_owned);
    if set("quit") {
        Command::Quit
    } else if set("hush") {
        Command::Hush
    } else if set("sleep") {
        Command::Sleep
    } else if set("follow") {
        Command::Follow
    } else if let Some(mode) = text("listen") {
        match mode {
            "open" => Command::Listen(Mode::Open, keyword()),
            "keyword" => Command::Listen(Mode::Keyword, keyword()),
            _ => Command::Other,
        }
    } else if let Some(path) = text("say") {
        Command::Say(path.into())
    } else if let Some(cue) = text("cue") {
        match cue {
            "working" => Command::Cue(Tone::Working),
            "failed" => Command::Cue(Tone::Failed),
            "notice" => Command::Cue(Tone::Notice),
            "done" => Command::Cue(Tone::Done),
            _ => Command::Other,
        }
    } else if let Some(music) = text("music") {
        match music {
            "pause" => Command::Music(Music::Pause),
            "resume" => Command::Music(Music::Resume),
            "stop" => Command::Music(Music::Stop),
            path if Path::new(path).is_absolute() => Command::Music(Music::Play(path.into())),
            _ => Command::Other,
        }
    } else {
        Command::Other
    }
}

/// A line of the helper to the bot.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Joined {
        room: String,
        identity: String,
        end_ms: u32,
        max_ms: u32,
    },
    Participants {
        count: usize,
        strangers: usize,
    },
    Participant {
        identity: String,
    },
    Rising,
    Fizzled,
    Speaking,
    Heard {
        path: PathBuf,
        ms: u32,
        end: u64,
        at: u64,
    },
    Lost,
    BargeIn,
    /// The owner spoke over the clips of the bot long enough to stop them:
    /// his voiced ms since he started to, the echo of the clips too
    Hushed {
        voiced: u32,
        /// How far below what plays its echo can be heard, the level that
        /// his speech passed, the level of the steps that passed it, and
        /// their margin over the gate, in dB; while ducked, the gate of what
        /// it played then
        coupling: f64,
        gate: f64,
        level: f64,
        margin: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        now: Option<f64>,
        /// When it stopped them, in ms since 1970
        at: u64,
    },
    /// In keyword mode, asleep, the owner spoke over what plays long
    /// enough to stop the clips and pause the music, as for `Hushed`:
    /// nothing of it is written, and no `heard` line follows
    Quieted {
        voiced: u32,
        coupling: f64,
        gate: f64,
        level: f64,
        at: u64,
    },
    Said {
        path: PathBuf,
    },
    Failed {
        path: PathBuf,
    },
    /// The music of this wav played to its end
    MusicEnded {
        path: PathBuf,
    },
    /// The music of this wav cannot play, or stopped: `stranger` while
    /// someone beside the owner is in the room
    MusicFailed {
        path: PathBuf,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
    },
    Error {
        message: String,
    },
    Reconnecting,
    Reconnected,
    /// The owner may hear the bot again
    Listening,
    /// The owner cannot hear the bot: each connection of his is lost
    NotListening,
    /// In keyword mode, the owner said the keyword: the window opened, at
    /// this time in ms since 1970
    Woke {
        at: u64,
    },
    /// The window closed: after `quiet`, at its `limit`, or as the `bot`
    /// said
    Slept {
        why: &'static str,
    },
    /// In keyword mode, the spotter cannot load: the helper hears nothing
    SpotterFailed {
        message: String,
    },
    /// The media server rates the connection of this participant of the
    /// owner anew: `excellent`, `good`, `poor` or `lost`
    Quality {
        participant: String,
        quality: String,
    },
    Left,
}

#[tokio::main]
async fn main() -> ExitCode {
    match Box::pin(run()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(&error);
            ExitCode::FAILURE
        }
    }
}

fn emit(event: &Event) {
    if let Ok(line) = serde_json::to_string(event) {
        println!("{line}");
    }
}

fn report(error: &anyhow::Error) {
    emit(&Event::Error {
        message: format!("{error:#}"),
    });
}

fn check_args(mut args: impl Iterator<Item = String>) -> Result<()> {
    if let Some(arg) = args.next() {
        bail!("unknown argument {arg}; herdr-matrix-call takes none");
    }
    Ok(())
}

/// The join line of the bot, which names an owner and a safe media server.
fn read_join(line: &str) -> Result<Join> {
    let join: Join = serde_json::from_str(line).context("join line")?;
    if join.owner.is_empty() {
        bail!("the join line names no owner");
    }
    if !safe_url(&join.url) {
        bail!(
            "the media server {} is not wss://, and not on this host",
            join.url
        );
    }
    if !(ECHO_COUPLING_MIN..=ECHO_COUPLING_MAX).contains(&join.echo_coupling) {
        bail!(
            "the echo coupling {} is not dB from {ECHO_COUPLING_MIN} to {ECHO_COUPLING_MAX}",
            join.echo_coupling
        );
    }
    if !(FOLLOW_MIN_MS..=FOLLOW_MAX_MS).contains(&join.follow_ms) {
        bail!(
            "the follow-up {} is not ms from {FOLLOW_MIN_MS} to {FOLLOW_MAX_MS}",
            join.follow_ms
        );
    }
    if !(HUSH_CLEAR_MIN_MS..=HUSH_CLEAR_MAX_MS).contains(&join.hush_ms) {
        bail!(
            "the hush {} is not ms from {HUSH_CLEAR_MIN_MS} to {HUSH_CLEAR_MAX_MS}",
            join.hush_ms
        );
    }
    if !(0.0..=1.0).contains(&join.keyword_threshold) {
        bail!(
            "the keyword threshold {} is not from 0 to 1",
            join.keyword_threshold
        );
    }
    Ok(join)
}

/// True for a `wss://` URL, or a `ws://` one to this host: the token goes
/// in clear text over plain WebSocket. A URL with a user is never safe:
/// what reads as its host may be the user.
fn safe_url(url: &str) -> bool {
    let (tls, rest) = match (url.strip_prefix("wss://"), url.strip_prefix("ws://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        (None, None) => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if tls {
        return true;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host),
    };
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The steps of the speech detector in `ms`.
fn steps(ms: u32) -> usize {
    usize::try_from(ms / STEP_MS).unwrap_or(usize::MAX)
}

/// Samples in `ms` at `rate`.
fn samples(ms: u32, rate: u32) -> usize {
    usize::try_from(u64::from(ms) * u64::from(rate) / 1000).unwrap_or(usize::MAX)
}

/// The ms of `n` samples at `rate`.
fn millis(n: usize, rate: u32) -> u32 {
    let ms = u64::try_from(n).unwrap_or(u64::MAX).saturating_mul(1000) / u64::from(rate);
    u32::try_from(ms).unwrap_or(u32::MAX)
}

/// `db` to a tenth of a dB.
fn tenths(db: f64) -> f64 {
    (db * 10.0).round() / 10.0
}

/// The level of `samples`, in dB of full scale.
fn level(samples: &[i16]) -> f64 {
    db(power(samples))
}

/// The mean power of `samples`.
fn power(samples: &[i16]) -> f64 {
    let sum: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
    sum / f64::from(u32::try_from(samples.len()).unwrap_or(u32::MAX).max(1))
}

/// A mean power in dB of full scale.
fn db(power: f64) -> f64 {
    10.0 * power.max(1.0).log10() - 20.0 * f64::from(i16::MAX).log10()
}

#[derive(Debug, PartialEq)]
enum Heard {
    /// A sound rose, which may become speech
    Rising,
    /// It fizzled out before it did
    Fizzled,
    /// Speech started
    Started,
    /// An utterance ended: its samples, and the silence since its last
    /// sound, in ms
    Utterance(Vec<i16>, u32),
}

#[derive(Debug, PartialEq)]
enum Phase {
    Silent,
    /// Voiced steps came, not yet enough for speech
    Rising,
    Speech,
}

/// The loud steps of the owner's speech: their ms, the sums of their power
/// and of their margin over the gate, and how far they took the hush, which
/// is due at 1.
#[derive(Clone, Copy, Debug, Default)]
struct Loud {
    ms: u32,
    power: f64,
    margin: f64,
    hush: f64,
}

impl Loud {
    fn add(&mut self, step: Self) {
        self.ms += step.ms;
        self.power += step.power;
        self.margin += step.margin;
        self.hush += step.hush;
    }

    /// What came since `before`.
    fn since(self, before: Self) -> Self {
        Self {
            ms: self.ms.saturating_sub(before.ms),
            power: self.power - before.power,
            margin: self.margin - before.margin,
            hush: self.hush - before.hush,
        }
    }

    /// True once the hush is due; a sum of steps can miss 1 by a rounding.
    fn hushes(self) -> bool {
        self.hush >= 1.0 - 1e-9
    }
}

/// Speech in the owner's audio at `HEAR_RATE`: an energy detector with
/// hysteresis over a noise floor that follows the quiet steps. A loud noise
/// counts as speech, and soft speech in noise is lost.
struct Detector {
    floor: Option<f64>,
    phase: Phase,
    /// The utterance so far, or the last `PRE_MS` while silent
    samples: Vec<i16>,
    /// While rising, how far the voiced steps outweigh the others, in ms;
    /// while speech, that and the voiced ms since
    voiced: u32,
    /// While speech, the silence since it was last voiced, in ms
    quiet: u32,
    /// The loud steps of the utterance
    loud: Loud,
    /// The level below which a step is not loud, in dB of full scale; while
    /// what plays is ducked, that of what it plays now too
    gate: f64,
    ducked_gate: Option<f64>,
    /// How long speech `CLEAR_DB` over the gate takes to stop the bot, in
    /// ms
    clear_ms: u32,
    /// While true, a step below `gate` starts no speech either
    gate_start: bool,
    /// A part of a step from the last push
    partial: Vec<i16>,
    /// The levels of the last steps, `CUT_MS` of them
    levels: VecDeque<f64>,
}

impl Detector {
    fn new() -> Self {
        Self {
            floor: None,
            phase: Phase::Silent,
            samples: Vec::new(),
            voiced: 0,
            quiet: 0,
            loud: Loud::default(),
            gate: f64::NEG_INFINITY,
            ducked_gate: None,
            clear_ms: HUSH_CLEAR_MS,
            gate_start: false,
            partial: Vec::new(),
            levels: VecDeque::new(),
        }
    }

    /// What `frame` brings, judged a step at a time.
    fn push(&mut self, frame: &[i16]) -> Vec<Heard> {
        let step = samples(STEP_MS, HEAR_RATE);
        self.partial.extend_from_slice(frame);
        let mut heard = Vec::new();
        while self.partial.len() >= step {
            let chunk: Vec<i16> = self.partial.drain(..step).collect();
            let Some(one) = self.step(&chunk) else {
                continue;
            };
            // An utterance that ends while speech goes on was too long
            let long = matches!(one, Heard::Utterance(..)) && self.phase == Phase::Speech;
            heard.push(one);
            if long {
                heard.push(Heard::Started);
            }
        }
        heard
    }

    /// Follows the noise floor of `frame` and keeps nothing of it: no
    /// speech starts while the helper waits for the keyword. The power of
    /// each step that is voiced and at `gate` or above; none for another.
    fn idle(&mut self, frame: &[i16], gate: f64) -> Vec<Option<f64>> {
        let step = samples(STEP_MS, HEAR_RATE);
        self.partial.extend_from_slice(frame);
        let mut steps = Vec::new();
        while self.partial.len() >= step {
            let chunk: Vec<i16> = self.partial.drain(..step).collect();
            let level = level(&chunk);
            let voiced = level - self.floor_at(level) >= KEEP_DB;
            steps.push((voiced && level >= gate).then(|| power(&chunk)));
        }
        steps
    }

    /// The noise floor before a step at `level`, which it then follows.
    fn floor_at(&mut self, level: f64) -> f64 {
        let floor = *self.floor.get_or_insert(level.max(FLOOR_MIN_DB));
        self.floor = Some(if level < floor {
            level.max(FLOOR_MIN_DB)
        } else {
            floor + FLOOR_RISE_DB * f64::from(STEP_MS) / 1000.0
        });
        floor
    }

    fn step(&mut self, chunk: &[i16]) -> Option<Heard> {
        let level = level(chunk);
        let over = level - self.floor_at(level);
        let starts = over >= START_DB && (!self.gate_start || level >= self.gate);
        self.samples.extend_from_slice(chunk);
        if self.levels.len() == steps(CUT_MS) {
            self.levels.pop_front();
        }
        self.levels.push_back(level);
        let loud = self.loud_step(level, power(chunk));
        match self.phase {
            Phase::Silent if starts => {
                self.phase = Phase::Rising;
                self.voiced = STEP_MS;
                self.loud = loud;
                return Some(Heard::Rising);
            }
            Phase::Silent => self.keep_pre(),
            Phase::Rising => {
                self.voiced = if starts {
                    self.loud.add(loud);
                    self.voiced + STEP_MS
                } else {
                    self.voiced.saturating_sub(STEP_MS)
                };
                if self.voiced == 0 {
                    self.phase = Phase::Silent;
                    self.keep_pre();
                    return Some(Heard::Fizzled);
                } else if self.voiced >= START_MS {
                    self.phase = Phase::Speech;
                    self.quiet = 0;
                    return Some(Heard::Started);
                }
            }
            Phase::Speech => {
                if over >= KEEP_DB {
                    self.quiet = 0;
                    self.voiced += STEP_MS;
                    self.loud.add(loud);
                } else {
                    self.quiet += STEP_MS;
                }
                if self.quiet >= END_MS {
                    return Some(self.cut());
                }
                if millis(self.samples.len(), HEAR_RATE) >= MAX_MS {
                    return Some(self.cut_long());
                }
            }
        }
        None
    }

    /// A step at `level`, of `power`, as it counts toward the hush, by its
    /// margin over the gate, or over the gate of what plays now when it is
    /// `CLEAR_DB` over that; nothing under the gate, which holds the echo
    /// of what played before the duck.
    fn loud_step(&self, level: f64, power: f64) -> Loud {
        let margin = match self.ducked_gate {
            Some(now) if level - now >= CLEAR_DB && level >= self.gate => level - now,
            _ => level - self.gate,
        };
        if margin.is_nan() || margin < 0.0 {
            return Loud::default();
        }
        let (near, clear) = (f64::from(HUSH_MS), f64::from(self.clear_ms));
        let takes = near - (near - clear) * margin.min(CLEAR_DB) / CLEAR_DB;
        Loud {
            ms: STEP_MS,
            power,
            margin,
            hush: f64::from(STEP_MS) / takes,
        }
    }

    fn keep_pre(&mut self) {
        let pre = samples(PRE_MS, HEAR_RATE);
        if self.samples.len() > pre {
            self.samples.drain(..self.samples.len() - pre);
        }
    }

    /// The utterance under way, as the audio ends; the detector starts
    /// afresh.
    fn end(&mut self) -> Option<Heard> {
        self.partial.clear();
        self.voiced = 0;
        self.loud = Loud::default();
        let heard = match self.phase {
            Phase::Speech => Some(self.cut()),
            Phase::Rising => Some(Heard::Fizzled),
            Phase::Silent => None,
        };
        self.phase = Phase::Silent;
        self.samples.clear();
        heard
    }

    /// The utterance, too long to go on, cut after the quietest step of its
    /// last `CUT_MS`, so no word is split; the rest starts the next one.
    fn cut_long(&mut self) -> Heard {
        let quietest = self
            .levels
            .iter()
            .rev()
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(b.1))
            .map_or(0, |(back, _)| back);
        let at = self
            .samples
            .len()
            .saturating_sub(quietest * samples(STEP_MS, HEAR_RATE));
        let rest = self.samples.split_off(at);
        self.levels.clear();
        self.quiet = 0;
        self.voiced = 0;
        self.loud = Loud::default();
        Heard::Utterance(std::mem::replace(&mut self.samples, rest), 0)
    }

    /// The utterance, with `TAIL_MS` of its closing silence.
    fn cut(&mut self) -> Heard {
        let tail = samples(self.quiet.saturating_sub(TAIL_MS), HEAR_RATE);
        self.samples
            .truncate(self.samples.len().saturating_sub(tail));
        self.phase = Phase::Silent;
        Heard::Utterance(std::mem::take(&mut self.samples), self.quiet)
    }
}

fn write_wav(path: &Path, samples: &[i16]) -> Result<()> {
    let mut wav = WavWriter::create(path, HEAR_SPEC)?;
    for &sample in samples {
        wav.write_sample(sample)?;
    }
    wav.finalize()?;
    Ok(())
}

/// A 16-bit PCM wav as mono at `PLAY_RATE`.
fn read_wav(path: &Path) -> Result<Vec<i16>> {
    let wav = WavReader::open(path).with_context(|| format!("open {}", path.display()))?;
    let spec = wav.spec();
    if spec.bits_per_sample != 16 || spec.sample_format != SampleFormat::Int {
        bail!("{} is not 16-bit PCM", path.display());
    }
    let all = wav
        .into_samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("read {}", path.display()))?;
    let channels = usize::from(spec.channels.max(1));
    // Music of 10 minutes is 58 MB: a wav as it plays is not copied
    let mono: Vec<i16> = if channels == 1 {
        all
    } else {
        all.chunks(channels)
            .map(|frame| {
                let sum: i32 = frame.iter().map(|&s| i32::from(s)).sum();
                let n = i32::try_from(frame.len()).unwrap_or(1);
                i16::try_from(sum / n).unwrap_or_default()
            })
            .collect()
    };
    if spec.sample_rate == PLAY_RATE {
        return Ok(mono);
    }
    Ok(resample(&mono, spec.sample_rate, PLAY_RATE))
}

/// `samples` at `from` Hz as `to` Hz, by straight lines between them.
fn resample(samples: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || from == 0 || samples.is_empty() {
        return samples.to_vec();
    }
    let (from, to) = (u64::from(from), u64::from(to));
    let n = u64::try_from(samples.len()).unwrap_or(u64::MAX) * to / from;
    (0..n).map(|i| sample_at(samples, from, to, i)).collect()
}

/// The sample `i` of `samples` at `from` Hz as `to` Hz, by a straight line
/// between the two samples around it; `samples` is not empty.
fn sample_at(samples: &[i16], from: u64, to: u64, i: u64) -> i16 {
    let at = i * from;
    let j = usize::try_from(at / to).unwrap_or(usize::MAX);
    let a = i64::from(samples[j.min(samples.len() - 1)]);
    let b = samples.get(j + 1).map_or(a, |&b| i64::from(b));
    let frac = i64::try_from(at % to).unwrap_or_default();
    let to = i64::try_from(to).unwrap_or(1);
    i16::try_from(a + (b - a) * frac / to).unwrap_or_default()
}

/// The data size in the header of a wav that the bot still writes
const GROWING: u32 = u32::MAX;
/// How long a wav that the bot still writes may not grow before it fails
const STALL: Duration = Duration::from_secs(10);

/// What a clip plays: its samples at `PLAY_RATE` so far, the wav that the
/// bot still writes, which adds the rest, and whether that wav failed.
struct Clip {
    samples: Vec<i16>,
    growing: Option<Growing>,
    failed: Arc<AtomicBool>,
}

impl From<Vec<i16>> for Clip {
    fn from(samples: Vec<i16>) -> Self {
        Self {
            samples,
            growing: None,
            failed: Arc::default(),
        }
    }
}

impl Clip {
    /// Adds what the bot wrote to the wav since the last look, once fewer
    /// than `n` samples are there; once the bot set its sizes and all of it
    /// is here, it grows no more. A wav that cannot be read, or that did
    /// not grow for `STALL`, ends there and fails.
    fn grow(&mut self, n: usize) {
        if self.samples.len() >= n {
            return;
        }
        let Some(growing) = self.growing.as_mut() else {
            return;
        };
        match growing.read(&mut self.samples) {
            Ok(true) => {}
            Ok(false) => self.growing = None,
            Err(error) => {
                report(&error);
                self.growing = None;
                self.failed.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// A 16-bit mono wav that the bot still writes: the file, its rate, the
/// bytes of audio read, those of a sample read in part, its samples at its
/// rate, and how many of them `PLAY_RATE` took.
struct Growing {
    file: std::fs::File,
    rate: u32,
    read: u64,
    part: Vec<u8>,
    samples: Vec<i16>,
    made: u64,
    /// When it last grew, and how long it may not
    grew: Instant,
    stall: Duration,
}

impl Growing {
    /// Adds the audio the bot wrote since the last look to `out`, at
    /// `PLAY_RATE`; false once all of it is there.
    fn read(&mut self, out: &mut Vec<i16>) -> Result<bool> {
        use std::io::Read as _;
        use std::os::unix::fs::FileExt as _;

        // The bot sets the sizes after the audio: the sizes first
        let mut size = [0; 4];
        self.file.read_exact_at(&mut size, 40)?;
        let size = u32::from_le_bytes(size);
        let mut bytes = Vec::new();
        (&self.file).read_to_end(&mut bytes)?;
        let grows = size == GROWING;
        let left = if grows {
            bytes.len()
        } else {
            usize::try_from(u64::from(size).saturating_sub(self.read)).unwrap_or(usize::MAX)
        };
        bytes.truncate(left);
        if !bytes.is_empty() {
            self.grew = Instant::now();
        } else if grows && self.grew.elapsed() >= self.stall {
            bail!(
                "the wav of the bot did not grow for {} s",
                self.stall.as_secs()
            );
        }
        self.read += bytes.len() as u64;
        self.part.extend(bytes);
        let whole = self.part.len() / 2 * 2;
        self.samples.extend(
            self.part
                .drain(..whole)
                .collect::<Vec<u8>>()
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]])),
        );
        if self.samples.is_empty() {
            return Ok(grows);
        }
        let (from, to) = (u64::from(self.rate), u64::from(PLAY_RATE));
        let len = self.samples.len() as u64;
        // Each sample needs the one after it, until the last
        let n = if grows {
            (len - 1) * to / from
        } else {
            len * to / from
        };
        out.extend((self.made..n).map(|i| sample_at(&self.samples, from, to, i)));
        self.made = self.made.max(n);
        Ok(grows)
    }
}

/// The clip of the wav `path`: one whose data size is `GROWING` grows as
/// the bot writes it, as a 16-bit mono wav with a header of 44 bytes.
fn open_clip(path: &Path) -> Result<Clip> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut head = [0; 44];
    let whole = file.read_exact(&mut head).is_err()
        || u32::from_le_bytes([head[40], head[41], head[42], head[43]]) != GROWING;
    if whole {
        return read_wav(path).map(Clip::from);
    }
    let le16 = |at: usize| u16::from_le_bytes([head[at], head[at + 1]]);
    let rate = u32::from_le_bytes([head[24], head[25], head[26], head[27]]);
    let mono = &head[..4] == b"RIFF"
        && &head[8..16] == b"WAVEfmt "
        && &head[36..40] == b"data"
        && (le16(20), le16(22), le16(34)) == (1, 1, 16);
    if !mono || rate == 0 {
        bail!("{} is not 16-bit mono PCM", path.display());
    }
    Ok(Clip {
        samples: Vec::new(),
        growing: Some(Growing {
            file,
            rate,
            read: 0,
            part: Vec::new(),
            samples: Vec::new(),
            made: 0,
            grew: Instant::now(),
            stall: STALL,
        }),
        failed: Arc::default(),
    })
}

/// The cue of `tone`: soft notes at `PLAY_RATE`.
fn cue(tone: Tone) -> Vec<i16> {
    let (notes, peak): (&[(u32, u32)], i64) = match tone {
        Tone::Working => (&CUE_NOTES, CUE_PEAK),
        Tone::Failed => (&FAILED_NOTES, CUE_PEAK),
        Tone::Notice => (&NOTICE_NOTES, CUE_PEAK),
        Tone::Wake => (&WAKE_NOTES, CUE_PEAK),
        Tone::Sleep => (&SLEEP_NOTES, SOFT_PEAK),
        Tone::Follow => (&FOLLOW_NOTES, SOFT_PEAK),
        Tone::Done => (&DONE_NOTES, SOFT_PEAK),
    };
    let rate = i64::from(PLAY_RATE);
    let fade = i64::try_from(samples(CUE_FADE_MS, PLAY_RATE)).unwrap_or(1);
    let mut out = Vec::new();
    for &(hz, ms) in notes {
        let n = i64::try_from(samples(ms, PLAY_RATE)).unwrap_or_default();
        let half = rate / 2;
        for i in 0..n {
            // Bhaskara's sine over each half period, in whole numbers
            let phase = i * i64::from(hz) % rate;
            let x = phase % half;
            let sine = 16 * x * (half - x) * peak / (5 * half * half - 4 * x * (half - x));
            let sine = if phase < half { sine } else { -sine };
            let envelope = i.min(n - 1 - i).min(fade);
            out.push(i16::try_from(sine * envelope / fade).unwrap_or_default());
        }
    }
    out
}

/// `sample` at `percent` of its volume.
fn scaled(sample: i16, percent: i32) -> i16 {
    i16::try_from(i32::from(sample) * percent / 100).unwrap_or(sample)
}

/// The music: the wav the bot gave, none for no music, and its samples
/// at `PLAY_RATE`; the next one to play; whether it is paused; and whether
/// the owner speaks, which ducks it.
#[derive(Default)]
struct Tape {
    path: Option<PathBuf>,
    samples: Vec<i16>,
    at: usize,
    paused: bool,
    under: bool,
}

/// The music under the clips: each clip mixes it in, and it plays alone
/// while no clip plays.
#[derive(Clone, Default)]
struct Bed(Arc<Mutex<Tape>>);

impl Bed {
    fn tape(&self) -> std::sync::MutexGuard<'_, Tape> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Plays `samples`, of the wav `path`, from their start, in place of
    /// the music before.
    fn load(&self, path: PathBuf, samples: Vec<i16>) {
        let mut tape = self.tape();
        (tape.path, tape.samples) = (Some(path), samples);
        (tape.at, tape.paused) = (0, false);
    }

    fn pause(&self, paused: bool) {
        self.tape().paused = paused;
    }

    /// Drops the music; the wav it was of.
    fn stop(&self) -> Option<PathBuf> {
        let mut tape = self.tape();
        tape.samples = Vec::new();
        tape.path.take()
    }

    /// Ducks the music while the owner speaks.
    fn duck(&self, under: bool) {
        self.tape().under = under;
    }

    /// True while there is music, paused or not.
    fn loaded(&self) -> bool {
        self.tape().path.is_some()
    }

    /// True while music plays: not paused, and not at its end.
    fn plays(&self) -> bool {
        let tape = self.tape();
        tape.path.is_some() && !tape.paused && tape.at < tape.samples.len()
    }

    /// The next `n` samples of the music, at `DUCK_PERCENT` of its volume
    /// under a clip or while the owner speaks; none while none plays.
    fn step(&self, n: usize, under_clip: bool) -> Option<Vec<i16>> {
        let mut tape = self.tape();
        if tape.path.is_none() || tape.paused || tape.at >= tape.samples.len() {
            return None;
        }
        let end = (tape.at + n).min(tape.samples.len());
        let percent = if under_clip || tape.under {
            DUCK_PERCENT
        } else {
            100
        };
        let step = tape.samples[tape.at..end]
            .iter()
            .map(|&s| scaled(s, percent))
            .collect();
        tape.at = end;
        Some(step)
    }

    /// The wav of the music once it played to its end: the music is over.
    fn ended(&self) -> Option<PathBuf> {
        let mut tape = self.tape();
        if tape.at < tape.samples.len() {
            return None;
        }
        tape.samples = Vec::new();
        tape.path.take()
    }
}

/// What a clip pushes to the track, a step of `STEP_MS` at a time: the
/// clip, at `DUCK_PERCENT` of its volume while `ducked`, with the music
/// under it; without a clip, the music alone, until it ends, pauses or
/// stops. Each step goes to `played`.
struct Steps {
    clip: Option<Clip>,
    at: usize,
    ducked: Arc<AtomicBool>,
    bed: Bed,
    played: Played,
}

impl Iterator for Steps {
    type Item = Vec<i16>;

    fn next(&mut self) -> Option<Vec<i16>> {
        let n = samples(STEP_MS, PLAY_RATE);
        let ducked = self.ducked.load(Ordering::Relaxed);
        let step = match &mut self.clip {
            None => self.bed.step(n, false)?,
            Some(clip) => {
                clip.grow(self.at + n);
                let end = (self.at + n).min(clip.samples.len());
                if end == self.at && clip.growing.is_none() {
                    return None;
                }
                let percent = if ducked { DUCK_PERCENT } else { 100 };
                // While the bot writes the wav slower than it plays: silence
                let mut step: Vec<i16> = if end == self.at {
                    vec![0; n]
                } else {
                    clip.samples[self.at..end]
                        .iter()
                        .map(|&s| scaled(s, percent))
                        .collect()
                };
                self.at = end;
                if let Some(music) = self.bed.step(step.len(), true) {
                    for (sample, under) in step.iter_mut().zip(music) {
                        *sample = sample.saturating_add(under);
                    }
                }
                step
            }
        };
        self.played.push(power(&step), ducked);
        Some(step)
    }
}

/// Where the clips play: the published track.
trait Sink: Clone + Send + 'static {
    /// Plays `steps` at `PLAY_RATE` to their end.
    fn play(&self, steps: Steps) -> impl Future<Output = Result<()>> + Send;
    /// Drops what it holds that did not play yet.
    fn clear(&self);
}

impl Sink for NativeAudioSource {
    async fn play(&self, steps: Steps) -> Result<()> {
        for data in steps {
            let frame = AudioFrame {
                data: data.as_slice().into(),
                sample_rate: PLAY_RATE,
                num_channels: 1,
                samples_per_channel: u32::try_from(data.len())?,
            };
            self.capture_frame(&frame).await?;
        }
        Ok(())
    }

    fn clear(&self) {
        self.clear_buffer();
    }
}

/// A clip that plays: its number, the path the bot gave, its task, and
/// whether it is the music alone.
struct Playing {
    clip: u64,
    path: Option<PathBuf>,
    task: JoinHandle<()>,
    music: bool,
}

/// The power of each step pushed to the track in the last `ECHO_MS` and
/// `LAG_MAX_MS`, at the volume it played at, with when, and whether it
/// played ducked.
#[derive(Clone, Default)]
struct Played(Arc<Mutex<VecDeque<(Instant, f64, bool)>>>);

impl Played {
    fn window() -> Duration {
        Duration::from_millis(u64::from(ECHO_MS + LAG_MAX_MS))
    }

    fn push(&self, power: f64, ducked: bool) {
        let now = Instant::now();
        let mut steps = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        steps.push_back((now, power, ducked));
        while steps
            .front()
            .is_some_and(|(at, ..)| now.duration_since(*at) > Self::window())
        {
            steps.pop_front();
        }
    }

    /// The loudest step in the window, in dB of full scale, at the volume
    /// it played at, or, when `ducked`, at the volume it plays at ducked;
    /// none without one.
    fn level(&self, ducked: bool) -> Option<f64> {
        let now = Instant::now();
        let steps = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let share = f64::from(DUCK_PERCENT) / 100.0;
        steps
            .iter()
            .filter(|(at, ..)| now.duration_since(*at) <= Self::window())
            .map(|&(_, power, was)| {
                if ducked && !was {
                    power * share * share
                } else {
                    power
                }
            })
            .reduce(f64::max)
            .map(db)
    }
}

/// What plays into the call: a queue of clips, each with the path the bot
/// gave or none for the cue, and the music under them.
struct Player<S> {
    sink: S,
    queue: VecDeque<(Option<PathBuf>, Clip)>,
    playing: Option<Playing>,
    /// What it pushed to the track lately
    played: Played,
    clips: u64,
    /// The number of each clip that ended, and whether it played whole
    done: mpsc::UnboundedSender<(u64, bool)>,
    /// True while what plays is ducked
    ducked: Arc<AtomicBool>,
    bed: Bed,
}

impl<S: Sink> Player<S> {
    /// A player into `sink`, and where the number of each clip that
    /// finished comes.
    fn new(sink: S) -> (Self, mpsc::UnboundedReceiver<(u64, bool)>) {
        let (done, finished) = mpsc::unbounded_channel();
        let player = Self {
            sink,
            queue: VecDeque::new(),
            playing: None,
            clips: 0,
            done,
            ducked: Arc::default(),
            played: Played::default(),
            bed: Bed::default(),
        };
        (player, finished)
    }

    /// True while a clip plays or waits; the music alone is none.
    fn busy(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| !p.music) || !self.queue.is_empty()
    }

    /// True while it has anything to play: a clip, a cue, or the music,
    /// not paused.
    fn plays(&self) -> bool {
        self.busy() || self.bed.plays()
    }

    /// True while a clip of the bot plays or waits.
    fn saying(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.path.is_some())
            || self.queue.iter().any(|(path, _)| path.is_some())
    }

    /// Queues a clip; the music alone makes way for it at once.
    fn add(&mut self, path: Option<PathBuf>, clip: impl Into<Clip>) {
        self.queue.push_back((path, clip.into()));
        self.make_way();
    }

    /// Plays the cue `samples` next, before what waits.
    fn add_now(&mut self, samples: Vec<i16>) {
        self.queue.push_front((None, samples.into()));
        self.make_way();
    }

    /// The music alone makes way for the queue at once.
    fn make_way(&mut self) {
        if self.playing.as_ref().is_some_and(|p| p.music)
            && let Some(playing) = self.playing.take()
        {
            playing.task.abort();
        }
        self.next();
    }

    /// Plays the next clip, else the music alone.
    fn next(&mut self) {
        if self.playing.is_some() {
            return;
        }
        let (path, clip) = match self.queue.pop_front() {
            Some((path, clip)) => (path, Some(clip)),
            None if self.bed.plays() => (None, None),
            None => return,
        };
        let music = clip.is_none();
        let failed = clip
            .as_ref()
            .map_or_else(Arc::default, |clip| Arc::clone(&clip.failed));
        let steps = Steps {
            clip,
            at: 0,
            ducked: Arc::clone(&self.ducked),
            bed: self.bed.clone(),
            played: self.played.clone(),
        };
        self.clips += 1;
        let (sink, done, clip) = (self.sink.clone(), self.done.clone(), self.clips);
        let task = tokio::spawn(async move {
            let played = sink.play(steps).await;
            if let Err(error) = &played {
                report(error);
            }
            let _ = done.send((clip, played.is_ok() && !failed.load(Ordering::Relaxed)));
        });
        self.playing = Some(Playing {
            clip,
            path,
            task,
            music,
        });
    }

    /// The loudest level that the echo of what it pushed to the track can
    /// reach in the owner's audio now, before the coupling, in dB of full
    /// scale; none when it pushed nothing lately.
    fn echo(&self) -> Option<f64> {
        self.played.level(false)
    }

    /// As `echo`, as if all of it played at the volume it plays at now,
    /// while ducked; none while not.
    fn echo_now(&self) -> Option<f64> {
        self.is_ducked().then(|| self.played.level(true)).flatten()
    }

    /// The clip `clip` ended, `played` whole or not: plays the next; for a
    /// clip of the bot, the line that says how it ended.
    fn finished(&mut self, (clip, played): (u64, bool)) -> Option<Event> {
        if self.playing.as_ref().is_none_or(|p| p.clip != clip) {
            return None;
        }
        let path = self.playing.take().and_then(|p| p.path);
        self.next();
        if !self.busy() {
            self.resume();
        }
        path.map(|path| {
            if played {
                Event::Said { path }
            } else {
                Event::Failed { path }
            }
        })
    }

    /// Stops the clip that plays and drops the queue; the music goes on.
    fn hush(&mut self) {
        if self.playing.as_ref().is_none_or(|p| !p.music) {
            if let Some(playing) = self.playing.take() {
                playing.task.abort();
            }
            self.queue.clear();
            self.sink.clear();
        }
        self.resume();
        self.next();
    }

    /// Lowers the volume of what plays and waits, until `resume`.
    fn duck(&self) {
        self.ducked.store(true, Ordering::Relaxed);
    }

    fn resume(&self) {
        self.ducked.store(false, Ordering::Relaxed);
    }

    fn is_ducked(&self) -> bool {
        self.ducked.load(Ordering::Relaxed)
    }

    /// Plays `samples`, of the wav `path`, as the music, in place of the
    /// music before.
    fn music(&mut self, path: PathBuf, samples: Vec<i16>) {
        self.bed.load(path, samples);
        self.next();
    }

    fn pause_music(&self) {
        self.bed.pause(true);
    }

    fn resume_music(&mut self) {
        self.bed.pause(false);
        self.next();
    }

    /// Drops the music; the wav it was of.
    fn stop_music(&self) -> Option<PathBuf> {
        self.bed.stop()
    }

    /// The line that the music played to its end, once.
    fn music_over(&self) -> Option<Event> {
        self.bed.ended().map(|path| Event::MusicEnded { path })
    }
}

/// While the window is open: when it opened, and when the owner last
/// spoke or a clip last played.
struct Window {
    opened: Instant,
    active: Instant,
}

/// In keyword mode, what hears the keyword: the spotter, none when it
/// cannot, which hears nothing; the last `RING_MS` of the owner's audio,
/// in memory only; and the window, none while asleep.
#[derive(Default)]
struct Wake {
    spot: Option<Box<dyn Spot>>,
    ring: VecDeque<i16>,
    window: Option<Window>,
    /// The time the windows were open since the last keyword, before this
    /// one: together they last `AWAKE_MAX` at most
    spent: Duration,
    /// The samples the spotter heard since it last started afresh
    heard: usize,
    /// When what the call last played left the track's buffer, until its
    /// echo passed
    played: Option<Instant>,
    /// While the call plays, the owner's loud ms over it, the sum of the
    /// power of those steps, and the ms since the last of them
    over: (u32, f64, u32),
}

impl Wake {
    /// The time of the windows since the last keyword, this one to `now`
    /// too.
    fn open_for(&self, now: Instant) -> Duration {
        self.spent
            + self
                .window
                .as_ref()
                .map_or(Duration::ZERO, |w| now.duration_since(w.opened))
    }
}

/// The spotter of `keyword` with the model in `model`, at `threshold`;
/// none without either, or when it cannot load, which goes to the bot.
fn spotter(model: Option<&Path>, keyword: Option<&str>, threshold: f32) -> Option<Box<dyn Spot>> {
    let (model, keyword) = (model?, keyword?);
    match Spotter::new(model, keyword, threshold) {
        Ok(spotter) => Some(Box::new(spotter)),
        Err(error) => {
            emit(&Event::SpotterFailed {
                message: format!("{:#}", error.context("the keyword spotter")),
            });
            None
        }
    }
}

/// The owner's audio, the detector, and the utterances written so far.
struct Ear {
    owner: String,
    dir: PathBuf,
    stream: Option<NativeAudioStream>,
    detector: Detector,
    written: u64,
    /// The participants in the room who are not the owner
    strangers: usize,
    /// While the owner speaks over a clip of the bot, the voiced ms and
    /// the loud steps of his utterance when he started to
    over: Option<(u32, Loud)>,
    /// How far below what plays its echo can be heard, in dB
    coupling: f64,
    /// Whether the owner may hear the bot, as the last line said
    listening: bool,
    /// The last connection quality of each participant of the owner
    qualities: HashMap<String, ConnectionQuality>,
    /// In keyword mode, what hears the keyword; none in open mode
    wake: Option<Wake>,
    /// The keyword model, the threshold of its spotter, and the quiet that
    /// closes the window
    model: Option<PathBuf>,
    threshold: f32,
    follow: Duration,
}

impl Ear {
    /// The ear of the call that `join` names, which starts asleep in
    /// keyword mode.
    fn new(join: Join) -> Self {
        let spot = || {
            spotter(
                join.keyword_model.as_deref(),
                join.keyword.as_deref(),
                join.keyword_threshold,
            )
        };
        let wake = (join.listen == Mode::Keyword).then(|| Wake {
            spot: spot(),
            ..Wake::default()
        });
        Self {
            owner: join.owner,
            dir: join.dir,
            stream: None,
            detector: Detector {
                clear_ms: join.hush_ms,
                ..Detector::new()
            },
            written: 0,
            strangers: 0,
            over: None,
            coupling: join.echo_coupling,
            listening: true,
            qualities: HashMap::new(),
            wake,
            model: join.keyword_model,
            threshold: join.keyword_threshold,
            follow: Duration::from_millis(join.follow_ms.into()),
        }
    }

    /// Hears all the owner says in `Mode::Open`; else only what follows
    /// `keyword`, tokens of the model, and starts asleep. In keyword mode,
    /// what it heard under way ends; the lines of that.
    fn set_mode<S: Sink>(
        &mut self,
        mode: Mode,
        keyword: Option<&str>,
        player: &Player<S>,
    ) -> Vec<Event> {
        if mode == Mode::Open {
            self.wake = None;
            return Vec::new();
        }
        let spot = spotter(self.model.as_deref(), keyword, self.threshold);
        if let Some(wake) = &mut self.wake {
            wake.spot = spot;
            return Vec::new();
        }
        let ended = self.end(player).into_iter().collect();
        self.wake = Some(Wake {
            spot,
            ..Wake::default()
        });
        ended
    }

    /// While asleep, the spotter hears `frame`, at `now`, which only the
    /// ring keeps: the owner's audio from the start of the keyword once he
    /// said it, and its echo gate passed. Every `SPOT_FRESH_MS` the spotter
    /// starts afresh on the ring, so what it keeps stays bounded. For
    /// `SPOT_TAIL_MS` after the last frame of the call played, which is
    /// `PLAY_QUEUE_MS` after the player had it, neither hears anything, and
    /// then both start afresh: the bot cannot wake the call. None while
    /// awake.
    fn asleep<S: Sink>(
        &mut self,
        frame: &[i16],
        player: &Player<S>,
        now: Instant,
    ) -> Option<Vec<i16>> {
        let wake = self.wake.as_mut().filter(|w| w.window.is_none())?;
        wake.over = (0, 0.0, 0);
        if let Some(played) = wake.played {
            if now < played + Duration::from_millis(SPOT_TAIL_MS.into()) {
                return None;
            }
            wake.played = None;
            wake.ring.clear();
            wake.heard = 0;
            if let Some(spot) = &mut wake.spot {
                spot.reset();
            }
        }
        wake.ring.extend(frame);
        let keep = samples(RING_MS, HEAR_RATE);
        if wake.ring.len() > keep {
            wake.ring.drain(..wake.ring.len() - keep);
        }
        let spot = wake.spot.as_mut()?;
        wake.heard += frame.len();
        let back = if wake.heard >= samples(SPOT_FRESH_MS, HEAR_RATE) {
            spot.reset();
            wake.heard = wake.ring.len();
            spot.push(wake.ring.make_contiguous())
        } else {
            spot.push(frame)
        }?;
        let from = wake.ring.len().saturating_sub(back);
        let keyword: Vec<i16> = wake.ring.range(from..).copied().collect();
        // What plays has no keyword to tell its echo from his voice by
        if player
            .echo()
            .is_some_and(|echo| level(&keyword) < echo + self.coupling + ECHO_MARGIN_DB)
        {
            return None;
        }
        wake.ring.clear();
        wake.spent = Duration::ZERO;
        Some(keyword)
    }

    /// The bot said an answer: the window opens with the soft follow-up
    /// note, or stays open, for the follow-up from `now`. The windows since
    /// the keyword share its `AWAKE_MAX`: once spent, only the keyword
    /// opens the window. Without a spotter it stays closed.
    fn follow<S: Sink>(&mut self, now: Instant, player: &mut Player<S>) {
        let Some(wake) = self.wake.as_mut().filter(|w| w.spot.is_some()) else {
            return;
        };
        if let Some(window) = &mut wake.window {
            window.active = now;
        } else if wake.spent < AWAKE_MAX {
            self.open(now);
            player.add_now(cue(Tone::Follow));
        }
    }

    /// Opens the window at `now`, as the keyword or the bot does.
    fn open(&mut self, now: Instant) {
        if let Some(wake) = &mut self.wake {
            if wake.window.is_none() {
                wake.ring.clear();
                self.detector.partial.clear();
            }
            wake.window = Some(Window {
                opened: now,
                active: now,
            });
        }
    }

    /// Closes the window at `now`, for `why`: what the owner said under way
    /// ends, unwritten when the bot closes it, and the sleep plays. The
    /// lines of that.
    fn sleep<S: Sink>(
        &mut self,
        why: &'static str,
        player: &mut Player<S>,
        now: Instant,
    ) -> Vec<Event> {
        if self.wake.as_ref().is_none_or(|w| w.window.is_none()) {
            return Vec::new();
        }
        let ended = if why == "bot" {
            self.lose(player)
        } else {
            self.end(player)
        };
        let mut events: Vec<Event> = ended.into_iter().collect();
        if let Some(wake) = &mut self.wake {
            wake.spent = wake.open_for(now);
            wake.window = None;
            wake.heard = 0;
            if let Some(spot) = &mut wake.spot {
                spot.reset();
            }
        }
        player.add(None, cue(Tone::Sleep));
        events.push(Event::Slept { why });
        events
    }

    /// At `now`, the window closes after the follow-up of quiet: no speech
    /// of the owner and no clip; or once the windows since the keyword
    /// lasted `AWAKE_MAX`. The lines of that.
    fn watch<S: Sink>(&mut self, player: &mut Player<S>, now: Instant) -> Vec<Event> {
        let speaks = self.detector.phase != Phase::Silent;
        let Some(wake) = self.wake.as_mut().filter(|w| w.window.is_some()) else {
            return Vec::new();
        };
        let open_for = wake.open_for(now);
        let Some(window) = wake.window.as_mut() else {
            return Vec::new();
        };
        if speaks || player.busy() {
            window.active = now;
        }
        if now.duration_since(window.active) >= self.follow {
            self.sleep("quiet", player, now)
        } else if open_for >= AWAKE_MAX {
            self.sleep("limit", player, now)
        } else {
            Vec::new()
        }
    }

    fn owner_identity(&self, identity: &str) -> bool {
        identity.starts_with(&self.owner)
    }

    fn owns(&self, participant: &RemoteParticipant) -> bool {
        self.owner_identity(participant.identity().as_str())
    }

    /// Whether the owner may hear the bot, from the connection quality of
    /// each participant, by identity: not while each of his is lost. The
    /// line that says so when that changed; none without a participant of
    /// his.
    fn listen<'a>(
        &mut self,
        ratings: impl IntoIterator<Item = (&'a str, ConnectionQuality)>,
    ) -> Option<Event> {
        let mut qualities = ratings
            .into_iter()
            .filter(|(identity, _)| self.owner_identity(identity))
            .map(|(_, quality)| quality)
            .peekable();
        qualities.peek()?;
        let listening = qualities.any(|quality| quality != ConnectionQuality::Lost);
        if listening == self.listening {
            return None;
        }
        self.listening = listening;
        Some(if listening {
            Event::Listening
        } else {
            Event::NotListening
        })
    }

    /// The line of `quality`, the connection quality of the participant
    /// `identity`, when he is the owner and it changed.
    fn rate(&mut self, identity: &str, quality: ConnectionQuality) -> Option<Event> {
        if !self.owner_identity(identity)
            || self.qualities.insert(identity.to_owned(), quality) == Some(quality)
        {
            return None;
        }
        Some(Event::Quality {
            participant: identity.to_owned(),
            quality: format!("{quality:?}").to_lowercase(),
        })
    }

    /// Forgets the quality of each participant whose identity is not one of
    /// `identities`, those in the room.
    fn present<'a>(&mut self, identities: impl IntoIterator<Item = &'a str>) {
        let identities: Vec<&str> = identities.into_iter().collect();
        self.qualities
            .retain(|identity, _| identities.contains(&identity.as_str()));
    }

    /// Subscribes to `publication` when it is audio of the owner.
    fn offer(&self, participant: &RemoteParticipant, publication: &RemoteTrackPublication) {
        if self.owns(participant) && publication.kind() == TrackKind::Audio {
            publication.set_subscribed(true);
        }
    }

    /// Hears `frame`: an utterance goes to a file of its own; speech that
    /// starts while a clip of the bot plays or waits ducks it until the
    /// utterance ends, or hushes it once it is longer than `HUSH_MS`, and
    /// stops the cue alone. Speech ducks the music until it ends. While
    /// there is music, only a step above the echo gate starts speech. In
    /// keyword mode, while asleep, only the spotter hears it, and nothing
    /// goes to the bot; the keyword opens the window with the wake. While
    /// asleep and the call plays, the spotter hears nothing, and speech
    /// above the echo gate longer than `HUSH_MS` quiets the call. The
    /// lines for the bot.
    fn hear<S: Sink>(&mut self, frame: &[i16], player: &mut Player<S>) -> Vec<Event> {
        self.hear_at(frame, player, Instant::now())
    }

    /// As `hear`, at `now`.
    fn hear_at<S: Sink>(
        &mut self,
        frame: &[i16],
        player: &mut Player<S>,
        now: Instant,
    ) -> Vec<Event> {
        if self.wake.as_ref().is_some_and(|w| w.window.is_none()) {
            let gate = player.echo().map_or(f64::NEG_INFINITY, |echo| {
                echo + self.coupling + ECHO_MARGIN_DB
            });
            let steps = self.detector.idle(frame, gate);
            if player.plays() {
                return self.quiet(&steps, gate, player, now).into_iter().collect();
            }
            let Some(heard) = self.asleep(frame, player, now) else {
                return Vec::new();
            };
            self.open(now);
            let mut events = vec![Event::Woke { at: unix_ms() }];
            events.extend(self.hear_all(&heard, player));
            player.add_now(cue(Tone::Wake));
            return events;
        }
        let mut events = self.hear_all(frame, player);
        events.extend(self.watch(player, now));
        events
    }

    /// Asleep, while the call plays at `now`: `steps`, the power of each
    /// step of the owner's audio at `gate` or above, count toward
    /// `HUSH_MS`, until `END_MS` without one. Past it, the clips stop and
    /// the music pauses: the line of that. Nothing of his audio is kept.
    fn quiet<S: Sink>(
        &mut self,
        steps: &[Option<f64>],
        gate: f64,
        player: &mut Player<S>,
        now: Instant,
    ) -> Option<Event> {
        let wake = self.wake.as_mut()?;
        wake.played = Some(now + Duration::from_millis(PLAY_QUEUE_MS.into()));
        let (loud, power, since) = &mut wake.over;
        for step in steps {
            if let Some(step) = step {
                (*loud, *power, *since) = (*loud + STEP_MS, *power + step, 0);
            } else {
                *since += STEP_MS;
                if *since >= END_MS {
                    (*loud, *power) = (0, 0.0);
                }
            }
        }
        if *loud <= HUSH_MS {
            return None;
        }
        let level = db(*power / f64::from(*loud / STEP_MS));
        let voiced = *loud;
        wake.over = (0, 0.0, 0);
        player.pause_music();
        player.hush();
        Some(Event::Quieted {
            voiced,
            coupling: self.coupling,
            gate: tenths(gate),
            level: tenths(level),
            at: unix_ms(),
        })
    }

    /// What `frame` brings while the helper hears all of it.
    fn hear_all<S: Sink>(&mut self, frame: &[i16], player: &mut Player<S>) -> Vec<Event> {
        let mut events = Vec::new();
        let gate = |echo: f64| echo + self.coupling + ECHO_MARGIN_DB;
        self.detector.gate = player.echo().map_or(f64::NEG_INFINITY, gate);
        self.detector.ducked_gate = player.echo_now().map(gate);
        // Music has no words to tell its echo from his speech by
        self.detector.gate_start = player.bed.loaded();
        for heard in self.detector.push(frame) {
            match heard {
                Heard::Rising => events.push(Event::Rising),
                Heard::Fizzled => events.push(Event::Fizzled),
                Heard::Started => {
                    player.bed.duck(true);
                    let saying = player.saying();
                    if saying {
                        player.duck();
                        self.over = Some((0, Loud::default()));
                    } else if player.busy() {
                        player.hush();
                    }
                    events.extend(started(saying));
                }
                Heard::Utterance(samples, quiet) => {
                    events.push(self.utterance(&samples, quiet, player));
                }
            }
        }
        if let Some((voiced, before)) = self.over
            && self.detector.loud.since(before).hushes()
        {
            self.over = None;
            if player.is_ducked() {
                player.hush();
                let voiced = self.detector.voiced.saturating_sub(voiced);
                let loud = self.detector.loud.since(before);
                let steps = f64::from((loud.ms / STEP_MS).max(1));
                events.push(Event::Hushed {
                    voiced,
                    coupling: self.coupling,
                    gate: tenths(self.detector.gate),
                    level: tenths(db(loud.power / steps)),
                    margin: tenths(loud.margin / steps),
                    now: self.detector.ducked_gate.map(tenths),
                    at: unix_ms(),
                });
            }
        }
        events
    }

    /// Plays `clip`, of the wav `path` of the bot; while the owner speaks,
    /// the bot spoke over him, and that is a barge-in: it plays ducked.
    /// While someone else is in the room, it plays nothing.
    fn say<S: Sink>(
        &mut self,
        path: PathBuf,
        clip: impl Into<Clip>,
        player: &mut Player<S>,
    ) -> Vec<Event> {
        if self.strangers > 0 {
            return vec![Event::Failed { path }];
        }
        let over = self.detector.phase == Phase::Speech && !player.is_ducked();
        if over {
            player.duck();
            self.over = Some((self.detector.voiced, self.detector.loud));
        }
        player.add(Some(path), clip);
        if over {
            vec![Event::BargeIn]
        } else {
            Vec::new()
        }
    }

    /// Plays `samples`, the wav `path` of the bot, as the music. While
    /// someone else is in the room, it plays nothing.
    fn music<S: Sink>(
        &self,
        path: PathBuf,
        samples: Vec<i16>,
        player: &mut Player<S>,
    ) -> Vec<Event> {
        if self.strangers > 0 {
            return vec![stranger(path)];
        }
        player.music(path, samples);
        Vec::new()
    }

    /// `strangers` are in the room beside the owner: while any is, nothing
    /// plays, and the music stops. The line that it stopped.
    fn strangers_in<S: Sink>(&mut self, strangers: usize, player: &mut Player<S>) -> Option<Event> {
        self.strangers = strangers;
        if strangers == 0 {
            return None;
        }
        let stopped = player.stop_music();
        player.hush();
        stopped.map(stranger)
    }

    /// The owner's audio ended: the utterance under way ends with it.
    fn end<S: Sink>(&mut self, player: &Player<S>) -> Option<Event> {
        match self.detector.end()? {
            Heard::Utterance(samples, quiet) => Some(self.utterance(&samples, quiet, player)),
            Heard::Fizzled => Some(Event::Fizzled),
            Heard::Rising | Heard::Started => None,
        }
    }

    /// The owner's speech under way, dropped unwritten: the line that the
    /// utterance is lost, or that the sound fizzled out.
    fn lose<S: Sink>(&mut self, player: &Player<S>) -> Option<Event> {
        match self.detector.end()? {
            Heard::Utterance(..) => {
                if self.over.take().is_some() {
                    player.resume();
                }
                player.bed.duck(false);
                Some(Event::Lost)
            }
            Heard::Fizzled => Some(Event::Fizzled),
            Heard::Rising | Heard::Started => None,
        }
    }

    /// Writes an utterance that ended `quiet` ms ago to a file of its own:
    /// the line that says so, or that it is lost. What it ducked plays at
    /// full volume again.
    fn utterance<S: Sink>(&mut self, samples: &[i16], quiet: u32, player: &Player<S>) -> Event {
        if self.over.take().is_some() {
            player.resume();
        }
        player.bed.duck(false);
        let end = unix_ms().saturating_sub(quiet.into());
        self.written += 1;
        let path = self.dir.join(format!("{}.wav", self.written));
        if let Err(error) = write_wav(&path, samples) {
            report(&error);
            return Event::Lost;
        }
        let ms = millis(samples.len(), HEAR_RATE);
        let at = unix_ms();
        Event::Heard { path, ms, end, at }
    }
}

/// The time of the system clock, in ms since 1970.
fn unix_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    u64::try_from(since.unwrap_or_default().as_millis()).unwrap_or(u64::MAX)
}

/// The lines that the start of the owner's speech gives, `saying` while
/// a clip of the bot plays: that he speaks, and that he spoke over it.
fn started(saying: bool) -> Vec<Event> {
    let mut events = vec![Event::Speaking];
    if saying {
        events.push(Event::BargeIn);
    }
    events
}

async fn run() -> Result<()> {
    check_args(std::env::args().skip(1))?;
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let line = stdin
        .next_line()
        .await?
        .context("stdin closed before the join line")?;
    let join = read_join(&line)?;

    let mut options = RoomOptions::default();
    options.auto_subscribe = false;
    let (room, mut events) = Room::connect(&join.url, &join.token, options)
        .await
        .context("join the room")?;
    emit(&Event::Joined {
        room: room.name(),
        identity: room.local_participant().identity().as_str().to_owned(),
        end_ms: END_MS,
        max_ms: MAX_MS,
    });
    let mut ear = Ear::new(join);
    permit(&room, &ear).await?;
    let (mut player, mut finished) = Player::new(publish(&room).await?);
    participants(&room, &mut ear, &mut player)
        .iter()
        .for_each(emit);
    // The window closes on time while no audio of the owner comes
    let mut ticks = tokio::time::interval(Duration::from_millis(250));

    loop {
        tokio::select! {
            _ = ticks.tick() => ear.watch(&mut player, Instant::now()).iter().for_each(emit),
            line = stdin.next_line() => {
                let command = line?.as_deref().map(parse_command);
                if !command.is_some_and(|command| obey(command, &mut ear, &mut player)) {
                    break;
                }
            }
            event = events.recv() => match event {
                None | Some(RoomEvent::Disconnected { .. }) => break,
                Some(RoomEvent::Reconnecting) => emit(&Event::Reconnecting),
                Some(RoomEvent::Reconnected) => emit(&Event::Reconnected),
                Some(RoomEvent::Connected { participants_with_tracks }) => {
                    for (participant, publications) in &participants_with_tracks {
                        for publication in publications {
                            ear.offer(participant, publication);
                        }
                    }
                }
                Some(RoomEvent::ParticipantConnected(_)) => {
                    permit(&room, &ear).await?;
                    participants(&room, &mut ear, &mut player).iter().for_each(emit);
                }
                Some(RoomEvent::ParticipantDisconnected(_)) => {
                    participants(&room, &mut ear, &mut player).iter().for_each(emit);
                }
                Some(RoomEvent::ConnectionQualityChanged { participant, quality }) => rated(&room, &mut ear, &participant, quality).iter().for_each(emit),
                Some(RoomEvent::TrackPublished { publication, participant }) => {
                    ear.offer(&participant, &publication);
                }
                Some(RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), participant, .. }) if ear.owns(&participant) => {
                    emit(&Event::Participant { identity: participant.identity().as_str().to_owned() });
                    let rate = i32::try_from(HEAR_RATE)?;
                    ear.end(&player).iter().for_each(emit);
                    ear.stream = Some(NativeAudioStream::new(track.rtc_track(), rate, 1));
                }
                Some(_) => {}
            },
            frame = next_frame(ear.stream.as_mut()), if ear.stream.is_some() => {
                let events = if let Some(frame) = frame {
                    ear.hear(&frame.data, &mut player)
                } else {
                    ear.stream = None;
                    ear.end(&player).into_iter().collect()
                };
                events.iter().for_each(emit);
            }
            Some(clip) = finished.recv() => if let Some(said) = player.finished(clip) {
                emit(&said);
            },
        }
        if let Some(over) = player.music_over() {
            emit(&over);
        }
    }

    player.stop_music();
    player.hush();
    room.close().await.context("leave the room")?;
    emit(&Event::Left);
    Ok(())
}

/// Acts on `command`, a line of the bot; false when it says to quit.
fn obey<S: Sink>(command: Command, ear: &mut Ear, player: &mut Player<S>) -> bool {
    match command {
        Command::Quit => return false,
        Command::Say(path) => match open_clip(&path) {
            Ok(clip) => ear.say(path, clip, player).iter().for_each(emit),
            Err(error) => {
                report(&error);
                emit(&Event::Failed { path });
            }
        },
        Command::Cue(tone) => player.add(None, cue(tone)),
        Command::Music(Music::Play(path)) => match read_wav(&path) {
            Ok(samples) => ear.music(path, samples, player).iter().for_each(emit),
            Err(error) => {
                report(&error);
                emit(&Event::MusicFailed { path, reason: None });
            }
        },
        Command::Music(Music::Pause) => player.pause_music(),
        Command::Music(Music::Resume) => player.resume_music(),
        Command::Music(Music::Stop) => {
            player.stop_music();
        }
        Command::Hush => player.hush(),
        Command::Listen(mode, keyword) => ear
            .set_mode(mode, keyword.as_deref(), player)
            .iter()
            .for_each(emit),
        Command::Sleep => ear
            .sleep("bot", player, Instant::now())
            .iter()
            .for_each(emit),
        Command::Follow => ear.follow(Instant::now(), player),
        Command::Other => {}
    }
    true
}

/// How many others are in `room`, and how many of them are not the owner;
/// then whether he may hear the bot, when that changed. While one is not
/// the owner, nothing plays, and the music stops.
fn participants<S: Sink>(room: &Room, ear: &mut Ear, player: &mut Player<S>) -> Vec<Event> {
    let identities: Vec<ParticipantIdentity> = room.remote_participants().into_keys().collect();
    let strangers = identities
        .iter()
        .filter(|identity| !ear.owner_identity(identity.as_str()))
        .count();
    let stopped = ear.strangers_in(strangers, player);
    ear.present(identities.iter().map(ParticipantIdentity::as_str));
    let count = Event::Participants {
        count: identities.len(),
        strangers,
    };
    std::iter::once(count)
        .chain(stopped)
        .chain(listen(room, ear))
        .collect()
}

/// The line that the music of `path` stopped: someone beside the owner is
/// in the room.
fn stranger(path: PathBuf) -> Event {
    Event::MusicFailed {
        path,
        reason: Some("stranger"),
    }
}

/// Whether the owner's participants in `room` may hear the bot: the line
/// that says so when that changed.
fn listen(room: &Room, ear: &mut Ear) -> Option<Event> {
    let ratings: Vec<(ParticipantIdentity, ConnectionQuality)> = room
        .remote_participants()
        .into_iter()
        .map(|(identity, participant)| (identity, participant.connection_quality()))
        .collect();
    ear.listen(ratings.iter().map(|(id, quality)| (id.as_str(), *quality)))
}

/// The media server rated the connection of `participant` in `room` as
/// `quality`: the line of a change for the owner, then whether he may
/// hear the bot, when that changed.
fn rated(
    room: &Room,
    ear: &mut Ear,
    participant: &Participant,
    quality: ConnectionQuality,
) -> Vec<Event> {
    let rate = ear.rate(participant.identity().as_str(), quality);
    rate.into_iter().chain(listen(room, ear)).collect()
}

/// Lets only the owner's participants in `room` receive the bot's track.
async fn permit(room: &Room, ear: &Ear) -> Result<()> {
    let permissions = room
        .remote_participants()
        .into_keys()
        .filter(|identity| ear.owner_identity(identity.as_str()))
        .map(|participant_identity| ParticipantTrackPermission {
            participant_identity,
            allow_all: true,
            allowed_track_sids: Vec::new(),
        })
        .collect();
    room.local_participant()
        .set_track_subscription_permissions(false, permissions)
        .await
        .context("let only the owner hear the bot")
}

async fn next_frame(stream: Option<&mut NativeAudioStream>) -> Option<AudioFrame<'static>> {
    stream?.next().await
}

async fn publish(room: &Room) -> Result<NativeAudioSource> {
    let source = NativeAudioSource::new(AudioSourceOptions::default(), PLAY_RATE, 1, PLAY_QUEUE_MS);
    let track =
        LocalAudioTrack::create_audio_track("voice", RtcAudioSource::Native(source.clone()));
    room.local_participant()
        .publish_track(
            LocalTrack::Audio(track),
            TrackPublishOptions {
                source: TrackSource::Microphone,
                ..TrackPublishOptions::default()
            },
        )
        .await
        .context("publish the audio track")?;
    Ok(source)
}

#[cfg(test)]
mod tests {

    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn media_server_in_clear_only_on_this_host() {
        for (url, ok) in [
            ("wss://sfu.example.org", true),
            ("wss://sfu.example.org:443/rtc?x=1", true),
            ("ws://localhost:7880", true),
            ("ws://127.0.0.1:7880/", true),
            ("ws://[::1]:7880", true),
            ("ws://sfu.example.org", false),
            ("ws://127.0.0.1.example.org", false),
            ("ws://localhost@evil.example", false),
            ("wss://user@sfu.example.org", false),
            ("https://sfu.example.org", false),
            ("wss://", false),
        ] {
            assert_eq!(safe_url(url), ok, "{url}");
        }
    }

    #[test]
    fn refuses_arguments() {
        let args = |list: &[&str]| check_args(list.iter().map(ToString::to_string));
        assert!(args(&[]).is_ok());
        assert!(args(&["--record", "x.wav"]).is_err());
    }

    /// The fixture of the protocol line `name`, which the bot's tests read
    /// too.
    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/helper/", $name, ".json")).trim_end()
        };
    }

    #[test]
    fn events_are_the_lines_the_bot_reads() {
        let events = [
            (
                fixture!("joined"),
                Event::Joined {
                    room: "!r1:example.org".into(),
                    identity: "@herdr:example.org:HERDRCALL".into(),
                    end_ms: END_MS,
                    max_ms: MAX_MS,
                },
            ),
            (
                fixture!("participants"),
                Event::Participants {
                    count: 1,
                    strangers: 0,
                },
            ),
            (
                fixture!("participant"),
                Event::Participant {
                    identity: "@alice:example.org:PHONE".into(),
                },
            ),
            (fixture!("rising"), Event::Rising),
            (fixture!("fizzled"), Event::Fizzled),
            (fixture!("speaking"), Event::Speaking),
            (
                fixture!("heard"),
                Event::Heard {
                    path: "/d/1.wav".into(),
                    ms: 1200,
                    end: 1_700_000_000_000,
                    at: 1_700_000_000_700,
                },
            ),
            (fixture!("lost"), Event::Lost),
            (fixture!("barge_in"), Event::BargeIn),
            (
                fixture!("hushed"),
                Event::Hushed {
                    voiced: 610,
                    coupling: -15.0,
                    gate: -17.0,
                    level: -12.0,
                    margin: 5.0,
                    now: Some(-29.0),
                    at: 1_700_000_000_000,
                },
            ),
            (
                fixture!("said"),
                Event::Said {
                    path: "/d/say-1.wav".into(),
                },
            ),
            (
                fixture!("failed"),
                Event::Failed {
                    path: "/d/say-1.wav".into(),
                },
            ),
            (
                fixture!("music_ended"),
                Event::MusicEnded {
                    path: "/d/music-1.wav".into(),
                },
            ),
            (
                fixture!("music_failed"),
                Event::MusicFailed {
                    path: "/d/music-1.wav".into(),
                    reason: None,
                },
            ),
            (
                fixture!("music_failed_stranger"),
                stranger("/d/music-1.wav".into()),
            ),
            (
                fixture!("error"),
                Event::Error {
                    message: "join the room: timed out".into(),
                },
            ),
            (fixture!("reconnecting"), Event::Reconnecting),
            (fixture!("reconnected"), Event::Reconnected),
            (fixture!("not_listening"), Event::NotListening),
            (fixture!("listening"), Event::Listening),
            (
                fixture!("quality"),
                Event::Quality {
                    participant: "@alice:example.org:PHONE".into(),
                    quality: "lost".into(),
                },
            ),
            (fixture!("left"), Event::Left),
        ];
        for (line, event) in events {
            assert_eq!(serde_json::to_string(&event).unwrap(), line);
        }
    }

    #[test]
    fn keyword_lines_are_the_lines_the_bot_reads() {
        let woke = Event::Woke {
            at: 1_700_000_000_000,
        };
        let slept = Event::Slept { why: "quiet" };
        let failed = Event::SpotterFailed {
            message: "the keyword spotter: the keyword has the token ▁XX, which the model does \
                      not know"
                .into(),
        };
        assert_eq!(serde_json::to_string(&woke).unwrap(), fixture!("woke"));
        assert_eq!(serde_json::to_string(&slept).unwrap(), fixture!("slept"));
        assert_eq!(
            serde_json::to_string(&failed).unwrap(),
            fixture!("spotter_failed")
        );
        let quieted = Event::Quieted {
            voiced: 610,
            coupling: -15.0,
            gate: -17.0,
            level: -12.0,
            at: 1_700_000_000_000,
        };
        assert_eq!(
            serde_json::to_string(&quieted).unwrap(),
            fixture!("quieted")
        );
    }

    #[test]
    fn hush_of_the_join_line_sets_the_time_at_a_clear_margin() {
        let join = fixture!("join").replace("\"hush_ms\":250", "\"hush_ms\":400");
        let ear = Ear::new(read_join(&join).unwrap());
        assert_eq!(ear.detector.clear_ms, 400);
    }

    #[test]
    fn join_line_of_the_bot_is_read() {
        let join = read_join(fixture!("join")).unwrap();
        let clear = fixture!("join").replace("wss://", "ws://");
        assert!(read_join(&clear).is_err());
        assert_eq!(
            (join.url, join.token, join.owner, join.dir),
            (
                "wss://sfu.example.org".into(),
                "J".into(),
                "@alice:example.org:".into(),
                PathBuf::from("/d")
            )
        );
        assert!((join.echo_coupling - -15.0).abs() < f64::EPSILON);
        assert_eq!(
            (join.listen, join.keyword.as_deref(), join.keyword_model),
            (
                Mode::Keyword,
                Some("▁HE Y ▁NO RA"),
                Some(PathBuf::from("/m"))
            )
        );
        assert!((join.keyword_threshold - 0.25).abs() < f32::EPSILON);
        assert_eq!(join.follow_ms, 8000);
        assert_eq!(join.hush_ms, 250);
        let bare = r#"{"url":"wss://s.example.org","token":"J","owner":"@a:e.org:","dir":"/d"}"#;
        let bare = read_join(bare).unwrap();
        assert!((bare.echo_coupling - ECHO_COUPLING_DB).abs() < f64::EPSILON);
        assert_eq!(
            (bare.listen, bare.keyword, bare.keyword_model),
            (Mode::Open, None, None)
        );
        assert!((bare.keyword_threshold - KEYWORD_THRESHOLD).abs() < f32::EPSILON);
        assert_eq!(bare.follow_ms, FOLLOW_MS);
        assert_eq!(bare.hush_ms, HUSH_CLEAR_MS);
        for (from, bad) in [
            ("250", "99"),
            ("250", "601"),
            ("-15.0", "5.0"),
            ("-15.0", "-41.0"),
            ("8000", "1999"),
            ("8000", "60001"),
            ("0.25", "1.5"),
        ] {
            let line = fixture!("join").replace(from, bad);
            assert!(read_join(&line).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn echo_coupling_of_the_join_line_sets_the_gate() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = Ear {
            coupling: -30.0,
            ..ear(&std::env::temp_dir())
        };
        hear(&mut ear, &vec![0; samples(200, HEAR_RATE)], &mut player);
        player.add(Some("/d/say-1.wav".into()), clip(8000));
        tokio::task::yield_now().await;
        // 16 dB below the clip: above the gate when its echo is 30 dB below
        let heard = hear(&mut ear, &tone(2000, 8000 / 6), &mut player);
        assert!(
            heard.iter().any(|e| matches!(e, Event::Hushed { .. })),
            "{heard:?}"
        );
    }

    #[test]
    fn reads_the_lines_of_the_bot() {
        for (line, want) in [
            (fixture!("say"), Command::Say("/d/say-1.wav".into())),
            (fixture!("cue"), Command::Cue(Tone::Working)),
            (fixture!("cue_failed"), Command::Cue(Tone::Failed)),
            (fixture!("cue_notice"), Command::Cue(Tone::Notice)),
            (fixture!("cue_done"), Command::Cue(Tone::Done)),
            (r#"{"cue":"other"}"#, Command::Other),
            (fixture!("hush"), Command::Hush),
            (
                fixture!("music"),
                Command::Music(Music::Play("/d/music-1.wav".into())),
            ),
            (fixture!("music_pause"), Command::Music(Music::Pause)),
            (fixture!("music_resume"), Command::Music(Music::Resume)),
            (fixture!("music_stop"), Command::Music(Music::Stop)),
            (
                fixture!("listen"),
                Command::Listen(Mode::Keyword, Some("▁HE Y ▁NO RA".into())),
            ),
            (fixture!("listen_open"), Command::Listen(Mode::Open, None)),
            (r#"{"listen":"other"}"#, Command::Other),
            (fixture!("sleep"), Command::Sleep),
            (r#"{"sleep":false}"#, Command::Other),
            (fixture!("follow"), Command::Follow),
            (r#"{"music":"music-1.wav"}"#, Command::Other),
            (r#"{"resume":true}"#, Command::Other),
            (r#"{"hush":false}"#, Command::Other),
            (fixture!("quit"), Command::Quit),
            (r#"{"quit":false}"#, Command::Other),
            ("not json", Command::Other),
        ] {
            assert_eq!(parse_command(line), want, "{line}");
        }
    }

    /// A steady tone of `ms` at `peak`.
    fn tone(ms: u32, peak: i16) -> Vec<i16> {
        (0..samples(ms, HEAR_RATE))
            .map(|i| if i % 32 < 16 { peak } else { -peak })
            .collect()
    }

    /// Noise of `ms` at about `peak`, the same each time.
    fn noise(ms: u32, peak: i16, seed: &mut u32) -> Vec<i16> {
        (0..samples(ms, HEAR_RATE))
            .map(|_| {
                *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let unit = i32::try_from(*seed >> 16).unwrap_or_default() % 2001 - 1000;
                i16::try_from(unit * i32::from(peak) / 1000).unwrap_or_default()
            })
            .collect()
    }

    /// What `audio` brings beside the sounds that rise and fizzle.
    fn feed(detector: &mut Detector, audio: &[i16]) -> Vec<Heard> {
        audio
            .chunks(160)
            .flat_map(|f| detector.push(f))
            .filter(|h| !matches!(h, Heard::Rising | Heard::Fizzled))
            .collect()
    }

    fn lengths(heard: &[Heard]) -> Vec<u32> {
        heard
            .iter()
            .filter_map(|h| match h {
                Heard::Utterance(s, _) => Some(millis(s.len(), HEAR_RATE)),
                Heard::Rising | Heard::Fizzled | Heard::Started => None,
            })
            .collect()
    }

    #[test]
    fn burst_between_silences_is_one_utterance() {
        let mut detector = Detector::new();
        let mut seed = 1;
        let mut audio = noise(1000, 30, &mut seed);
        audio.extend(tone(1500, 8000));
        audio.extend(noise(1000, 30, &mut seed));
        let heard = feed(&mut detector, &audio);
        assert_eq!(heard[0], Heard::Started);
        assert_eq!(heard.len(), 2);
        let ms = lengths(&heard)[0];
        assert!((1800..=1950).contains(&ms), "{ms}");
    }

    #[test]
    fn speech_starts_after_its_first_300_ms() {
        let mut detector = Detector::new();
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        audio.extend(tone(290, 8000));
        assert_eq!(feed(&mut detector, &audio), []);
        assert_eq!(feed(&mut detector, &tone(20, 8000)), [Heard::Started]);
    }

    #[test]
    fn each_utterance_starts_and_ends() {
        let mut detector = Detector::new();
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        for _ in 0..2 {
            audio.extend(tone(600, 8000));
            audio.extend(vec![0; samples(1000, HEAR_RATE)]);
        }
        let heard = feed(&mut detector, &audio);
        let started: Vec<bool> = heard.iter().map(|h| *h == Heard::Started).collect();
        assert_eq!(started, [true, false, true, false]);
        assert!(matches!(heard[1], Heard::Utterance(_, END_MS)));
    }

    #[test]
    fn start_of_speech_is_said_and_over_playback_is_a_barge_in() {
        assert_eq!(started(false), [Event::Speaking]);
        assert_eq!(started(true), [Event::Speaking, Event::BargeIn]);
    }

    #[test]
    fn sound_rises_at_once_and_fizzles_or_becomes_speech() {
        let mut detector = Detector::new();
        let all = |detector: &mut Detector, audio: &[i16]| -> Vec<Heard> {
            audio.chunks(160).flat_map(|f| detector.push(f)).collect()
        };
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        audio.extend(tone(10, 20_000));
        assert_eq!(all(&mut detector, &audio), [Heard::Rising]);
        let quiet = vec![0; samples(200, HEAR_RATE)];
        assert_eq!(all(&mut detector, &quiet), [Heard::Fizzled]);
        assert_eq!(
            all(&mut detector, &tone(300, 8000)),
            [Heard::Rising, Heard::Started]
        );
        assert_eq!(all(&mut detector, &tone(10, 8000)), []);
        let mut rising = Detector::new();
        all(&mut rising, &audio);
        assert_eq!(rising.end(), Some(Heard::Fizzled));
    }

    #[test]
    fn short_pause_keeps_one_utterance() {
        let mut detector = Detector::new();
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        for _ in 0..3 {
            audio.extend(tone(600, 8000));
            audio.extend(vec![0; samples(400, HEAR_RATE)]);
        }
        audio.extend(vec![0; samples(800, HEAR_RATE)]);
        assert_eq!(lengths(&feed(&mut detector, &audio)).len(), 1);
    }

    #[test]
    fn clicks_are_no_utterance() {
        let mut detector = Detector::new();
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        for _ in 0..20 {
            audio.extend(tone(40, 20_000));
            audio.extend(vec![0; samples(200, HEAR_RATE)]);
        }
        audio.extend(tone(250, 20_000));
        audio.extend(vec![0; samples(1000, HEAR_RATE)]);
        assert_eq!(feed(&mut detector, &audio), []);
    }

    #[test]
    fn rising_noise_floor_is_no_speech_and_speech_over_it_is() {
        let mut detector = Detector::new();
        let mut seed = 7;
        let mut audio = Vec::new();
        for step in 0..30 {
            audio.extend(noise(1000, 30 + step * 30, &mut seed));
        }
        assert_eq!(feed(&mut detector, &audio), []);
        let mut speech = tone(800, 15_000);
        speech.extend(noise(1000, 900, &mut seed));
        assert_eq!(lengths(&feed(&mut detector, &speech)).len(), 1);
    }

    #[test]
    fn long_speech_is_cut_at_its_limit() {
        let mut detector = Detector::new();
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        for _ in 0..140 {
            audio.extend(tone(450, 8000));
            audio.extend(vec![0; samples(50, HEAR_RATE)]);
        }
        audio.extend(vec![0; samples(1000, HEAR_RATE)]);
        let heard = feed(&mut detector, &audio);
        let ms = lengths(&heard)[0];
        assert!((MAX_MS - CUT_MS..MAX_MS).contains(&ms), "{ms}");
        let Heard::Utterance(first, 0) = &heard[1] else {
            panic!("{:?}", heard[1]);
        };
        let step = samples(STEP_MS, HEAR_RATE);
        assert!(first[first.len() - step..].iter().all(|&s| s == 0));
        assert_eq!(heard[2], Heard::Started);
        let rest = lengths(&heard)[1];
        assert!(rest > 10_000, "{rest}");
    }

    #[test]
    fn wav_is_written_and_read_back_at_the_play_rate() {
        let dir = std::env::temp_dir().join(format!("herdr-matrix-call-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("1.wav");
        let audio = tone(500, 8000);
        write_wav(&path, &audio).unwrap();
        let spec = WavReader::open(&path).unwrap().spec();
        assert_eq!(spec, HEAR_SPEC);
        let played = read_wav(&path).unwrap();
        assert_eq!(played.len(), audio.len() * 3);
        assert_eq!(played[..3], [8000; 3]);

        let stereo = WavSpec {
            channels: 2,
            sample_rate: 22_050,
            ..HEAR_SPEC
        };
        let mut wav = WavWriter::create(&path, stereo).unwrap();
        for _ in 0..22_050 {
            wav.write_sample(1000_i16).unwrap();
            wav.write_sample(3000_i16).unwrap();
        }
        wav.finalize().unwrap();
        let played = read_wav(&path).unwrap();
        assert_eq!(played.len(), 48_000);
        assert!(played.iter().all(|&s| s == 2000));

        let float = WavSpec {
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
            ..HEAR_SPEC
        };
        WavWriter::create(&path, float).unwrap().finalize().unwrap();
        assert!(read_wav(&path).is_err());
        assert!(read_wav(&dir.join("missing.wav")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A track that keeps the length of each clip it plays, and each
    /// sample it gets, at once; while `endless`, a clip never ends.
    #[derive(Clone, Default)]
    struct Track {
        played: Arc<Mutex<Vec<usize>>>,
        pushed: Arc<Mutex<Vec<i16>>>,
        cleared: Arc<Mutex<usize>>,
        endless: bool,
        /// A clip of this length fails
        fails: Option<usize>,
        /// Each step lets the other tasks run
        paced: bool,
    }

    impl Sink for Track {
        async fn play(&self, steps: Steps) -> Result<()> {
            let len = steps.clip.as_ref().map(|clip| clip.samples.len());
            for step in steps {
                self.pushed.lock().unwrap().extend(step);
                if self.paced {
                    tokio::task::yield_now().await;
                }
            }
            self.played.lock().unwrap().extend(len);
            if len.is_some() && self.fails == len {
                anyhow::bail!("the track is gone");
            }
            if self.endless {
                std::future::pending::<()>().await;
            }
            Ok(())
        }

        fn clear(&self) {
            *self.cleared.lock().unwrap() += 1;
        }
    }

    fn played(track: &Track) -> Vec<usize> {
        track.played.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn clips_play_in_order_and_each_of_the_bot_is_said() {
        let track = Track {
            fails: Some(4),
            ..Track::default()
        };
        let (mut player, mut finished) = Player::new(track.clone());
        player.add(Some("/d/say-1.wav".into()), vec![0; 1]);
        player.add(None, vec![0; 2]);
        player.add(Some("/d/say-2.wav".into()), vec![0; 3]);
        player.add(Some("/d/say-3.wav".into()), vec![0; 4]);
        let mut said = Vec::new();
        while player.busy() {
            let clip = finished.recv().await.unwrap();
            said.extend(player.finished(clip));
        }
        let path = |name: &str| Event::Said {
            path: Path::new("/d").join(name),
        };
        let failed = Event::Failed {
            path: "/d/say-3.wav".into(),
        };
        assert_eq!(said, [path("say-1.wav"), path("say-2.wav"), failed]);
        assert_eq!(played(&track), [1, 2, 3, 4]);
    }

    #[tokio::test]
    async fn hush_drops_the_clip_that_plays_and_the_queue() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, mut finished) = Player::new(track.clone());
        player.add(Some("/d/say-1.wav".into()), vec![0; 1]);
        player.add(Some("/d/say-2.wav".into()), vec![0; 2]);
        tokio::task::yield_now().await;
        player.hush();
        tokio::task::yield_now().await;
        assert!(!player.busy());
        assert_eq!(played(&track), [1]);
        assert_eq!(*track.cleared.lock().unwrap(), 1);
        assert!(finished.try_recv().is_err());
    }

    /// The header of a 16-bit mono wav at 24 kHz with `size` bytes of
    /// audio, as the bot writes it.
    fn head_of(size: u32) -> Vec<u8> {
        let mut head = b"RIFF".to_vec();
        head.extend(size.saturating_add(36).to_le_bytes());
        head.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        head.extend(24_000_u32.to_le_bytes());
        head.extend(48_000_u32.to_le_bytes());
        head.extend(b"\x02\0\x10\0data");
        head.extend(size.to_le_bytes());
        head
    }

    /// Adds `samples` to the wav that grows at `path`.
    fn append(path: &Path, samples: &[i16]) {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        file.write_all(&bytes).unwrap();
    }

    /// Sets the sizes of the wav at `path`, which holds `size` bytes of
    /// audio, as the bot does once the voice stops.
    fn close(path: &Path, size: u32) {
        use std::os::unix::fs::FileExt as _;
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.write_all_at(&head_of(size), 0).unwrap();
    }

    #[test]
    fn wav_that_grows_is_read_as_the_whole_wav_reads() {
        let dir = scratch("grows");
        let path = dir.join("say-1.wav");
        let audio: Vec<i16> = (0..2401)
            .map(|i| i16::try_from(i * 13 % 9000).unwrap())
            .collect();
        std::fs::write(&path, head_of(GROWING)).unwrap();
        let mut clip = open_clip(&path).unwrap();
        assert!(clip.growing.is_some());
        // Parts of samples as the voice writes them, and a sample cut in two
        let bytes: Vec<u8> = audio.iter().flat_map(|s| s.to_le_bytes()).collect();
        for part in bytes[..4001].chunks(1000) {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            std::io::Write::write_all(&mut file, part).unwrap();
            clip.grow(usize::MAX);
        }
        assert!(clip.growing.is_some());
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, &bytes[4001..]).unwrap();
        // What comes after the size it set is no audio
        std::io::Write::write_all(&mut file, &[9; 10]).unwrap();
        close(&path, 4802);
        clip.grow(usize::MAX);
        assert!(clip.growing.is_none());
        assert_eq!(clip.samples, resample(&audio, 24_000, PLAY_RATE));
        // A wav with its sizes is read whole
        let whole = open_clip(&path).unwrap();
        assert!(whole.growing.is_none());
        assert_eq!(whole.samples, read_wav(&path).unwrap());
        // The bot writes only 16-bit mono
        let mut stereo = head_of(GROWING);
        stereo[22] = 2;
        std::fs::write(&path, stereo).unwrap();
        assert!(open_clip(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn wav_that_grows_plays_as_the_bot_writes_it_and_is_said_once_its_sizes_are_set() {
        let dir = scratch("plays");
        let path = dir.join("say-1.wav");
        std::fs::write(&path, head_of(GROWING)).unwrap();
        append(&path, &[1000; 480]);
        let track = Track {
            paced: true,
            ..Track::default()
        };
        let (mut player, mut finished) = Player::new(track.clone());
        player.add(Some(path.clone()), open_clip(&path).unwrap());
        let sound = |track: &Track| {
            let pushed = track.pushed.lock().unwrap();
            pushed.iter().filter(|&&s| s != 0).count()
        };
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        // The first audio plays while the rest is not there
        assert_eq!(sound(&track), 958);
        assert!(player.busy());
        append(&path, &[1000; 2400]);
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(player.busy());
        close(&path, 5760);
        let clip = finished.recv().await.unwrap();
        assert_eq!(player.finished(clip), Some(Event::Said { path }));
        assert_eq!(sound(&track), 5760);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn wav_that_stops_growing_ends_and_fails() {
        let dir = scratch("stalls");
        let path = dir.join("say-1.wav");
        std::fs::write(&path, head_of(GROWING)).unwrap();
        append(&path, &[1000; 480]);
        let track = Track {
            paced: true,
            ..Track::default()
        };
        let (mut player, mut finished) = Player::new(track.clone());
        let mut clip = open_clip(&path).unwrap();
        if let Some(growing) = clip.growing.as_mut() {
            growing.stall = Duration::from_millis(50);
        }
        player.add(Some(path.clone()), clip);
        let clip = tokio::time::timeout(Duration::from_secs(5), finished.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(player.finished(clip), Some(Event::Failed { path }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn hush_stops_a_wav_that_grows() {
        let dir = scratch("hush");
        let path = dir.join("say-1.wav");
        std::fs::write(&path, head_of(GROWING)).unwrap();
        append(&path, &[1000; 480]);
        let track = Track {
            paced: true,
            ..Track::default()
        };
        let (mut player, mut finished) = Player::new(track.clone());
        player.add(Some(path.clone()), open_clip(&path).unwrap());
        player.add(Some("/d/say-2.wav".into()), vec![0; 2]);
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        player.hush();
        tokio::task::yield_now().await;
        assert!(!player.busy());
        assert!(finished.try_recv().is_err());
        assert_eq!(*track.cleared.lock().unwrap(), 1);
        let pushed = track.pushed.lock().unwrap().len();
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert_eq!(track.pushed.lock().unwrap().len(), pushed);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An ear of the owner that writes to `dir`.
    fn ear(dir: &Path) -> Ear {
        let join = serde_json::json!({
            "url": "wss://sfu.example.org",
            "token": "J",
            "owner": "@alice:example.org:",
            "dir": dir,
        });
        Ear::new(serde_json::from_value(join).unwrap())
    }

    #[test]
    fn owner_listens_until_each_connection_of_his_is_lost() {
        use ConnectionQuality::{Excellent, Good, Lost, Poor};
        let mut ear = ear(Path::new("/d"));
        let (phone, laptop) = (PHONE, "@alice:example.org:LAPTOP");
        let bob = "@bob:example.org:PHONE";
        assert_eq!(ear.listen([]), None);
        assert_eq!(ear.listen([(phone, Good)]), None);
        assert_eq!(ear.listen([(phone, Lost), (laptop, Poor)]), None);
        assert_eq!(ear.listen([(bob, Good)]), None);
        assert_eq!(
            ear.listen([(phone, Lost), (bob, Good)]),
            Some(Event::NotListening)
        );
        assert_eq!(ear.listen([(phone, Lost), (laptop, Lost)]), None);
        assert_eq!(ear.listen([]), None);
        assert_eq!(
            ear.listen([(phone, Excellent), (laptop, Lost)]),
            Some(Event::Listening)
        );
        assert_eq!(ear.listen([(phone, Good)]), None);
    }

    const PHONE: &str = "@alice:example.org:PHONE";

    /// The quality line of `quality` for the owner's phone.
    fn rated_line(quality: &str) -> Event {
        Event::Quality {
            participant: PHONE.into(),
            quality: quality.into(),
        }
    }

    #[test]
    fn each_change_of_the_quality_of_a_connection_of_the_owner_is_a_line() {
        use ConnectionQuality::{Good, Lost};
        let mut ear = ear(Path::new("/d"));
        assert_eq!(ear.rate(PHONE, Good), Some(rated_line("good")));
        assert_eq!(ear.rate(PHONE, Good), None);
        let laptop = "@alice:example.org:LAPTOP";
        assert_eq!(
            ear.rate(laptop, Good),
            Some(Event::Quality {
                participant: laptop.into(),
                quality: "good".into(),
            })
        );
        assert_eq!(ear.rate(PHONE, Lost), Some(rated_line("lost")));
        assert_eq!(ear.rate("@bob:example.org:PHONE", Lost), None);
    }

    #[test]
    fn device_that_left_and_comes_back_gets_its_quality_line_again() {
        use ConnectionQuality::Good;
        let mut ear = ear(Path::new("/d"));
        assert_eq!(ear.rate(PHONE, Good), Some(rated_line("good")));
        ear.present([PHONE]);
        assert_eq!(ear.rate(PHONE, Good), None);
        ear.present([]);
        assert_eq!(ear.rate(PHONE, Good), Some(rated_line("good")));
    }

    /// The lines that `audio` gives, in frames of 10 ms.
    fn hear<S: Sink>(ear: &mut Ear, audio: &[i16], player: &mut Player<S>) -> Vec<Event> {
        audio
            .chunks(160)
            .flat_map(|frame| ear.hear(frame, player))
            .collect()
    }

    #[tokio::test]
    async fn short_speech_over_a_clip_ducks_it_until_it_ends() {
        let dir = std::env::temp_dir().join(format!("herdr-matrix-ear-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        let mut ear = ear(&dir);
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(400, 8000));
        assert_eq!(
            hear(&mut ear, &speech, &mut player),
            [Event::Rising, Event::Speaking]
        );
        let heard = hear(&mut ear, &vec![0; samples(1000, HEAR_RATE)], &mut player);
        assert!(matches!(&heard[..], [Event::Heard { path, .. }] if path.is_file()));
        player.duck();
        player.add(Some("/d/say-1.wav".into()), clip(8000));
        tokio::task::yield_now().await;
        // 2 dB over the gate of what plays
        let short = tone(400, 1416);
        assert_eq!(
            hear(&mut ear, &short, &mut player),
            [Event::Rising, Event::Speaking, Event::BargeIn]
        );
        assert!(player.busy() && player.is_ducked());
        let heard = hear(&mut ear, &vec![0; samples(1000, HEAR_RATE)], &mut player);
        assert!(matches!(&heard[..], [Event::Heard { .. }]), "{heard:?}");
        assert!(player.busy() && !player.is_ducked());
        assert_eq!(*track.cleared.lock().unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn long_speech_over_a_clip_hushes_it() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        let mut ear = ear(&std::env::temp_dir());
        player.add(Some("/d/say-1.wav".into()), vec![0; 1]);
        player.add(Some("/d/say-2.wav".into()), vec![0; 2]);
        tokio::task::yield_now().await;
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(START_MS - STEP_MS, 8000));
        assert_eq!(hear(&mut ear, &speech, &mut player), [Event::Rising]);
        let heard = hear(&mut ear, &tone(100, 8000), &mut player);
        assert!(
            matches!(
                &heard[..],
                [Event::Speaking, Event::BargeIn, Event::Hushed { .. }]
            ),
            "{heard:?}"
        );
        assert!(!player.busy() && !player.is_ducked());
        assert_eq!(*track.cleared.lock().unwrap(), 1);
        assert_eq!(hear(&mut ear, &tone(500, 8000), &mut player), []);
    }

    /// A clip of the bot at `peak`, longer than any test hears.
    fn clip(peak: i16) -> Vec<i16> {
        resample(&tone(3000, peak), HEAR_RATE, PLAY_RATE)
    }

    /// The lines that the echo of what plays gives for `ms`: `peak` at
    /// full volume, a quarter of it while ducked.
    fn echo<S: Sink>(ear: &mut Ear, player: &mut Player<S>, peak: i16, ms: u32) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..ms / STEP_MS {
            let at = if player.is_ducked() { peak / 4 } else { peak };
            events.extend(hear(ear, &tone(STEP_MS, at), player));
        }
        events
    }

    #[tokio::test]
    async fn echo_at_its_coupling_does_not_hush_and_speech_over_it_does() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        hear(&mut ear, &vec![0; samples(200, HEAR_RATE)], &mut player);
        player.add(Some("/d/say-1.wav".into()), clip(8000));
        tokio::task::yield_now().await;
        // 20 dB below the clip
        let heard = echo(&mut ear, &mut player, 800, 2000);
        assert_eq!(heard, [Event::Rising, Event::Speaking, Event::BargeIn]);
        assert!(player.busy() && player.is_ducked());
        let heard = hear(&mut ear, &tone(1000, 8000), &mut player);
        assert!(matches!(&heard[..], [Event::Hushed { .. }]), "{heard:?}");
        assert!(!player.busy());
    }

    #[tokio::test]
    async fn speech_10_db_below_the_clip_hushes_it() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(400, 2530));
        assert_eq!(
            hear(&mut ear, &speech, &mut player),
            [Event::Rising, Event::Speaking]
        );
        // The clip comes while he speaks, and plays ducked
        let said = ear.say("/d/say-1.wav".into(), clip(8000), &mut player);
        assert_eq!(said, [Event::BargeIn]);
        tokio::task::yield_now().await;
        let heard = hear(&mut ear, &tone(1000, 2530), &mut player);
        let hushed = heard.iter().any(|e| matches!(e, Event::Hushed { .. }));
        assert!(hushed, "{heard:?}");
    }

    #[tokio::test]
    async fn echo_250_ms_late_over_several_clips_does_not_hush() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        hear(&mut ear, &vec![0; samples(200, HEAR_RATE)], &mut player);
        let mut heard = Vec::new();
        for (n, peak) in [8000, 3000, 8000].into_iter().enumerate() {
            player.hush();
            let wav = PathBuf::from(format!("/d/say-{n}.wav"));
            heard.extend(ear.say(wav, clip(peak), &mut player));
            tokio::task::yield_now().await;
            // The echo comes 250 ms late, 16 dB below the clip
            heard.extend(hear(
                &mut ear,
                &vec![0; samples(250, HEAR_RATE)],
                &mut player,
            ));
            heard.extend(echo(&mut ear, &mut player, peak / 6, 750));
        }
        assert!(
            !heard.iter().any(|e| matches!(e, Event::Hushed { .. })),
            "{heard:?}"
        );
    }

    /// An ear that heard 200 ms of quiet, and a clip at `peak` that plays,
    /// ducked from its start when `ducked`. Its gate is 5 dB under the
    /// clip, as it plays.
    async fn over_a_clip(peak: i16, ducked: bool) -> (Ear, Player<Track>) {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        hear(&mut ear, &vec![0; samples(200, HEAR_RATE)], &mut player);
        if ducked {
            player.duck();
        }
        player.add(Some("/d/say-1.wav".into()), clip(peak));
        tokio::task::yield_now().await;
        (ear, player)
    }

    fn hushed(heard: &[Event]) -> bool {
        heard.iter().any(|e| matches!(e, Event::Hushed { .. }))
    }

    #[tokio::test]
    async fn speech_15_db_over_the_gate_hushes_within_300_ms() {
        let (mut ear, mut player) = over_a_clip(2000, false).await;
        let heard = hear(&mut ear, &tone(300, 6325), &mut player);
        assert!(hushed(&heard), "{heard:?}");
        assert!(
            matches!(&heard[..], [.., Event::Hushed { margin, .. }] if *margin > 14.0),
            "{heard:?}"
        );
    }

    #[tokio::test]
    async fn speech_2_db_over_the_gate_hushes_after_about_550_ms() {
        let (mut ear, mut player) = over_a_clip(8000, true).await;
        let heard = hear(&mut ear, &tone(500, 1416), &mut player);
        assert!(!hushed(&heard), "{heard:?}");
        let heard = hear(&mut ear, &tone(100, 1416), &mut player);
        assert!(hushed(&heard), "{heard:?}");
    }

    #[tokio::test]
    async fn speech_over_the_ducked_clip_is_judged_against_what_plays_now() {
        let (mut ear, mut player) = over_a_clip(2000, false).await;
        // 1 dB over the gate before the duck, 13 dB over it after
        let heard = hear(&mut ear, &tone(450, 1262), &mut player);
        assert!(hushed(&heard), "{heard:?}");
    }

    #[tokio::test]
    async fn echo_of_the_clip_before_the_duck_does_not_pass_the_ducked_gate() {
        let (mut ear, mut player) = over_a_clip(2000, false).await;
        // 1 dB under the gate before the duck, 11 dB over it after
        let heard = hear(&mut ear, &tone(650, 1002), &mut player);
        assert!(!hushed(&heard), "{heard:?}");
    }

    #[tokio::test]
    async fn echo_5_db_under_the_gate_never_hushes() {
        let (mut ear, mut player) = over_a_clip(2000, false).await;
        let heard = hear(&mut ear, &tone(2000, 632), &mut player);
        assert!(!hushed(&heard), "{heard:?}");
        assert!(player.busy());
    }

    #[tokio::test]
    async fn new_clip_is_gated_by_the_echo_of_the_one_before() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        hear(&mut ear, &vec![0; samples(200, HEAR_RATE)], &mut player);
        player.add(Some("/d/say-1.wav".into()), clip(8000));
        tokio::task::yield_now().await;
        player.hush();
        player.add(Some("/d/say-2.wav".into()), clip(0));
        tokio::task::yield_now().await;
        let heard = echo(&mut ear, &mut player, 800, 1500);
        assert!(
            !heard.iter().any(|e| matches!(e, Event::Hushed { .. })),
            "{heard:?}"
        );
    }

    #[tokio::test]
    async fn pauses_do_not_count_toward_the_hush() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        player.duck();
        player.add(Some("/d/say-1.wav".into()), clip(8000));
        tokio::task::yield_now().await;
        // 2 dB over the gate of what plays: 400 ms of the 530 ms it needs
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(START_MS + 50, 1416));
        speech.extend(vec![0; samples(400, HEAR_RATE)]);
        speech.extend(tone(50, 1416));
        assert_eq!(
            hear(&mut ear, &speech, &mut player),
            [Event::Rising, Event::Speaking, Event::BargeIn]
        );
        assert!(player.busy() && player.is_ducked());
    }

    #[tokio::test]
    async fn clip_of_the_bot_while_the_owner_speaks_plays_ducked_as_a_barge_in() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        let mut ear = ear(&std::env::temp_dir());
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(HUSH_MS + 400, 8000));
        assert_eq!(
            hear(&mut ear, &speech, &mut player),
            [Event::Rising, Event::Speaking]
        );
        player.add(None, vec![0; 1]);
        let said = ear.say("/d/say-1.wav".into(), vec![0; 2], &mut player);
        assert_eq!(said, [Event::BargeIn]);
        assert!(player.is_ducked());
        let again = ear.say("/d/say-2.wav".into(), vec![0; 3], &mut player);
        assert_eq!(again, []);
        tokio::task::yield_now().await;
        assert_eq!(played(&track), [1]);
        let short = tone(HUSH_CLEAR_MS - 50, 8000);
        assert_eq!(hear(&mut ear, &short, &mut player), []);
        let heard = hear(&mut ear, &tone(100, 8000), &mut player);
        assert!(matches!(&heard[..], [Event::Hushed { .. }]), "{heard:?}");
        assert!(!player.busy());
    }

    #[test]
    fn clip_of_the_bot_while_someone_else_is_in_the_room_fails() {
        let (mut player, _finished) = Player::new(Track::default());
        let mut ear = Ear {
            strangers: 1,
            ..ear(&std::env::temp_dir())
        };
        assert!(ear.owner_identity("@alice:example.org:PHONE"));
        assert!(!ear.owner_identity("@alice:example.org.evil:X"));
        let said = ear.say("/d/say-1.wav".into(), vec![0; 2], &mut player);
        let path = PathBuf::from("/d/say-1.wav");
        assert_eq!(said, [Event::Failed { path }]);
        assert!(!player.busy());
    }

    #[tokio::test]
    async fn speech_over_the_cue_alone_stops_it_and_is_no_barge_in() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        let mut ear = ear(&std::env::temp_dir());
        player.add(None, cue(Tone::Working));
        tokio::task::yield_now().await;
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(400, 8000));
        let heard: Vec<Event> = speech
            .chunks(160)
            .flat_map(|frame| ear.hear(frame, &mut player))
            .collect();
        assert_eq!(heard, [Event::Rising, Event::Speaking]);
        assert!(!player.busy());
        assert_eq!(*track.cleared.lock().unwrap(), 1);
    }

    fn pushed(track: &Track) -> Vec<i16> {
        track.pushed.lock().unwrap().clone()
    }

    const MUSIC: &str = "/d/music-1.wav";

    #[tokio::test]
    async fn music_plays_ducked_under_a_clip_then_alone_to_its_end() {
        let track = Track::default();
        let (mut player, mut finished) = Player::new(track.clone());
        let step = samples(STEP_MS, PLAY_RATE);
        player.add(Some("/d/say-1.wav".into()), vec![8000; step]);
        player.music(MUSIC.into(), vec![1000; 2 * step]);
        assert!(player.busy());
        while let Ok(Some(clip)) =
            tokio::time::timeout(Duration::from_millis(100), finished.recv()).await
        {
            player.finished(clip);
        }
        let mut want = vec![8250; step];
        want.extend(vec![1000; step]);
        assert_eq!(pushed(&track), want);
        assert_eq!(played(&track), [step]);
        assert_eq!(
            player.music_over(),
            Some(Event::MusicEnded { path: MUSIC.into() })
        );
        assert_eq!(player.music_over(), None);
    }

    #[test]
    fn music_pauses_resumes_from_where_it_was_and_stops() {
        let bed = Bed::default();
        assert_eq!(bed.step(2, false), None);
        bed.load(MUSIC.into(), vec![100, 200, 300, 400]);
        assert_eq!(bed.step(1, false), Some(vec![100]));
        bed.pause(true);
        assert!(bed.loaded() && !bed.plays());
        assert_eq!(bed.step(1, false), None);
        bed.pause(false);
        bed.duck(true);
        assert_eq!(bed.step(1, false), Some(vec![50]));
        bed.duck(false);
        assert_eq!(bed.step(1, true), Some(vec![75]));
        assert_eq!(bed.ended(), None);
        bed.stop();
        assert!(!bed.loaded());
        assert_eq!((bed.step(1, false), bed.ended()), (None, None));
    }

    #[tokio::test]
    async fn speech_over_the_music_ducks_it_and_neither_barges_in_nor_hushes() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        let dir = std::env::temp_dir().join(format!("herdr-matrix-music-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ear = ear(&dir);
        player.music(MUSIC.into(), vec![1000; samples(3000, PLAY_RATE)]);
        tokio::task::yield_now().await;
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(HUSH_MS + 400, 8000));
        assert_eq!(
            hear(&mut ear, &speech, &mut player),
            [Event::Rising, Event::Speaking]
        );
        assert!(player.bed.tape().under);
        assert!(player.playing.as_ref().is_some_and(|p| p.music));
        assert_eq!(*track.cleared.lock().unwrap(), 0);
        let heard = hear(&mut ear, &vec![0; samples(1000, HEAR_RATE)], &mut player);
        assert!(matches!(&heard[..], [Event::Heard { .. }]), "{heard:?}");
        assert!(!player.bed.tape().under);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn hush_stops_the_clip_and_the_music_goes_on() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        let step = samples(STEP_MS, PLAY_RATE);
        player.add(Some("/d/say-1.wav".into()), vec![0; step]);
        player.music(MUSIC.into(), vec![400; 3 * step]);
        tokio::task::yield_now().await;
        player.hush();
        assert!(!player.busy() && player.bed.loaded());
        tokio::task::yield_now().await;
        let mut want = vec![100; step];
        want.extend(vec![400; 2 * step]);
        assert_eq!(pushed(&track), want);
    }

    #[tokio::test]
    async fn echo_of_the_music_below_the_gate_starts_no_speech() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        hear(&mut ear, &vec![0; samples(200, HEAR_RATE)], &mut player);
        player.music(MUSIC.into(), clip(8000));
        tokio::task::yield_now().await;
        // 20 dB below the music
        assert_eq!(echo(&mut ear, &mut player, 800, 2000), []);
        let heard = hear(&mut ear, &tone(1000, 8000), &mut player);
        assert_eq!(heard, [Event::Rising, Event::Speaking]);
    }

    #[test]
    fn music_while_someone_else_is_in_the_room_fails() {
        let (mut player, _finished) = Player::new(Track::default());
        let ear = Ear {
            strangers: 1,
            ..ear(&std::env::temp_dir())
        };
        let failed = ear.music(MUSIC.into(), vec![0; 2], &mut player);
        assert_eq!(failed, [stranger(MUSIC.into())]);
        assert!(!player.bed.loaded());
    }

    #[tokio::test]
    async fn music_stops_when_someone_else_joins_and_says_so() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = ear(&std::env::temp_dir());
        assert_eq!(ear.strangers_in(0, &mut player), None);
        player.music(MUSIC.into(), vec![0; 2]);
        assert_eq!(ear.strangers_in(0, &mut player), None);
        assert!(player.bed.loaded());
        assert_eq!(
            ear.strangers_in(1, &mut player),
            Some(stranger(MUSIC.into()))
        );
        assert!(!player.bed.loaded());
        assert_eq!(ear.strangers_in(1, &mut player), None);
    }

    #[tokio::test]
    async fn clip_takes_the_place_of_the_music_that_plays_alone() {
        let track = Track {
            endless: true,
            ..Track::default()
        };
        let (mut player, _finished) = Player::new(track.clone());
        player.music(MUSIC.into(), vec![400; samples(3000, PLAY_RATE)]);
        tokio::task::yield_now().await;
        assert!(player.playing.as_ref().is_some_and(|p| p.music));
        player.add(Some("/d/say-1.wav".into()), vec![0; 7]);
        tokio::task::yield_now().await;
        assert_eq!(played(&track), [7]);
        assert!(player.saying());
    }

    #[test]
    fn new_music_takes_the_place_of_the_music_that_plays() {
        let bed = Bed::default();
        bed.load(MUSIC.into(), vec![100, 200, 300]);
        assert_eq!(bed.step(2, false), Some(vec![100, 200]));
        bed.load("/d/music-2.wav".into(), vec![7, 8]);
        assert_eq!(bed.step(1, false), Some(vec![7]));
        assert_eq!(bed.ended(), None);
        assert_eq!(bed.step(5, false), Some(vec![8]));
        assert_eq!(bed.ended(), Some("/d/music-2.wav".into()));
    }

    #[test]
    fn audio_that_ends_mid_speech_ends_the_utterance() {
        let dir = std::env::temp_dir().join(format!("herdr-matrix-end-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ear = ear(&dir);
        let (mut player, _) = Player::new(Track::default());
        assert_eq!(ear.end(&player), None);
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(400, 8000));
        let spoke = [Event::Rising, Event::Speaking];
        assert_eq!(hear(&mut ear, &speech, &mut player), spoke);
        let heard = ear.end(&player);
        assert!(matches!(heard, Some(Event::Heard { path, .. }) if path.is_file()));
        assert_eq!(ear.end(&player), None);
        assert_eq!(hear(&mut ear, &speech, &mut player), spoke);
        ear.dir = dir.join("gone");
        assert_eq!(ear.end(&player), Some(Event::Lost));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cue_is_two_soft_notes_under_300_ms() {
        let cue = cue(Tone::Working);
        assert!(millis(cue.len(), PLAY_RATE) < 300);
        let peak = cue.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((3000..=4000).contains(&peak), "{peak}");
        assert_eq!((cue[0], *cue.last().unwrap()), (0, 0));
    }

    #[test]
    fn failed_tone_falls_and_differs_from_the_cue() {
        let failed = cue(Tone::Failed);
        assert_ne!(failed, cue(Tone::Working));
        assert!(millis(failed.len(), PLAY_RATE) < 400);
        assert!(FAILED_NOTES[0].0 > FAILED_NOTES[1].0);
        assert!(FAILED_NOTES[0].0 < CUE_NOTES[0].0);
        assert_eq!((failed[0], *failed.last().unwrap()), (0, 0));
        let notice = cue(Tone::Notice);
        assert!(millis(notice.len(), PLAY_RATE) <= 100);
        assert_ne!(notice, cue(Tone::Working));
    }

    #[test]
    fn resample_keeps_the_ends_and_the_length() {
        assert_eq!(
            resample(&[0, 300], 16_000, 48_000),
            [0, 100, 200, 300, 300, 300]
        );
        assert_eq!(resample(&[5; 10], 48_000, 48_000), [5; 10]);
        assert_eq!(resample(&[], 22_050, 48_000), Vec::<i16>::new());
    }

    #[test]
    fn wake_rises_above_the_cue_and_sleep_falls_below_the_failed_tone() {
        let wake = cue(Tone::Wake);
        for other in [Tone::Working, Tone::Notice, Tone::Failed] {
            assert_ne!(wake, cue(other));
        }
        assert!(WAKE_NOTES[0].0 < WAKE_NOTES[1].0);
        assert!(WAKE_NOTES[0].0 > CUE_NOTES[1].0);
        assert!(millis(wake.len(), PLAY_RATE) <= 250);
        let peak = |clip: &[i16]| clip.iter().map(|s| s.unsigned_abs()).max().unwrap();
        // One soft note each, the sleep below every note of the failed tone
        for (tone, notes) in [
            (Tone::Sleep, &SLEEP_NOTES),
            (Tone::Follow, &FOLLOW_NOTES),
            (Tone::Done, &DONE_NOTES),
        ] {
            let soft = cue(tone);
            assert_eq!(notes.len(), 1);
            assert!(peak(&soft) < peak(&cue(Tone::Failed)));
            assert_eq!((soft[0], *soft.last().unwrap()), (0, 0));
        }
        assert!(SLEEP_NOTES[0].0 < FAILED_NOTES[1].0);
        assert_ne!(cue(Tone::Follow), cue(Tone::Sleep));
        // The done note is lower and longer than the follow-up
        assert!(DONE_NOTES[0].0 < FOLLOW_NOTES[0].0 && DONE_NOTES[0].1 > FOLLOW_NOTES[0].1);
        assert!(DONE_NOTES[0].0 > SLEEP_NOTES[0].0);
    }

    /// A spotter that hears its keyword as sample `at` comes, the keyword
    /// having started `back` samples before; once. It counts its resets.
    struct Fake {
        at: usize,
        back: usize,
        fed: usize,
        resets: Rc<Cell<usize>>,
    }

    impl Spot for Fake {
        fn push(&mut self, samples: &[i16]) -> Option<usize> {
            let before = self.fed;
            self.fed += samples.len();
            (before < self.at && self.fed >= self.at).then(|| self.back + self.fed - self.at)
        }

        fn reset(&mut self) {
            self.resets.set(self.resets.get() + 1);
        }
    }

    /// An ear in keyword mode that writes to `dir`, asleep, whose spotter
    /// hears the keyword `keyword_ms` long once `at_ms` of audio came.
    fn keyword_ear(dir: &Path, at_ms: u32, keyword_ms: u32) -> Ear {
        counted_ear(dir, at_ms, keyword_ms).0
    }

    /// As `keyword_ear`, with the count of the resets of its spotter.
    fn counted_ear(dir: &Path, at_ms: u32, keyword_ms: u32) -> (Ear, Rc<Cell<usize>>) {
        let resets = Rc::new(Cell::new(0));
        let ear = Ear {
            wake: Some(Wake {
                spot: Some(Box::new(Fake {
                    at: samples(at_ms, HEAR_RATE),
                    back: samples(keyword_ms, HEAR_RATE),
                    fed: 0,
                    resets: Rc::clone(&resets),
                })),
                ..Wake::default()
            }),
            ..ear(dir)
        };
        (ear, resets)
    }

    /// The lines that `audio` gives in frames of 10 ms, the first at `from`
    /// on the clock; the clock after it.
    fn hear_from<S: Sink>(
        ear: &mut Ear,
        audio: &[i16],
        player: &mut Player<S>,
        from: Instant,
    ) -> (Vec<Event>, Instant) {
        let mut now = from;
        let mut events = Vec::new();
        for frame in audio.chunks(160) {
            events.extend(ear.hear_at(frame, player, now));
            now += Duration::from_millis(STEP_MS.into());
        }
        (events, now)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("herdr-matrix-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[tokio::test]
    async fn nothing_is_written_or_said_before_the_keyword() {
        let dir = scratch("asleep");
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        // He speaks for 3 s, murmurs for 1 s, then says the keyword
        let mut ear = keyword_ear(&dir, 5100, 600);
        let mut audio = vec![0; samples(500, HEAR_RATE)];
        audio.extend(tone(3000, 8000));
        audio.extend(tone(1000, 100));
        let (heard, now) = hear_from(&mut ear, &audio, &mut player, Instant::now());
        assert_eq!(heard, []);
        assert_eq!(files(&dir), 0);
        let ring = ear.wake.as_ref().unwrap().ring.len();
        assert!(ring <= samples(RING_MS, HEAR_RATE), "{ring}");
        let mut keyword = tone(600, 3000);
        keyword.extend(vec![0; samples(1000, HEAR_RATE)]);
        let (heard, _) = hear_from(&mut ear, &keyword, &mut player, now);
        assert!(
            matches!(
                &heard[..],
                [
                    Event::Woke { .. },
                    Event::Rising,
                    Event::Speaking,
                    Event::Heard { .. }
                ]
            ),
            "{heard:?}"
        );
        let Event::Heard { path, .. } = &heard[3] else {
            unreachable!()
        };
        let wav: Vec<i16> = WavReader::open(path)
            .unwrap()
            .into_samples()
            .collect::<Result<_, _>>()
            .unwrap();
        // The keyword, not what he said before it, not even just before
        assert!(wav.contains(&3000) && !wav.contains(&8000) && !wav.contains(&100));
        assert!(player.busy(), "the wake plays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn spotter_runs_only_while_asleep_in_keyword_mode() {
        let (mut player, _finished) = Player::new(Track::default());
        let mut open = ear(&std::env::temp_dir());
        assert!(
            open.asleep(&tone(10, 8000), &player, Instant::now())
                .is_none()
        );
        // Its keyword comes at 20 ms of what it hears, and only once
        let (mut ear, resets) = counted_ear(&std::env::temp_dir(), 20, 10);
        ear.follow(Instant::now(), &mut player);
        hear(&mut ear, &tone(100, 8000), &mut player);
        ear.sleep("bot", &mut player, Instant::now());
        assert_eq!(resets.get(), 1, "the sleep starts the spotter afresh");
        // The follow-up note and the sleep are over
        player.hush();
        let heard = hear(&mut ear, &tone(30, 8000), &mut player);
        assert!(matches!(heard[..], [Event::Woke { .. }, ..]), "{heard:?}");
    }

    #[test]
    fn spotter_starts_afresh_on_the_ring_each_minute_while_asleep() {
        let (mut player, _finished) = Player::new(Track::default());
        let (mut ear, resets) = counted_ear(&std::env::temp_dir(), u32::MAX, 0);
        hear(
            &mut ear,
            &vec![0; samples(SPOT_FRESH_MS - 10, HEAR_RATE)],
            &mut player,
        );
        assert_eq!(resets.get(), 0);
        hear(&mut ear, &vec![0; samples(20, HEAR_RATE)], &mut player);
        assert_eq!(resets.get(), 1);
        hear(
            &mut ear,
            &vec![0; samples(SPOT_FRESH_MS, HEAR_RATE)],
            &mut player,
        );
        assert_eq!(resets.get(), 2);
    }

    #[tokio::test]
    async fn spotter_hears_nothing_while_the_call_plays_and_for_its_echo_after() {
        for what in ["clip", "cue", "music"] {
            let (mut player, _finished) = Player::new(Track {
                endless: true,
                ..Track::default()
            });
            // The keyword comes once the spotter heard 300 ms
            let (mut ear, resets) = counted_ear(&std::env::temp_dir(), 300, 200);
            let silent = vec![0; samples(3000, PLAY_RATE)];
            match what {
                "clip" => player.add(Some("/d/say-1.wav".into()), silent),
                "cue" => player.add(None, silent),
                _ => player.music(MUSIC.into(), silent),
            }
            let start = Instant::now();
            let (heard, now) = hear_from(&mut ear, &tone(1000, 3000), &mut player, start);
            assert_eq!(heard, [], "{what}");
            player.pause_music();
            player.hush();
            let tail = tone(PLAY_QUEUE_MS + SPOT_TAIL_MS - STEP_MS, 3000);
            let (heard, now) = hear_from(&mut ear, &tail, &mut player, now);
            assert_eq!((heard, resets.get()), (vec![], 0), "{what}");
            let (heard, _) = hear_from(&mut ear, &tone(400, 3000), &mut player, now);
            assert!(
                matches!(heard[..], [Event::Woke { .. }, ..]),
                "{what}: {heard:?}"
            );
            assert_eq!(resets.get(), 1, "{what}: the spotter starts afresh");
        }
    }

    #[tokio::test]
    async fn new_keyword_keeps_the_open_window() {
        let (mut player, _finished) = Player::new(Track::default());
        let mut ear = keyword_ear(&std::env::temp_dir(), u32::MAX, 0);
        ear.follow(Instant::now(), &mut player);
        assert_eq!(ear.set_mode(Mode::Keyword, Some("▁HE Y"), &player), []);
        assert!(ear.wake.as_ref().unwrap().window.is_some());
    }

    #[tokio::test]
    async fn window_closes_on_the_clock_without_audio() {
        let (mut player, _finished) = Player::new(Track::default());
        let mut ear = keyword_ear(&std::env::temp_dir(), u32::MAX, 0);
        let start = Instant::now();
        ear.follow(start, &mut player);
        let clip = player.playing.take();
        assert!(clip.is_some(), "the follow-up note plays");
        let follow = ear.follow;
        assert_eq!(ear.watch(&mut player, start + follow / 2), []);
        assert_eq!(
            ear.watch(&mut player, start + follow),
            [Event::Slept { why: "quiet" }]
        );
    }

    #[tokio::test]
    async fn windows_after_the_keyword_share_its_two_minutes() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = keyword_ear(&std::env::temp_dir(), 100, 50);
        let start = Instant::now();
        let (heard, now) = hear_from(&mut ear, &tone(100, 8000), &mut player, start);
        assert!(matches!(heard[..], [Event::Woke { .. }, ..]), "{heard:?}");
        // 60 s open: a clip keeps it so
        let mut now = now;
        let minute = now + Duration::from_mins(1);
        while now < minute {
            now += Duration::from_secs(1);
            ear.watch(&mut player, now);
        }
        player.hush();
        player.queue.clear();
        let quiet = now + ear.follow;
        let slept = ear.watch(&mut player, quiet);
        assert_eq!(slept, [Event::Slept { why: "quiet" }]);
        player.hush();
        // An answer opens it again, and the rest of the two minutes counts
        ear.follow(quiet, &mut player);
        assert!(ear.wake.as_ref().unwrap().window.is_some());
        let left = AWAKE_MAX.saturating_sub(quiet - start);
        let mut now = quiet;
        let mut events = Vec::new();
        while events.is_empty() {
            now += Duration::from_secs(1);
            events = ear.watch(&mut player, now);
        }
        assert_eq!(events, [Event::Slept { why: "limit" }]);
        assert!(
            now - quiet <= left + Duration::from_secs(1),
            "{:?}",
            now - quiet
        );
        // Spent: an answer opens it no more
        player.hush();
        ear.follow(now, &mut player);
        assert!(ear.wake.as_ref().unwrap().window.is_none());
    }

    #[tokio::test]
    async fn window_closes_after_the_follow_up_of_quiet_with_the_sleep() {
        let (mut player, mut finished) = Player::new(Track::default());
        let mut ear = keyword_ear(&std::env::temp_dir(), 600, 300);
        let mut audio = vec![0; samples(300, HEAR_RATE)];
        audio.extend(tone(300, 3000));
        let (heard, now) = hear_from(&mut ear, &audio, &mut player, Instant::now());
        assert!(matches!(heard[0], Event::Woke { .. }), "{heard:?}");
        // The wake plays, and ends
        let clip = finished.recv().await.unwrap();
        player.finished(clip);
        let follow = ear.follow;
        let quiet = vec![0; samples(1000, HEAR_RATE)];
        let (heard, now) = hear_from(&mut ear, &quiet, &mut player, now);
        assert!(
            heard.iter().any(|e| matches!(e, Event::Heard { .. })),
            "{heard:?}"
        );
        let slept = |heard: &[Event]| heard.contains(&Event::Slept { why: "quiet" });
        let before = now + follow.saturating_sub(Duration::from_millis(1100));
        assert!(!slept(&ear.watch(&mut player, before)));
        assert!(slept(&ear.watch(&mut player, now + follow)));
        assert!(player.busy(), "the sleep plays");
        assert!(ear.wake.as_ref().unwrap().window.is_none());
        assert_eq!(ear.watch(&mut player, now + follow * 2), []);
    }

    #[tokio::test]
    async fn speech_and_a_clip_keep_the_window_open() {
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = keyword_ear(&std::env::temp_dir(), u32::MAX, 0);
        let start = Instant::now();
        ear.follow(start, &mut player);
        let follow = ear.follow;
        // He speaks past the follow-up
        let ms: u32 = follow.as_millis().try_into().unwrap();
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(ms + 2000, 8000));
        let (heard, now) = hear_from(&mut ear, &speech, &mut player, start);
        assert!(
            !heard.iter().any(|e| matches!(e, Event::Slept { .. })),
            "{heard:?}"
        );
        // A clip plays past it too
        player.add(Some("/d/say-1.wav".into()), vec![0; 1]);
        assert_eq!(ear.watch(&mut player, now + follow * 2), []);
        assert!(ear.wake.as_ref().unwrap().window.is_some());
    }

    #[tokio::test]
    async fn window_closes_at_its_limit_and_keeps_what_he_said() {
        let dir = scratch("limit");
        let (mut player, _finished) = Player::new(Track::default());
        let mut ear = keyword_ear(&dir, u32::MAX, 0);
        let start = Instant::now();
        ear.follow(start, &mut player);
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(2000, 8000));
        let (_, now) = hear_from(&mut ear, &speech, &mut player, start);
        assert!(ear.detector.phase == Phase::Speech);
        let limit = start + AWAKE_MAX;
        assert_eq!(ear.watch(&mut player, now), []);
        let heard = ear.watch(&mut player, limit);
        assert!(
            matches!(
                &heard[..],
                [Event::Heard { .. }, Event::Slept { why: "limit" }]
            ),
            "{heard:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn keyword_in_the_echo_of_the_music_that_ended_does_not_wake_and_his_voice_does() {
        let dir = scratch("music-wake");
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        player.music(MUSIC.into(), clip(8000));
        tokio::task::yield_now().await;
        assert!(!player.plays(), "the track took the music whole");
        // The spotter hears the keyword in the echo, 20 dB below the music
        let mut ear = keyword_ear(&dir, 500, 300);
        let mut heard = Vec::new();
        for _ in 0..100 {
            heard.extend(hear(&mut ear, &tone(STEP_MS, 800), &mut player));
            player.played.push(power(&[8000; 16]), false);
        }
        assert_eq!(heard, []);
        assert!(ear.wake.as_ref().unwrap().window.is_none());
        let mut ear = keyword_ear(&dir, 500, 300);
        let mut heard = Vec::new();
        for _ in 0..100 {
            heard.extend(hear(&mut ear, &tone(STEP_MS, 8000), &mut player));
            player.played.push(power(&[8000; 16]), false);
        }
        assert!(matches!(heard[0], Event::Woke { .. }), "{heard:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn speech_over_the_call_asleep_quiets_it_unheard_and_the_keyword_works_after() {
        let dir = scratch("quiet");
        let (mut player, _finished) = Player::new(Track {
            endless: true,
            ..Track::default()
        });
        let mut ear = keyword_ear(&dir, 300, 200);
        let start = Instant::now();
        let (_, now) = hear_from(
            &mut ear,
            &vec![0; samples(200, HEAR_RATE)],
            &mut player,
            start,
        );
        player.add(Some("/d/say-1.wav".into()), clip(8000));
        player.music(MUSIC.into(), clip(8000));
        tokio::task::yield_now().await;
        // Its echo, 20 dB below, and speech too short
        let mut audio = tone(2000, 800);
        audio.extend(vec![0; samples(END_MS, HEAR_RATE)]);
        audio.extend(tone(HUSH_MS - 50, 8000));
        let (heard, now) = hear_from(&mut ear, &audio, &mut player, now);
        assert_eq!(heard, []);
        assert!(player.busy());
        let (heard, now) = hear_from(&mut ear, &tone(100, 8000), &mut player, now);
        assert!(
            matches!(&heard[..], [Event::Quieted { voiced, .. }] if *voiced > HUSH_MS),
            "{heard:?}"
        );
        assert!(!player.plays() && player.bed.loaded());
        assert_eq!(files(&dir), 0);
        // After the echo of the call, the keyword wakes it
        let quiet = vec![0; samples(PLAY_QUEUE_MS + SPOT_TAIL_MS, HEAR_RATE)];
        let (heard, now) = hear_from(&mut ear, &quiet, &mut player, now);
        assert_eq!(heard, []);
        let (heard, _) = hear_from(&mut ear, &tone(400, 8000), &mut player, now);
        assert!(matches!(heard[..], [Event::Woke { .. }, ..]), "{heard:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn bot_closes_the_window_and_opens_it_after_an_answer_without_the_wake() {
        let track = Track::default();
        let (mut player, _finished) = Player::new(track.clone());
        let mut keyed = keyword_ear(&std::env::temp_dir(), u32::MAX, 0);
        assert!(obey(Command::Sleep, &mut keyed, &mut player));
        assert!(!player.busy(), "no sleep while asleep");
        assert!(obey(Command::Follow, &mut keyed, &mut player));
        assert!(keyed.wake.as_ref().unwrap().window.is_some());
        tokio::task::yield_now().await;
        assert_eq!(played(&track), [cue(Tone::Follow).len()], "not the wake");
        assert_eq!(
            keyed.sleep("bot", &mut player, Instant::now()),
            [Event::Slept { why: "bot" }]
        );
        assert!(player.busy());
        // Without a spotter, no answer opens it
        let mut deaf = Ear {
            wake: Some(Wake {
                spot: None,
                ..Wake::default()
            }),
            ..ear(&std::env::temp_dir())
        };
        deaf.follow(Instant::now(), &mut player);
        assert!(deaf.wake.as_ref().unwrap().window.is_none());
        assert_eq!(hear(&mut deaf, &tone(1000, 8000), &mut player), []);
    }

    #[tokio::test]
    async fn sleep_of_the_bot_drops_what_he_says_unwritten() {
        let dir = scratch("dropped");
        let (mut player, _finished) = Player::new(Track::default());
        let mut ear = keyword_ear(&dir, 500, 400);
        let mut audio = vec![0; samples(100, HEAR_RATE)];
        audio.extend(tone(1000, 8000));
        let (heard, _) = hear_from(&mut ear, &audio, &mut player, Instant::now());
        assert!(
            matches!(heard[..], [Event::Woke { .. }, .., Event::Speaking]),
            "{heard:?}"
        );
        assert_eq!(
            ear.sleep("bot", &mut player, Instant::now()),
            [Event::Lost, Event::Slept { why: "bot" }]
        );
        assert_eq!(files(&dir), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn keyword_mode_ends_what_he_says_and_open_mode_hears_all_again() {
        let dir = scratch("mode");
        let (mut player, _finished) = Player::new(Track::default());
        let mut ear = ear(&dir);
        let mut speech = vec![0; samples(500, HEAR_RATE)];
        speech.extend(tone(400, 8000));
        hear(&mut ear, &speech, &mut player);
        let ended = ear.set_mode(Mode::Keyword, None, &player);
        assert!(matches!(&ended[..], [Event::Heard { .. }]), "{ended:?}");
        assert!(
            ear.wake
                .as_ref()
                .is_some_and(|w| w.spot.is_none() && w.window.is_none())
        );
        assert_eq!(hear(&mut ear, &speech, &mut player), []);
        assert_eq!(ear.set_mode(Mode::Open, None, &player), []);
        assert_eq!(
            hear(&mut ear, &tone(400, 8000), &mut player),
            [Event::Rising, Event::Speaking]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
