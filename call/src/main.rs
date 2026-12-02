use std::collections::VecDeque;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use futures_util::StreamExt as _;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const USAGE: &str = "usage: herdr-matrix-call [--record <wav>]";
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

/// The notes of the cue: Hz and ms
const CUE_NOTES: [(u32, u32); 2] = [(660, 110), (880, 130)];
/// The peak of the cue, of full scale
const CUE_PEAK: i64 = 4000;
/// The fade at each end of a note, in ms
const CUE_FADE_MS: u32 = 10;

#[derive(Debug, Default, PartialEq)]
struct Args {
    record: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Join {
    url: String,
    token: String,
    /// The start of the identity of the owner in the room, `<user id>:`
    owner: String,
    /// Where the utterances go
    dir: PathBuf,
}

/// A line of the bot after the join line.
#[derive(Debug, PartialEq)]
enum Command {
    Say(PathBuf),
    Cue,
    Quit,
    Other,
}

fn parse_command(line: &str) -> Command {
    #[derive(Deserialize)]
    struct Line {
        say: Option<PathBuf>,
        cue: Option<String>,
        #[serde(default)]
        quit: bool,
    }
    match serde_json::from_str::<Line>(line) {
        Ok(Line { quit: true, .. }) => Command::Quit,
        Ok(Line {
            say: Some(path), ..
        }) => Command::Say(path),
        Ok(Line { cue: Some(cue), .. }) if cue == "working" => Command::Cue,
        _ => Command::Other,
    }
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

fn emit(event: &Value) {
    println!("{event}");
}

fn report(error: &anyhow::Error) {
    emit(&json!({ "event": "error", "message": format!("{error:#}") }));
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args> {
    let mut parsed = Args::default();
    while let Some(flag) = args.next() {
        if flag != "--record" {
            bail!("unknown argument {flag}; {USAGE}");
        }
        parsed.record = Some(
            args.next()
                .with_context(|| format!("{flag} needs a path"))?
                .into(),
        );
    }
    Ok(parsed)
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

/// The level of `samples`, in dB of full scale.
fn level(samples: &[i16]) -> f64 {
    let power: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
    let n = f64::from(u32::try_from(samples.len()).unwrap_or(u32::MAX).max(1));
    10.0 * (power / n).max(1.0).log10() - 20.0 * f64::from(i16::MAX).log10()
}

#[derive(Debug, PartialEq)]
enum Heard {
    /// Speech started
    Started,
    /// An utterance ended, its samples
    Utterance(Vec<i16>),
}

#[derive(Debug, PartialEq)]
enum Phase {
    Silent,
    /// Voiced steps came, not yet enough for speech
    Rising,
    Speech,
}

// ponytail: energy only, so a loud noise is speech and soft speech in noise
// is lost; use Silero or the webrtc VAD when that bites
/// Speech in the owner's audio at `HEAR_RATE`: an energy detector with
/// hysteresis over a noise floor that follows the quiet steps.
struct Detector {
    floor: Option<f64>,
    phase: Phase,
    /// The utterance so far, or the last `PRE_MS` while silent
    samples: Vec<i16>,
    /// While rising, how far the voiced steps outweigh the others, in ms
    voiced: u32,
    /// While speech, the silence since it was last voiced, in ms
    quiet: u32,
    /// A part of a step from the last push
    partial: Vec<i16>,
}

impl Detector {
    fn new() -> Self {
        Self {
            floor: None,
            phase: Phase::Silent,
            samples: Vec::new(),
            voiced: 0,
            quiet: 0,
            partial: Vec::new(),
        }
    }

    /// What `frame` brings, judged a step at a time.
    fn push(&mut self, frame: &[i16]) -> Vec<Heard> {
        let step = samples(STEP_MS, HEAR_RATE);
        self.partial.extend_from_slice(frame);
        let mut heard = Vec::new();
        while self.partial.len() >= step {
            let chunk: Vec<i16> = self.partial.drain(..step).collect();
            heard.extend(self.step(&chunk));
        }
        heard
    }

    fn step(&mut self, chunk: &[i16]) -> Option<Heard> {
        let level = level(chunk);
        let floor = *self.floor.get_or_insert(level.max(FLOOR_MIN_DB));
        self.floor = Some(if level < floor {
            level.max(FLOOR_MIN_DB)
        } else {
            floor + FLOOR_RISE_DB * f64::from(STEP_MS) / 1000.0
        });
        let over = level - floor;
        self.samples.extend_from_slice(chunk);
        match self.phase {
            Phase::Silent if over >= START_DB => {
                self.phase = Phase::Rising;
                self.voiced = STEP_MS;
            }
            Phase::Silent => self.keep_pre(),
            Phase::Rising => {
                self.voiced = if over >= START_DB {
                    self.voiced + STEP_MS
                } else {
                    self.voiced.saturating_sub(STEP_MS)
                };
                if self.voiced == 0 {
                    self.phase = Phase::Silent;
                    self.keep_pre();
                } else if self.voiced >= START_MS {
                    self.phase = Phase::Speech;
                    self.quiet = 0;
                    return Some(Heard::Started);
                }
            }
            Phase::Speech => {
                self.quiet = if over >= KEEP_DB {
                    0
                } else {
                    self.quiet + STEP_MS
                };
                if self.quiet >= END_MS || millis(self.samples.len(), HEAR_RATE) >= MAX_MS {
                    return Some(self.cut());
                }
            }
        }
        None
    }

    fn keep_pre(&mut self) {
        let pre = samples(PRE_MS, HEAR_RATE);
        if self.samples.len() > pre {
            self.samples.drain(..self.samples.len() - pre);
        }
    }

    /// The utterance, with `TAIL_MS` of its closing silence.
    fn cut(&mut self) -> Heard {
        let tail = samples(self.quiet.saturating_sub(TAIL_MS), HEAR_RATE);
        self.samples
            .truncate(self.samples.len().saturating_sub(tail));
        self.phase = Phase::Silent;
        Heard::Utterance(std::mem::take(&mut self.samples))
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
    let mono: Vec<i16> = all
        .chunks(channels)
        .map(|frame| {
            let sum: i32 = frame.iter().map(|&s| i32::from(s)).sum();
            let n = i32::try_from(frame.len()).unwrap_or(1);
            i16::try_from(sum / n).unwrap_or_default()
        })
        .collect();
    Ok(resample(&mono, spec.sample_rate, PLAY_RATE))
}

/// `samples` at `from` Hz as `to` Hz, by straight lines between them.
fn resample(samples: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || from == 0 || samples.is_empty() {
        return samples.to_vec();
    }
    let (from, to) = (u64::from(from), u64::from(to));
    let n = u64::try_from(samples.len()).unwrap_or(u64::MAX) * to / from;
    (0..n)
        .map(|i| {
            let at = i * from;
            let j = usize::try_from(at / to).unwrap_or(usize::MAX);
            let a = i64::from(samples[j.min(samples.len() - 1)]);
            let b = samples.get(j + 1).map_or(a, |&b| i64::from(b));
            let frac = i64::try_from(at % to).unwrap_or_default();
            let to = i64::try_from(to).unwrap_or(1);
            i16::try_from(a + (b - a) * frac / to).unwrap_or_default()
        })
        .collect()
}

/// The cue: two soft notes at `PLAY_RATE`.
fn cue() -> Vec<i16> {
    let rate = i64::from(PLAY_RATE);
    let fade = i64::try_from(samples(CUE_FADE_MS, PLAY_RATE)).unwrap_or(1);
    let mut out = Vec::new();
    for (hz, ms) in CUE_NOTES {
        let n = i64::try_from(samples(ms, PLAY_RATE)).unwrap_or_default();
        let half = rate / 2;
        for i in 0..n {
            // Bhaskara's sine over each half period, in whole numbers
            let phase = i * i64::from(hz) % rate;
            let x = phase % half;
            let sine = 16 * x * (half - x) * CUE_PEAK / (5 * half * half - 4 * x * (half - x));
            let sine = if phase < half { sine } else { -sine };
            let envelope = i.min(n - 1 - i).min(fade);
            out.push(i16::try_from(sine * envelope / fade).unwrap_or_default());
        }
    }
    out
}

/// What plays into the call: a queue of clips, each with the path the bot
/// gave or none for the cue.
struct Player {
    source: NativeAudioSource,
    queue: VecDeque<(Option<PathBuf>, Vec<i16>)>,
    /// The clip that plays: its number, path and task
    playing: Option<(u64, Option<PathBuf>, JoinHandle<()>)>,
    clips: u64,
    done: mpsc::UnboundedSender<u64>,
}

impl Player {
    fn busy(&self) -> bool {
        self.playing.is_some() || !self.queue.is_empty()
    }

    fn add(&mut self, path: Option<PathBuf>, samples: Vec<i16>) {
        self.queue.push_back((path, samples));
        self.next();
    }

    fn next(&mut self) {
        if self.playing.is_some() {
            return;
        }
        let Some((path, samples)) = self.queue.pop_front() else {
            return;
        };
        self.clips += 1;
        let (source, done, clip) = (self.source.clone(), self.done.clone(), self.clips);
        let task = tokio::spawn(async move {
            if let Err(error) = play(&source, &samples).await {
                report(&error);
            }
            let _ = done.send(clip);
        });
        self.playing = Some((clip, path, task));
    }

    /// The clip `clip` finished: says so, and plays the next.
    fn finished(&mut self, clip: u64) {
        if !matches!(&self.playing, Some((playing, _, _)) if *playing == clip) {
            return;
        }
        if let Some((_, Some(path), _)) = self.playing.take() {
            emit(&json!({ "event": "said", "path": path }));
        }
        self.next();
        if !self.busy() {
            emit(&json!({ "event": "idle" }));
        }
    }

    fn hush(&mut self) {
        if let Some((_, _, task)) = self.playing.take() {
            task.abort();
        }
        self.queue.clear();
        self.source.clear_buffer();
    }
}

async fn play(source: &NativeAudioSource, samples: &[i16]) -> Result<()> {
    for data in samples.chunks(self::samples(STEP_MS, PLAY_RATE)) {
        let frame = AudioFrame {
            data: data.into(),
            sample_rate: PLAY_RATE,
            num_channels: 1,
            samples_per_channel: u32::try_from(data.len())?,
        };
        source.capture_frame(&frame).await?;
    }
    Ok(())
}

/// The owner's audio, the detector, and the utterances written so far.
struct Ear {
    owner: String,
    dir: PathBuf,
    stream: Option<NativeAudioStream>,
    detector: Detector,
    written: u64,
    record: Option<WavWriter<BufWriter<File>>>,
}

impl Ear {
    fn owns(&self, participant: &RemoteParticipant) -> bool {
        participant.identity().as_str().starts_with(&self.owner)
    }

    /// Subscribes to `publication` when it is audio of the owner.
    fn offer(&self, participant: &RemoteParticipant, publication: &RemoteTrackPublication) {
        if self.owns(participant) && publication.kind() == TrackKind::Audio {
            publication.set_subscribed(true);
        }
    }

    /// Hears `frame`: an utterance goes to a file of its own; speech that
    /// starts while something plays stops it.
    fn hear(&mut self, frame: &[i16], player: &mut Player) {
        if let Some(wav) = &mut self.record
            && let Err(error) = frame.iter().try_for_each(|&s| wav.write_sample(s))
        {
            report(&anyhow::Error::from(error));
        }
        for heard in self.detector.push(frame) {
            match heard {
                Heard::Started if player.busy() => {
                    player.hush();
                    emit(&json!({ "event": "barge_in" }));
                }
                Heard::Started => {}
                Heard::Utterance(samples) => {
                    self.written += 1;
                    let path = self.dir.join(format!("{}.wav", self.written));
                    if let Err(error) = write_wav(&path, &samples) {
                        report(&error);
                        continue;
                    }
                    let ms = millis(samples.len(), HEAR_RATE);
                    emit(&json!({ "event": "heard", "path": path, "ms": ms }));
                }
            }
        }
    }
}

async fn run() -> Result<()> {
    let args = parse_args(std::env::args().skip(1))?;
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let line = stdin
        .next_line()
        .await?
        .context("stdin closed before the join line")?;
    let join: Join = serde_json::from_str(&line).context("join line")?;
    if join.owner.is_empty() {
        bail!("the join line names no owner");
    }

    let mut options = RoomOptions::default();
    options.auto_subscribe = false;
    let (room, mut events) = Room::connect(&join.url, &join.token, options)
        .await
        .context("join the room")?;
    emit(&json!({
        "event": "joined",
        "room": room.name(),
        "identity": room.local_participant().identity().as_str(),
    }));
    participants(&room);
    let source = publish(&room).await?;
    let (done, mut finished) = mpsc::unbounded_channel();
    let mut player = Player {
        source,
        queue: VecDeque::new(),
        playing: None,
        clips: 0,
        done,
    };
    let record = args
        .record
        .as_deref()
        .map(|path| WavWriter::create(path, HEAR_SPEC))
        .transpose()
        .context("create the record wav")?;
    let mut ear = Ear {
        owner: join.owner,
        dir: join.dir,
        stream: None,
        detector: Detector::new(),
        written: 0,
        record,
    };

    loop {
        tokio::select! {
            line = stdin.next_line() => match line?.as_deref().map(parse_command) {
                None | Some(Command::Quit) => break,
                Some(Command::Say(path)) => match read_wav(&path) {
                    Ok(samples) => player.add(Some(path), samples),
                    Err(error) => report(&error),
                },
                Some(Command::Cue) => player.add(None, cue()),
                Some(Command::Other) => {}
            },
            event = events.recv() => match event {
                None | Some(RoomEvent::Disconnected { .. }) => break,
                Some(RoomEvent::Connected { participants_with_tracks }) => {
                    for (participant, publications) in &participants_with_tracks {
                        for publication in publications {
                            ear.offer(participant, publication);
                        }
                    }
                }
                Some(RoomEvent::ParticipantConnected(_) | RoomEvent::ParticipantDisconnected(_)) => {
                    participants(&room);
                }
                Some(RoomEvent::TrackPublished { publication, participant }) => {
                    ear.offer(&participant, &publication);
                }
                Some(RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), participant, .. }) if ear.owns(&participant) => {
                    emit(&json!({ "event": "participant", "identity": participant.identity().as_str() }));
                    let rate = i32::try_from(HEAR_RATE)?;
                    ear.stream = Some(NativeAudioStream::new(track.rtc_track(), rate, 1));
                }
                Some(_) => {}
            },
            frame = next_frame(ear.stream.as_mut()), if ear.stream.is_some() => match frame {
                Some(frame) => ear.hear(&frame.data, &mut player),
                None => ear.stream = None,
            },
            Some(clip) = finished.recv() => player.finished(clip),
        }
    }

    player.hush();
    if let Some(wav) = ear.record.take() {
        wav.finalize().context("finish the record wav")?;
    }
    room.close().await.context("leave the room")?;
    emit(&json!({ "event": "left" }));
    Ok(())
}

/// Says how many others are in `room`. Their identities may be hashed by
/// the authorization service, so the bot counts them.
fn participants(room: &Room) {
    emit(&json!({ "event": "participants", "count": room.remote_participants().len() }));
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
    use super::*;

    fn args(list: &[&str]) -> Result<Args> {
        parse_args(list.iter().map(ToString::to_string))
    }

    #[test]
    fn parses_record() {
        assert_eq!(
            args(&["--record", "out.wav"]).unwrap(),
            Args {
                record: Some("out.wav".into()),
            }
        );
        assert_eq!(args(&[]).unwrap(), Args::default());
    }

    #[test]
    fn refuses_bad_arguments() {
        assert!(args(&["--record"]).is_err());
        assert!(args(&["--play", "x.wav"]).is_err());
    }

    #[test]
    fn reads_the_lines_of_the_bot() {
        for (line, want) in [
            (r#"{"say":"/d/1.wav"}"#, Command::Say("/d/1.wav".into())),
            (r#"{"cue":"working"}"#, Command::Cue),
            (r#"{"cue":"other"}"#, Command::Other),
            (r#"{"hush":true}"#, Command::Other),
            (r#"{"quit":true}"#, Command::Quit),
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

    fn feed(detector: &mut Detector, audio: &[i16]) -> Vec<Heard> {
        audio.chunks(160).flat_map(|f| detector.push(f)).collect()
    }

    fn lengths(heard: &[Heard]) -> Vec<u32> {
        heard
            .iter()
            .filter_map(|h| match h {
                Heard::Utterance(s) => Some(millis(s.len(), HEAR_RATE)),
                Heard::Started => None,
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
        let heard = feed(&mut detector, &audio);
        assert_eq!(lengths(&heard)[0], MAX_MS);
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

    #[test]
    fn cue_is_two_soft_notes_under_300_ms() {
        let cue = cue();
        assert!(millis(cue.len(), PLAY_RATE) < 300);
        let peak = cue.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((3000..=4000).contains(&peak), "{peak}");
        assert_eq!((cue[0], *cue.last().unwrap()), (0, 0));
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
}
