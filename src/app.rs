//! The bot as the service runs it: settings from the environment, and a
//! loop that outlives failures.

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::bot::{
    AgentSettings, Bot, Deps, MusicMade, Pace, RESTART_EVERY, Record, Sentence, Spoken, TYPING_HOLD,
};
use crate::commands::emoji;
use crate::helper::{self, Calls};
use crate::inbox::{
    self, HookEvent, PollEntry, Prompt, Reaction, StatusEntry, Upload, WakeAsk, WakeEntry,
};
use crate::matrix::{Api as _, As, Http, SyncThreads, post_json};
use crate::seen;
use crate::state::Store;
use crate::voice::{self, Hearing, Speaker, Speaking, Transcriber, Warm};
use crate::wake::{self, Schedule};
use crate::worker::{Jobs, Worker};
use crate::{Error, Result};

/// The longest wait after failures in a row
const BACKOFF_MAX: Duration = Duration::from_mins(1);
/// Bytes of the input of a hook at most
const HOOK_MAX: u64 = 512 * 1024;

pub struct Settings {
    pub homeserver: String,
    pub token: String,
    pub owner: String,
    pub state_path: PathBuf,
    /// Where files from the chat go
    pub files: PathBuf,
    pub name: String,
    pub avatar: Option<PathBuf>,
    pub own_chat_avatar: Option<PathBuf>,
    /// The bot's name before an agent's in the name of the user of its own chat
    pub own_chat_prefix: bool,
    /// The whisper.cpp model and the language it hears
    pub whisper: Option<(String, String)>,
    /// The words that the voice messages hold, one a line
    pub vocabulary: Option<PathBuf>,
    /// The GPU that whisper.cpp uses, by its number
    pub gpu: Option<u32>,
    /// The Silero VAD model with which whisper.cpp hears only speech
    pub vad: Option<PathBuf>,
    /// Mark the words that whisper.cpp is unsure of
    pub mark_unsure: bool,
    /// The unix socket of whisper-server, which keeps the model loaded
    pub whisper_socket: Option<PathBuf>,
    /// The unix socket of the audio.cpp server that speaks
    pub speak_socket: Option<PathBuf>,
    pub agents: Vec<AgentSettings>,
    /// Where `!new` looks for folders
    pub workspace: PathBuf,
    /// The program that carries the audio of a call; none leaves calls
    /// alone
    pub call_helper: Option<PathBuf>,
    /// The authorization service of the media server that a call may name
    pub call_service: Option<String>,
    /// The silence after which what the owner said in a call goes to the
    /// agent, and the same after a text that ends with no full stop
    pub call_silence: Duration,
    pub call_unfinished_silence: Duration,
    /// How far below what the call plays its echo can be heard, in dB
    pub call_echo_coupling: f64,
    /// How long speech well over that echo takes to stop what it plays
    pub call_hush: Duration,
    pub call_keyword: CallKeyword,
    /// The ffmpeg that makes the music of a call of an agent's file
    pub music_ffmpeg: PathBuf,
    /// The local record of the turns; none keeps none
    pub record: Option<Record>,
    /// How long the agents' messages in a chat wait at most while the
    /// owner types there; zero holds none
    pub typing_hold: Duration,
}

/// Keyword mode in a call: the keyword model, the score at which the call
/// hears the keyword, and the quiet that closes the window.
#[derive(Clone, Debug, PartialEq)]
pub struct CallKeyword {
    pub model: Option<PathBuf>,
    pub threshold: f64,
    pub follow_up: Duration,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Settings")
            .field("homeserver", &self.homeserver)
            .field("token", &"***")
            .field("owner", &self.owner)
            .field("state_path", &self.state_path)
            .field("files", &self.files)
            .field("name", &self.name)
            .field("avatar", &self.avatar)
            .field("own_chat_avatar", &self.own_chat_avatar)
            .field("own_chat_prefix", &self.own_chat_prefix)
            .field("whisper", &self.whisper)
            .field("vocabulary", &self.vocabulary)
            .field("gpu", &self.gpu)
            .field("vad", &self.vad)
            .field("mark_unsure", &self.mark_unsure)
            .field("whisper_socket", &self.whisper_socket)
            .field("speak_socket", &self.speak_socket)
            .field("agents", &self.agents)
            .field("workspace", &self.workspace)
            .field("call_helper", &self.call_helper)
            .field("call_service", &self.call_service)
            .field("call_silence", &self.call_silence)
            .field("call_unfinished_silence", &self.call_unfinished_silence)
            .field("call_echo_coupling", &self.call_echo_coupling)
            .field("call_hush", &self.call_hush)
            .field("call_keyword", &self.call_keyword)
            .field("music_ffmpeg", &self.music_ffmpeg)
            .field("record", &self.record)
            .field("typing_hold", &self.typing_hold)
            .finish()
    }
}

/// True for an `https://` URL, or an `http://` one on this host: the
/// token goes in clear text over plain HTTP.
pub(crate) fn safe_url(url: &str) -> bool {
    secure(url, "https", "http")
}

/// True for a `wss://` URL, or a `ws://` one on this host: the token of the
/// media server goes in clear text over plain WebSocket.
pub(crate) fn safe_media_url(url: &str) -> bool {
    secure(url, "wss", "ws")
}

/// True for a URL of the scheme `tls`, or of `plain` on this host. A URL
/// with a user is never safe: what reads as its host may be the user.
fn secure(url: &str, tls: &str, plain: &str) -> bool {
    let Ok(uri) = url.parse::<ureq::http::Uri>() else {
        return false;
    };
    let Some(authority) = uri.authority().filter(|a| !a.as_str().contains('@')) else {
        return false;
    };
    let host = authority.host();
    let host = host
        .strip_prefix('[')
        .and_then(|v6| v6.strip_suffix(']'))
        .unwrap_or(host);
    match uri.scheme_str() {
        Some(scheme) if scheme == tls => true,
        Some(scheme) if scheme == plain => {
            host == "localhost"
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
        _ => false,
    }
}

/// Where the bot keeps files of the chat and what the machine queues for
/// it: `$XDG_CACHE_HOME/herdr-matrix`, else `$HOME/.cache/herdr-matrix`.
#[must_use]
pub fn files_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    // A relative or empty XDG_CACHE_HOME is to be ignored
    env("XDG_CACHE_HOME")
        .filter(|cache| cache.starts_with('/'))
        .map(PathBuf::from)
        .or_else(|| {
            env("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| Path::new(&home).join(".cache"))
        })
        .map(|cache| cache.join("herdr-matrix"))
}

/// The files directory, or why there is none.
fn need_files_dir(env: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf> {
    files_dir(env).ok_or_else(|| Error::Setting("neither XDG_CACHE_HOME nor HOME is set".into()))
}

/// The credential `name` that systemd passes, without the whitespace
/// around it.
///
/// # Errors
/// When `CREDENTIALS_DIRECTORY` is not set, or the credential cannot be
/// read or is empty.
pub(crate) fn credential(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Result<String> {
    let dir = env("CREDENTIALS_DIRECTORY")
        .ok_or_else(|| Error::Setting("CREDENTIALS_DIRECTORY is not set".into()))?;
    let path = Path::new(&dir).join(name);
    let refused = |why: &str| Error::Setting(format!("{}: {why}", path.display()));
    match fs::read_to_string(&path)
        .map_err(|err| refused(&err.to_string()))?
        .trim()
    {
        "" => Err(refused("empty")),
        value => Ok(value.to_owned()),
    }
}

/// The service's settings. The token is `HERDR_MATRIX_TOKEN`, else the
/// credential `token`.
///
/// # Errors
/// When a required setting is missing or one is malformed.
pub fn settings(env: &dyn Fn(&str) -> Option<String>) -> Result<Settings> {
    let need = |name: &str| env(name).ok_or_else(|| Error::Setting(format!("{name} is not set")));
    let homeserver = need("HERDR_MATRIX_HOMESERVER")?;
    if !safe_url(&homeserver) {
        return Err(Error::Setting(format!(
            "HERDR_MATRIX_HOMESERVER {homeserver} is not https://, and not on this host"
        )));
    }
    let state = PathBuf::from(need("HERDR_MATRIX_STATE")?);
    let flag = |name: &str| match env(name).as_deref() {
        None | Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(other) => Err(Error::Setting(format!(
            "{name} {other} is not true or false"
        ))),
    };
    let own_chat_prefix = flag("HERDR_MATRIX_OWN_CHAT_PREFIX")?;
    let path = |name: &str| env(name).filter(|path| !path.is_empty()).map(PathBuf::from);
    let gpu = match env("HERDR_MATRIX_WHISPER_GPU").filter(|gpu| !gpu.is_empty()) {
        None => None,
        Some(gpu) => Some(gpu.parse().map_err(|_| {
            Error::Setting(format!("HERDR_MATRIX_WHISPER_GPU {gpu} is not a number"))
        })?),
    };
    let agents = match env("HERDR_MATRIX_AGENTS") {
        None => Vec::new(),
        Some(path) => fs::read(&path)
            .map_err(|err| err.to_string())
            .and_then(|data| serde_json::from_slice(&data).map_err(|err| err.to_string()))
            .map_err(|err| Error::Setting(format!("HERDR_MATRIX_AGENTS {path}: {err}")))?,
    };
    let call_service = env("HERDR_MATRIX_CALL_SERVICE").filter(|url| !url.is_empty());
    if let Some(url) = call_service.as_deref().filter(|url| !safe_url(url)) {
        return Err(Error::Setting(format!(
            "HERDR_MATRIX_CALL_SERVICE {url} is not https://, and not on this host"
        )));
    }
    let call_helper = path("HERDR_MATRIX_CALL_HELPER");
    if call_helper.is_some() && call_service.is_none() {
        return Err(Error::Setting(
            "HERDR_MATRIX_CALL_HELPER needs HERDR_MATRIX_CALL_SERVICE".into(),
        ));
    }
    let (call_silence, call_unfinished_silence) = call_silences(env)?;
    let call_echo_coupling = echo_coupling(env)?;
    let call_hush = hush(env)?;
    let record = record(env)?;
    let token = match env("HERDR_MATRIX_TOKEN") {
        None if env("CREDENTIALS_DIRECTORY").is_some() => credential(env, "token")?,
        _ => need("HERDR_MATRIX_TOKEN")?,
    };
    Ok(Settings {
        homeserver,
        token,
        owner: need("HERDR_MATRIX_OWNER")?,
        state_path: state.join("matrix-state.json"),
        files: need_files_dir(env)?,
        name: need("HERDR_MATRIX_NAME")?,
        avatar: env("HERDR_MATRIX_AVATAR").map(PathBuf::from),
        own_chat_avatar: env("HERDR_MATRIX_OWN_CHAT_AVATAR").map(PathBuf::from),
        own_chat_prefix,
        whisper: env("HERDR_MATRIX_WHISPER_MODEL").map(|model| {
            (
                model,
                env("HERDR_MATRIX_WHISPER_LANGUAGE").unwrap_or_else(|| "auto".into()),
            )
        }),
        vocabulary: path("HERDR_MATRIX_WHISPER_VOCABULARY"),
        gpu,
        vad: path("HERDR_MATRIX_WHISPER_VAD"),
        mark_unsure: flag("HERDR_MATRIX_WHISPER_MARK_UNSURE")?,
        whisper_socket: path("HERDR_MATRIX_WHISPER_SOCKET"),
        speak_socket: path("HERDR_MATRIX_SPEAK_SOCKET"),
        agents,
        workspace: env("HERDR_MATRIX_WORKSPACE")
            .filter(|dir| !dir.is_empty())
            .map_or_else(
                || Path::new(&env("HOME").unwrap_or_default()).join("Workspace"),
                PathBuf::from,
            ),
        call_helper,
        call_service,
        call_silence,
        call_unfinished_silence,
        call_echo_coupling,
        call_hush,
        call_keyword: keyword(env)?,
        music_ffmpeg: env("HERDR_MATRIX_MUSIC_FFMPEG")
            .filter(|path| !path.is_empty())
            .map_or_else(|| PathBuf::from("ffmpeg"), PathBuf::from),
        record,
        typing_hold: typing_hold(env)?,
    })
}

/// How long the agents' messages wait at most while the owner types: whole
/// seconds, 0 for none.
fn typing_hold(env: &dyn Fn(&str) -> Option<String>) -> Result<Duration> {
    match env("HERDR_MATRIX_TYPING_HOLD").filter(|secs| !secs.is_empty()) {
        None => Ok(TYPING_HOLD),
        Some(secs) => secs.parse().map(Duration::from_secs).map_err(|_| {
            Error::Setting(format!(
                "HERDR_MATRIX_TYPING_HOLD {secs} is not a whole number of seconds"
            ))
        }),
    }
}

/// The record of the turns: its directory, an absolute path, and
/// the days it keeps a line, a whole number above 0.
///
/// # Errors
/// When the directory is not absolute, or the days are no such number, or
/// come without a directory.
fn record(env: &dyn Fn(&str) -> Option<String>) -> Result<Option<Record>> {
    let dir = env("HERDR_MATRIX_RECORD").filter(|dir| !dir.is_empty());
    let days = env("HERDR_MATRIX_RECORD_KEEP_DAYS").filter(|days| !days.is_empty());
    let keep_days = match &days {
        None => None,
        Some(days) => Some(days.parse().ok().filter(|d| *d > 0).ok_or_else(|| {
            Error::Setting(format!(
                "HERDR_MATRIX_RECORD_KEEP_DAYS {days} is not a whole number of days above 0"
            ))
        })?),
    };
    match dir {
        Some(dir) if !dir.starts_with('/') => Err(Error::Setting(format!(
            "HERDR_MATRIX_RECORD {dir} is not an absolute path"
        ))),
        Some(dir) => Ok(Some(Record {
            dir: dir.into(),
            keep_days,
        })),
        None if days.is_some() => Err(Error::Setting(
            "HERDR_MATRIX_RECORD_KEEP_DAYS needs HERDR_MATRIX_RECORD".into(),
        )),
        None => Ok(None),
    }
}

/// The silence after which what the owner said in a call goes to the
/// agent, and the same after a text that ends with no full stop.
///
/// # Errors
/// When one is not seconds within the bounds, or the second is shorter.
fn call_silences(env: &dyn Fn(&str) -> Option<String>) -> Result<(Duration, Duration)> {
    let silence = |name: &str, default: Duration| match env(name).filter(|s| !s.is_empty()) {
        None => Ok(default),
        Some(secs) => secs
            .parse()
            .ok()
            .and_then(|s| Duration::try_from_secs_f64(s).ok())
            .filter(|d| (helper::UTTERANCE_END..=helper::SILENCE_MAX).contains(d))
            .ok_or_else(|| {
                Error::Setting(format!(
                    "{name} {secs} is not seconds from {} to {}",
                    helper::UTTERANCE_END.as_secs_f64(),
                    helper::SILENCE_MAX.as_secs()
                ))
            }),
    };
    let done = silence("HERDR_MATRIX_CALL_SILENCE", helper::SILENCE)?;
    let unfinished = silence(
        "HERDR_MATRIX_CALL_UNFINISHED_SILENCE",
        helper::UNFINISHED_SILENCE.max(done),
    )?;
    if unfinished < done {
        return Err(Error::Setting(
            "HERDR_MATRIX_CALL_UNFINISHED_SILENCE is shorter than HERDR_MATRIX_CALL_SILENCE".into(),
        ));
    }
    Ok((done, unfinished))
}

/// How far below what the call plays its echo can be heard, in dB.
///
/// # Errors
/// When it is not a number from `ECHO_COUPLING_MIN` to `ECHO_COUPLING_MAX`.
fn echo_coupling(env: &dyn Fn(&str) -> Option<String>) -> Result<f64> {
    let name = "HERDR_MATRIX_CALL_ECHO_COUPLING";
    let Some(db) = env(name).filter(|s| !s.is_empty()) else {
        return Ok(helper::ECHO_COUPLING);
    };
    db.parse()
        .ok()
        .filter(|db| (helper::ECHO_COUPLING_MIN..=helper::ECHO_COUPLING_MAX).contains(db))
        .ok_or_else(|| {
            Error::Setting(format!(
                "{name} {db} is not dB from {} to {}",
                helper::ECHO_COUPLING_MIN,
                helper::ECHO_COUPLING_MAX
            ))
        })
}

/// How long speech well over the echo of a call takes to stop what it
/// plays, in seconds.
///
/// # Errors
/// When it is not seconds from `HUSH_MIN` to `HUSH_MAX`.
fn hush(env: &dyn Fn(&str) -> Option<String>) -> Result<Duration> {
    let name = "HERDR_MATRIX_CALL_HUSH";
    let Some(secs) = env(name).filter(|s| !s.is_empty()) else {
        return Ok(helper::HUSH);
    };
    secs.parse()
        .ok()
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
        .filter(|d| (helper::HUSH_MIN..=helper::HUSH_MAX).contains(d))
        .ok_or_else(|| {
            Error::Setting(format!(
                "{name} {secs} is not seconds from {} to {}",
                helper::HUSH_MIN.as_secs_f64(),
                helper::HUSH_MAX.as_secs_f64()
            ))
        })
}

/// The keyword model of a call, an absolute path; the score at which the
/// call hears the keyword, from 0 to 1; and the quiet in seconds that
/// closes the window of keyword mode.
///
/// # Errors
/// When one is set and not such.
fn keyword(env: &dyn Fn(&str) -> Option<String>) -> Result<CallKeyword> {
    let set = |name: &str| env(name).filter(|s| !s.is_empty());
    let model = match set("HERDR_MATRIX_CALL_KEYWORD_MODEL") {
        Some(path) if !path.starts_with('/') => {
            return Err(Error::Setting(format!(
                "HERDR_MATRIX_CALL_KEYWORD_MODEL {path} is not an absolute path"
            )));
        }
        path => path.map(PathBuf::from),
    };
    let name = "HERDR_MATRIX_CALL_KEYWORD_THRESHOLD";
    let threshold = match set(name) {
        None => helper::KEYWORD_THRESHOLD,
        Some(value) => value
            .parse()
            .ok()
            .filter(|t| (0.0..=1.0).contains(t))
            .ok_or_else(|| Error::Setting(format!("{name} {value} is not from 0 to 1")))?,
    };
    let name = "HERDR_MATRIX_CALL_FOLLOW_UP";
    let follow_up = match set(name) {
        None => helper::FOLLOW_UP,
        Some(secs) => secs
            .parse()
            .ok()
            .and_then(|s| Duration::try_from_secs_f64(s).ok())
            .filter(|d| (helper::FOLLOW_UP_MIN..=helper::FOLLOW_UP_MAX).contains(d))
            .ok_or_else(|| {
                Error::Setting(format!(
                    "{name} {secs} is not seconds from {} to {}",
                    helper::FOLLOW_UP_MIN.as_secs(),
                    helper::FOLLOW_UP_MAX.as_secs()
                ))
            })?,
    };
    Ok(CallKeyword {
        model,
        threshold,
        follow_up,
    })
}

/// The bot as the service's environment sets it up. The
/// `herdr-matrix-models` service fetches the whisper model, and until it is
/// there, voice messages are refused; until the voice server listens, no
/// answer is spoken. The syncs, the lines of a call's helper, its voice
/// and its whisper run on threads of their own, which send `wake` when
/// they bring something.
///
/// # Errors
/// When a setting is missing or malformed, or the state cannot be read.
pub fn from_env(env: &dyn Fn(&str) -> Option<String>, wake: &Sender<()>) -> Result<Bot> {
    let s = settings(env)?;
    let calls = calls_by(&s, wake);
    let mut deps = Deps {
        owner: s.owner,
        inbox: Some(s.files.join("prompts")),
        uploads: Some(s.files.join("uploads")),
        reactions: Some(s.files.join("reactions")),
        events: Some(s.files.join("events")),
        wakes: Some(s.files.join("wakes")),
        status: Some(s.files.join("status")),
        poll: Some(s.files.join("polls")),
        files: s.files,
        name: Some(s.name),
        avatar: s.avatar,
        own_chat_avatar: s.own_chat_avatar,
        own_chat_prefix: s.own_chat_prefix,
        agents: s.agents,
        workspace: s.workspace,
        record: s.record,
        typing_hold: s.typing_hold,
        ..Deps::default()
    };
    // The transcriber's journal is the bot's
    let log: Rc<dyn Fn(&str)> = Rc::from(std::mem::replace(&mut deps.log, Box::new(|_| {})));
    deps.log = Box::new({
        let log = Rc::clone(&log);
        move |line| log(line)
    });
    if let Some((model, language)) = s.whisper {
        let work = deps.files.join("hear");
        let (gpu, vad, mark_unsure) = (s.gpu, s.vad, s.mark_unsure);
        // One for the call's thread and the bot's: the server hears one run
        // at a time
        let warm = s.whisper_socket.map(|socket| Arc::new(Warm::new(socket)));
        let hearing = move || Hearing {
            gpu,
            vad: vad.clone(),
            mark_unsure,
            work: work.clone(),
            warm: warm.clone(),
            ..Hearing::default()
        };
        let log = Rc::clone(&log);
        let model = std::path::PathBuf::from(model);
        deps.hear_ready = Box::new({
            let model = model.clone();
            move || model.exists()
        });
        let (calls, call_model, call_language) = (hearing.clone(), model.clone(), language.clone());
        let vocabulary = s.vocabulary.clone();
        deps.hear = Some(Box::new(Worker::spawn(
            wake.clone(),
            move || {
                let transcriber = Transcriber::new(
                    calls(),
                    call_model.clone(),
                    call_language.clone(),
                    vocabulary.clone(),
                    |line| eprintln!("{line}"),
                );
                move |path: PathBuf| {
                    let started = Instant::now();
                    let heard = transcriber.hear(&path, true);
                    (heard, started.elapsed().as_secs_f64())
                }
            },
            |why| (Err(Error::Tool(format!("whisper: {why}"))), 0.0),
        )));
        let transcriber = Transcriber::new(hearing(), model, language, s.vocabulary, move |line| {
            log(line);
        });
        deps.transcribe = Some(Box::new(move |path, whole| transcriber.hear(path, whole)));
    }
    if let Some(socket) = s.speak_socket {
        speak_by(&mut deps, socket, wake);
    }
    if let Some((calls, music)) = calls {
        deps.calls = Some(calls);
        deps.music = Some(music);
    }
    let store = Store::new(s.state_path);
    let state = store.load(&*deps.log)?;
    Ok(Bot::new(
        Box::new(Http::new(&s.homeserver, &s.token)),
        Box::new(SyncThreads::http(&s.homeserver, &s.token, wake.clone())),
        store,
        state,
        deps,
    ))
}

/// The calls the owner starts, as the settings `s` set them, with the
/// music of a call; none without a call's helper and authorization
/// service. The lines of a helper and the music send `wake`.
fn calls_by(s: &Settings, wake: &Sender<()>) -> Option<(Calls, Box<dyn Jobs<PathBuf, MusicMade>>)> {
    let (Some(program), Some(service)) = (s.call_helper.clone(), s.call_service.clone()) else {
        return None;
    };
    let (homeserver, token) = (s.homeserver.clone(), s.token.clone());
    let music = music_by(s.music_ffmpeg.clone(), wake);
    let wake = wake.clone();
    let calls = Calls {
        service,
        post: Box::new(post_json),
        start: Box::new(move |first| helper::spawn(&program, first, wake.clone())),
        keep: Box::new(move |id, user| {
            let mut http = Http::new(&homeserver, &token);
            let (id, user) = (id.to_owned(), user.map(str::to_owned));
            helper::keep_alive(RESTART_EVERY, move || {
                http.delayed(&id, user.as_deref().map_or(As::Bot, As::User), "restart")
            })
        }),
        silence: s.call_silence,
        unfinished_silence: s.call_unfinished_silence,
        echo_coupling: s.call_echo_coupling,
        hush: s.call_hush,
        keyword_model: s.call_keyword.model.clone(),
        keyword_threshold: s.call_keyword.threshold,
        follow_up: s.call_keyword.follow_up,
    };
    Some((calls, music))
}

/// The voice of the calls: its thread, and the jobs that began to stream
/// into their files.
struct Voice {
    worker: Worker<(u64, Sentence), Spoken>,
    begun: Receiver<(u64, f64)>,
}

impl Jobs<Sentence, Spoken> for Voice {
    fn start(&mut self, id: u64, sentence: Sentence) {
        self.worker.start(id, (id, sentence));
    }

    fn drop_jobs(&mut self, ids: &[u64]) {
        self.worker.drop_jobs(ids);
    }

    fn done(&mut self) -> Vec<(u64, Spoken)> {
        self.worker.done()
    }

    fn begun(&mut self) -> Vec<(u64, f64)> {
        self.begun.try_iter().collect()
    }
}

/// Speaks by the voice server on `socket`: a voice message in the step,
/// and the sentences of a call on a thread of its own, which sends `wake`
/// after each, and once a sentence that streams holds its first audio.
fn speak_by(deps: &mut Deps, socket: PathBuf, wake: &Sender<()>) {
    let main = Speaker::new(
        Speaking::default(),
        socket.clone(),
        deps.files.join("speech"),
    );
    let speaker = main.clone();
    let (starts, begun) = std::sync::mpsc::channel();
    let woken = wake.clone();
    let worker = Worker::spawn(
        wake.clone(),
        move || {
            let (calls, starts, wake) = (speaker.clone(), starts.clone(), woken.clone());
            move |(id, (sentence, file)): (u64, Sentence)| {
                let started = Instant::now();
                let spoken = match file {
                    None => calls.speak(&sentence, voice::Audio::Wav),
                    Some(file) => calls
                        .speak_into(&sentence, &file, || {
                            let _ = starts.send((id, started.elapsed().as_secs_f64()));
                            let _ = wake.send(());
                        })
                        .map(|ms| (Vec::new(), ms)),
                };
                (spoken, started.elapsed().as_secs_f64())
            }
        },
        |why| (Err(Error::Tool(format!("voice: {why}"))), 0.0),
    );
    deps.voice = Some(Box::new(Voice { worker, begun }));
    deps.speak = Some(Box::new(move |text, audio| main.speak(text, audio)));
    deps.speak_ready = Box::new(move || voice::ready(&socket));
}

/// Makes the music of a call with `ffmpeg` on a thread of its own, which
/// sends `wake` after each.
fn music_by(ffmpeg: PathBuf, wake: &Sender<()>) -> Box<dyn Jobs<PathBuf, MusicMade>> {
    Box::new(Worker::spawn(
        wake.clone(),
        move || {
            let ffmpeg = ffmpeg.clone();
            move |copy: PathBuf| voice::music(&ffmpeg, &copy, voice::MUSIC_TIMEOUT)
        },
        |why| Err(Error::Tool(format!("ffmpeg: {why}"))),
    ))
}

/// The agent a prompt is for: the one a name or pane id names, or the
/// one working in a directory.
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    Agent(&'a str),
    Cwd(&'a str),
}

/// Queues a prompt for the running bot, which hands it to the agent
/// `target` names; the path of its file.
///
/// # Errors
/// When the target or the text is empty, when neither `XDG_CACHE_HOME` nor
/// `HOME` is set, or when the file cannot be written.
pub fn queue_prompt(
    env: &dyn Fn(&str) -> Option<String>,
    target: Target,
    text: &str,
) -> Result<PathBuf> {
    let (Target::Agent(named) | Target::Cwd(named)) = target;
    if named.is_empty() || text.is_empty() {
        return Err(Error::Setting(
            "the agent and the text must not be empty".into(),
        ));
    }
    let files = need_files_dir(env)?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    inbox::queue(
        &files.join("prompts"),
        &Prompt {
            agent: match target {
                Target::Agent(agent) => agent.to_owned(),
                Target::Cwd(_) => String::new(),
            },
            text: text.to_owned(),
            at,
            cwd: match target {
                Target::Agent(_) => None,
                Target::Cwd(dir) => Some(dir.to_owned()),
            },
        },
    )
}

/// Queues a file for the running bot, which posts it in the chat of the
/// agent in the pane `HERDR_PANE_ID` names; the path of its entry. In a
/// confined agent's sandbox, `HERDR_MATRIX_UPLOADS` is the agent's own
/// queue, which names the agent. The file is read here, in the caller's
/// process.
///
/// # Errors
/// When neither `HERDR_MATRIX_UPLOADS` nor `HERDR_PANE_ID` is set, when
/// `path` is not a regular file or is empty, when neither `XDG_CACHE_HOME`
/// nor `HOME` is set, or when the copy cannot be written.
pub fn queue_file(
    env: &dyn Fn(&str) -> Option<String>,
    path: &Path,
    caption: &str,
) -> Result<PathBuf> {
    queue_copy(env, path, caption, false)
}

/// Queues an audio file for the running bot, which plays it in the call
/// of the agent, as `queue_file` queues a file to post.
///
/// # Errors
/// As `queue_file`, and when the file is larger than
/// [`crate::voice::AUDIO_MAX`].
pub fn queue_play(
    env: &dyn Fn(&str) -> Option<String>,
    path: &Path,
    caption: &str,
) -> Result<PathBuf> {
    queue_copy(env, path, caption, true)
}

/// `queue_file`, or with `play`, `queue_play`.
fn queue_copy(
    env: &dyn Fn(&str) -> Option<String>,
    path: &Path,
    caption: &str,
    play: bool,
) -> Result<PathBuf> {
    let command = if play { "play" } else { "send" };
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_UPLOADS", command)?;
    let refused = |why: &str| Error::Refused(format!("{}: {why}", path.display()));
    // Opening a FIFO would wait for a writer
    if !fs::metadata(path)
        .map_err(|err| refused(&err.to_string()))?
        .is_file()
    {
        return Err(refused("not a regular file"));
    }
    let mut file = fs::File::open(path).map_err(|err| refused(&err.to_string()))?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(refused("not a regular file"));
    }
    if meta.len() == 0 {
        return Err(refused("empty"));
    }
    if play && meta.len() > crate::voice::AUDIO_MAX {
        let most = crate::voice::AUDIO_MAX >> 20;
        return Err(refused(&format!("larger than {most} MiB")));
    }
    let name = path
        .file_name()
        .ok_or_else(|| refused("not a regular file"))?
        .to_string_lossy()
        .into_owned();
    let dir = match own {
        Some(dir) => dir,
        None => need_files_dir(env)?.join("uploads"),
    };
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    inbox::queue_upload(
        &dir,
        &Upload {
            pane,
            name,
            caption: Some(caption.to_owned()).filter(|c| !c.is_empty()),
            at,
            play,
        },
        &mut file,
    )
}

/// Queues a reaction for the running bot, which puts `key`, or with none
/// clears the reaction, on the newest message of the owner that the agent
/// in the pane `HERDR_PANE_ID` names got; with `to`, on the newest whose
/// text holds those words. In a confined agent's sandbox,
/// `HERDR_MATRIX_REACTIONS` is the agent's own queue, which names the
/// agent. The path of its entry.
///
/// # Errors
/// When `key` is not an emoji, when neither `HERDR_MATRIX_REACTIONS` nor
/// `HERDR_PANE_ID` is set, when neither `XDG_CACHE_HOME` nor `HOME` is set,
/// or when the entry cannot be written.
pub fn queue_reaction(
    env: &dyn Fn(&str) -> Option<String>,
    key: Option<&str>,
    to: Option<&str>,
) -> Result<PathBuf> {
    if let Some(key) = key.filter(|key| !emoji(key)) {
        return Err(Error::Refused(format!("{key}: not an emoji")));
    }
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_REACTIONS", "react")?;
    let dir = match own {
        Some(dir) => dir,
        None => need_files_dir(env)?.join("reactions"),
    };
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    inbox::queue_reaction(
        &dir,
        &Reaction {
            pane,
            key: key.map(str::to_owned),
            to: to.map(str::to_owned),
            at,
        },
    )
}

/// Queues a status for the running bot, which posts `text` as the status
/// of the agent in the pane `HERDR_PANE_ID` names, pinned in its chat, or
/// with none clears it. In a confined agent's sandbox, `HERDR_MATRIX_STATUS`
/// is the agent's own queue, which names the agent. The path of its entry.
///
/// # Errors
/// When the text cannot be a status, when neither `HERDR_MATRIX_STATUS`
/// nor `HERDR_PANE_ID` is set, when neither `XDG_CACHE_HOME` nor `HOME` is
/// set, or when the entry cannot be written.
pub fn queue_status(env: &dyn Fn(&str) -> Option<String>, text: Option<&str>) -> Result<PathBuf> {
    let text = text.map(wake::checked_text).transpose()?;
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_STATUS", "status")?;
    let dir = match own {
        Some(dir) => dir,
        None => need_files_dir(env)?.join("status"),
    };
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    inbox::queue_status(&dir, &StatusEntry { pane, text, at })
}

/// Queues a poll for the running bot, which posts `question` with
/// `options` in the chat of the agent in the pane `HERDR_PANE_ID` names.
/// In a confined agent's sandbox, `HERDR_MATRIX_POLLS` is the agent's own
/// queue, which names the agent. The path of its entry.
///
/// # Errors
/// When the question and options cannot be a poll, when neither
/// `HERDR_MATRIX_POLLS` nor `HERDR_PANE_ID` is set, when neither
/// `XDG_CACHE_HOME` nor `HOME` is set, or when the entry cannot be written.
pub fn queue_poll(
    env: &dyn Fn(&str) -> Option<String>,
    question: &str,
    options: &[String],
) -> Result<PathBuf> {
    let (question, options) = crate::bot::checked_poll(question, options)?;
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_POLLS", "poll")?;
    let dir = match own {
        Some(dir) => dir,
        None => need_files_dir(env)?.join("polls"),
    };
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let entry = PollEntry {
        pane,
        question,
        options,
        at,
    };
    inbox::queue_poll(&dir, &entry)
}

/// What `herdr-matrix wake` asks: a wake at the next time of a calendar
/// expression, or at each, with its text; the list of the wakes; or the
/// cancel of the wake of an id.
#[derive(Clone, Copy, Debug)]
pub enum WakeCommand<'a> {
    Set(Schedule, &'a str, &'a str),
    List,
    Cancel(&'a str),
}

/// Does what `herdr-matrix wake` asks of the running bot, for the agent in
/// the pane `HERDR_PANE_ID` names. In a confined agent's sandbox,
/// `HERDR_MATRIX_WAKES` is the agent's own queue, which names the agent.
/// A wake or a cancel goes to the queue; the bot takes it at its next
/// poll. What to say.
///
/// # Errors
/// When the calendar expression or the text cannot be a wake, as far as
/// systemd-analyze here tells; when neither `HERDR_MATRIX_WAKES` nor
/// `HERDR_PANE_ID` is set; when neither `XDG_CACHE_HOME` nor `HOME` is set;
/// or when the entry cannot be written or the list cannot be read.
pub fn wake(env: &dyn Fn(&str) -> Option<String>, command: WakeCommand) -> Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    if let WakeCommand::Set(schedule, calendar, text) = command {
        // The bot checks again: a systemd-analyze that is not here checks
        // nothing
        match wake::check(schedule, calendar, text, &wake::times, now) {
            Err(Error::Io(_) | Error::Tool(_)) | Ok(_) => {}
            Err(err) => return Err(err),
        }
    }
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_WAKES", "wake")?;
    let shared = own.is_none();
    let dir = match own {
        Some(dir) => dir,
        None => need_files_dir(env)?.join("wakes"),
    };
    let (id, ask) = match command {
        WakeCommand::List => return wake_list(&dir, shared),
        WakeCommand::Cancel(id) => (id.to_owned(), WakeAsk::Cancel),
        WakeCommand::Set(schedule, calendar, text) => (
            wake::new_id(),
            WakeAsk::Set {
                schedule,
                calendar: calendar.to_owned(),
                text: wake::clean_text(text),
            },
        ),
    };
    let set = matches!(ask, WakeAsk::Set { .. });
    inbox::queue_wake(
        &dir,
        &WakeEntry {
            pane,
            id: id.clone(),
            ask,
            at: now,
        },
    )?;
    Ok(if set {
        format!(
            "Wake {id} queued. The bot sets it within a few seconds: `herdr-matrix wake list` shows it then."
        )
    } else {
        format!(
            "Cancel of wake {id} queued. `herdr-matrix wake list` shows the wakes after the bot takes it."
        )
    })
}

/// The wakes and the refused entries that the list in `dir` holds, a line
/// each. Of a `shared` list, the wakes of the deepest folder that holds
/// the working directory; without one, a line that says so, then the
/// wakes of the other agents with their folders, under a heading.
///
/// # Errors
/// When the list cannot be read.
fn wake_list(dir: &Path, shared: bool) -> Result<String> {
    let list: wake::List = match fs::read(dir.join(wake::LIST)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => wake::List::default(),
        read => serde_json::from_slice(&read?)?,
    };
    let here = std::env::current_dir().unwrap_or_default();
    let own = list
        .wakes
        .iter()
        .map(|w| Path::new(&w.cwd))
        .filter(|cwd| here.starts_with(cwd))
        .max_by_key(|cwd| cwd.components().count());
    let others = shared && own.is_none();
    let wakes: Vec<&wake::Wake> = list
        .wakes
        .iter()
        .filter(|w| !shared || own.is_none_or(|own| Path::new(&w.cwd) == own))
        .collect();
    let times = wake::local(&wakes.iter().map(|w| w.next).collect::<Vec<_>>());
    let mut lines: Vec<String> = wakes
        .iter()
        .zip(times)
        .map(|(w, next)| {
            let folder = if others {
                format!(" in {}", w.cwd)
            } else {
                String::new()
            };
            let (id, how, calendar, text) = (&w.id, w.schedule.word(), &w.calendar, &w.text);
            format!("{id}: {how} {calendar}, next {next}{folder}: {text}")
        })
        .collect();
    if others && !lines.is_empty() {
        lines.insert(0, "Wakes of other agents:".into());
    }
    if others {
        lines.insert(0, "No wakes for this folder.".into());
    } else if lines.is_empty() {
        lines.push("No wakes.".into());
    }
    lines.extend(
        list.refused
            .iter()
            .map(|r| format!("Refused {}: {}", r.id, r.why)),
    );
    Ok(lines.join("\n"))
}

/// What `herdr-matrix owner seen` prints: what the bot saw of the owner
/// in the chat of the agent in the pane `HERDR_PANE_ID` names, from the
/// file the bot writes for it. In a confined agent's sandbox,
/// `HERDR_MATRIX_SEEN` is that file. Without the file, each source is
/// unknown.
///
/// # Errors
/// When neither `HERDR_MATRIX_SEEN` nor `HERDR_PANE_ID` is set, when the
/// pane id cannot be a file name, when neither `XDG_CACHE_HOME` nor `HOME`
/// is set, or when the file cannot be read.
pub fn owner_seen(env: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_SEEN", "owner seen")?;
    let path = if let Some(file) = own {
        file
    } else {
        let name = seen::pane_file(&pane)
            .ok_or_else(|| Error::Refused(format!("{pane}: not a pane id")))?;
        need_files_dir(env)?.join(seen::DIR).join(name)
    };
    let file: Option<seen::File> = match fs::read(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        read => Some(serde_json::from_slice(&read?)?),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    Ok(seen::show(file.as_ref(), now))
}

/// Queues the event of a hook of Claude Code for the running bot, from
/// the hook's JSON in `input`; the path of its entry, none for a hook the
/// bot does not take. The event is of the pane `HERDR_PANE_ID` names; in a
/// confined agent's sandbox, `HERDR_MATRIX_EVENTS` is the agent's own
/// queue, which names the agent.
///
/// # Errors
/// When `input` is longer than `HOOK_MAX` or not JSON, when neither
/// `HERDR_MATRIX_EVENTS` nor `HERDR_PANE_ID` is set, when neither
/// `XDG_CACHE_HOME` nor `HOME` is set, or when the entry cannot be written.
pub fn queue_hook(
    env: &dyn Fn(&str) -> Option<String>,
    input: &mut impl Read,
) -> Result<Option<PathBuf>> {
    let mut data = Vec::new();
    input.take(HOOK_MAX + 1).read_to_end(&mut data)?;
    if data.len() as u64 > HOOK_MAX {
        // Claude Code writes the whole input; a closed pipe would fail it
        std::io::copy(input, &mut std::io::sink())?;
        return Err(Error::Refused(format!(
            "the input of the hook is longer than {} KiB",
            HOOK_MAX >> 10
        )));
    }
    let input: serde_json::Value = serde_json::from_slice(&data)?;
    let (own, pane) = queue_owner(env, "HERDR_MATRIX_EVENTS", "hook")?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let Some(event) = HookEvent::of(&input, &pane, at) else {
        return Ok(None);
    };
    let dir = match own {
        Some(dir) => dir,
        None => need_files_dir(env)?.join("events"),
    };
    inbox::queue_event(&dir, &event).map(Some)
}

/// The agent's own queue that `variable` names, in a confined agent's
/// sandbox, with no pane; else no queue and the pane `HERDR_PANE_ID` names,
/// for the shared queue.
///
/// # Errors
/// When neither is set: `command` works only in a herdr pane.
fn queue_owner(
    env: &dyn Fn(&str) -> Option<String>,
    variable: &str,
    command: &str,
) -> Result<(Option<PathBuf>, String)> {
    if let Some(own) = env(variable).filter(|dir| !dir.is_empty()) {
        return Ok((Some(PathBuf::from(own)), String::new()));
    }
    let pane = env("HERDR_PANE_ID")
        .filter(|pane| !pane.is_empty())
        .ok_or_else(|| {
            Error::Refused(format!(
                "{command} works only in a herdr pane: HERDR_PANE_ID is not set"
            ))
        })?;
    Ok((None, pane))
}

/// How often a nap looks whether to stop
const NAP_STEP: Duration = Duration::from_millis(50);

/// Sleeps for `wait`, or until `woken` gets a wake or `stop` is set; false
/// once it is.
pub fn nap(wait: Duration, stop: &AtomicBool, woken: &Receiver<()>) -> bool {
    let until = Instant::now() + wait;
    while !stop.load(Ordering::SeqCst) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        match woken.recv_timeout(left.min(NAP_STEP)) {
            Ok(()) => {
                woken.try_iter().for_each(drop);
                return !stop.load(Ordering::SeqCst);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(left.min(NAP_STEP)),
        }
    }
    false
}

/// Ticks until `wait` says stop. Between two ticks it waits as `pace` says,
/// and steps after each wait that the tick is not due at. After failures
/// in a row the next tick waits longer; the steps go on. `clock` is the
/// time since a fixed start.
pub fn serve(
    tick: &mut dyn FnMut() -> Result<()>,
    step: &mut dyn FnMut(),
    pace: &mut dyn FnMut() -> Pace,
    log: &dyn Fn(&str),
    wait: &mut dyn FnMut(Duration) -> bool,
    clock: &dyn Fn() -> Duration,
) {
    let mut failures: u32 = 0;
    loop {
        let started = clock();
        let backoff = match tick() {
            Ok(()) => {
                failures = 0;
                Duration::ZERO
            }
            Err(err) => {
                failures = failures.saturating_add(1);
                log(&format!("error: {err}"));
                Duration::from_secs(1 << failures.min(6)).min(BACKOFF_MAX)
            }
        };
        let left = |pace: Pace| {
            pace.tick
                .max(backoff)
                .saturating_sub(clock().saturating_sub(started))
        };
        loop {
            let now = pace();
            let until_tick = left(now);
            if until_tick.is_zero() {
                break;
            }
            if !wait(now.step.map_or(until_tick, |next| next.min(until_tick))) {
                return;
            }
            if !left(pace()).is_zero() {
                step();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::MIN_TICK;
    use crate::testutil::TempDir;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::fs;

    fn env(dir: &Path, extra: &[(&str, String)]) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = [
            (
                "HERDR_MATRIX_HOMESERVER",
                "https://m.example.org".to_owned(),
            ),
            ("HERDR_MATRIX_TOKEN", "tok".to_owned()),
            ("HERDR_MATRIX_OWNER", "@alice:example.org".to_owned()),
            ("HERDR_MATRIX_STATE", dir.display().to_string()),
            ("HERDR_MATRIX_NAME", "Claude".to_owned()),
            ("HOME", dir.display().to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        env.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
        env
    }

    #[test]
    fn bare_settings() {
        let dir = TempDir::new();
        let env = env(dir.path(), &[]);
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(s.state_path, dir.path().join("matrix-state.json"));
        assert_eq!(
            (s.owner.as_str(), s.name.as_str()),
            ("@alice:example.org", "Claude")
        );
        assert_eq!((s.whisper, s.own_chat_avatar, s.avatar), (None, None, None));
        assert_eq!((s.vad, s.mark_unsure), (None, true));
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert!(bot.deps().transcribe.is_none() && bot.deps().own_chat_avatar.is_none());
        assert!(s.speak_socket.is_none() && bot.deps().speak.is_none());
        assert!(bot.deps().voice.is_none() && bot.deps().hear.is_none());
        assert!(bot.deps().calls.is_none());
    }

    #[test]
    fn calls_need_the_helper_and_a_safe_service() {
        let dir = TempDir::new();
        let env = env(
            dir.path(),
            &[
                ("HERDR_MATRIX_CALL_HELPER", "/bin/helper".into()),
                ("HERDR_MATRIX_CALL_SERVICE", "https://rtc.e.org/jwt".into()),
            ],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        let calls = bot.deps().calls.as_ref().expect("calls on");
        assert_eq!(calls.service, "https://rtc.e.org/jwt");
        let env = self::env(
            dir.path(),
            &[("HERDR_MATRIX_CALL_HELPER", "/bin/helper".into())],
        );
        let err = settings(&|k| env.get(k).cloned()).expect_err("no service");
        assert!(matches!(err, Error::Setting(_)), "{err}");
        assert_eq!(
            err.to_string(),
            "HERDR_MATRIX_CALL_HELPER needs HERDR_MATRIX_CALL_SERVICE"
        );
        let env = self::env(
            dir.path(),
            &[("HERDR_MATRIX_CALL_SERVICE", "https://rtc.e.org/jwt".into())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert!(bot.deps().calls.is_none());
        let env = self::env(
            dir.path(),
            &[
                ("HERDR_MATRIX_CALL_HELPER", "/bin/helper".into()),
                ("HERDR_MATRIX_CALL_SERVICE", "http://rtc.e.org/jwt".into()),
            ],
        );
        let err = settings(&|k| env.get(k).cloned()).expect_err("plain http");
        assert_eq!(
            err.to_string(),
            "HERDR_MATRIX_CALL_SERVICE http://rtc.e.org/jwt is not https://, and not on this host"
        );
    }

    #[test]
    fn music_is_made_by_the_ffmpeg_that_is_set() {
        let dir = TempDir::new();
        let unset = env(dir.path(), &[]);
        let s = settings(&|k| unset.get(k).cloned()).expect("settings");
        assert_eq!(s.music_ffmpeg, PathBuf::from("ffmpeg"));
        let set = env(
            dir.path(),
            &[("HERDR_MATRIX_MUSIC_FFMPEG", "/nix/store/x-ffmpeg".into())],
        );
        let s = settings(&|k| set.get(k).cloned()).expect("settings");
        assert_eq!(s.music_ffmpeg, PathBuf::from("/nix/store/x-ffmpeg"));
    }

    #[test]
    fn bot_in_calls_makes_music_with_the_ffmpeg_that_is_set() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new();
        // A wav head and 1 s of 48 kHz mono 16-bit
        let ffmpeg = dir.path().join("music-ffmpeg");
        fs::write(
            &ffmpeg,
            "#!/bin/sh\nfor a; do out=$a; done; head -c 96044 /dev/zero > \"$out\"\n",
        )
        .expect("write");
        fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).expect("chmod");
        let env = env(
            dir.path(),
            &[
                ("HERDR_MATRIX_CALL_HELPER", "/bin/helper".into()),
                ("HERDR_MATRIX_CALL_SERVICE", "https://rtc.e.org/jwt".into()),
                ("HERDR_MATRIX_MUSIC_FFMPEG", ffmpeg.display().to_string()),
            ],
        );
        let mut bot =
            from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        let copy = dir.path().join("1-x-song.mp3");
        fs::write(&copy, "ID3").expect("write");
        let music = bot.deps_mut().music.as_mut().expect("a music thread");
        music.start(1, copy.clone());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let made = loop {
            if let Some((1, made)) = music.done().pop() {
                break made;
            }
            assert!(std::time::Instant::now() < deadline, "no music");
            std::thread::sleep(Duration::from_millis(10));
        };
        let (wav, ms) = made.expect("music");
        assert_eq!(
            (wav, ms),
            (PathBuf::from(format!("{}.wav", copy.display())), 1000)
        );
        assert!(!copy.exists());
    }

    #[test]
    fn call_silences_are_seconds_within_bounds() {
        let dir = TempDir::new();
        let silences = |silence: &str, unfinished: &str| {
            let env = env(
                dir.path(),
                &[
                    ("HERDR_MATRIX_CALL_SILENCE", silence.into()),
                    ("HERDR_MATRIX_CALL_UNFINISHED_SILENCE", unfinished.into()),
                ],
            );
            settings(&|k| env.get(k).cloned())
                .map(|s| (s.call_silence, s.call_unfinished_silence))
                .map_err(|err| err.to_string())
        };
        let secs = Duration::from_secs_f64;
        assert_eq!(silences("", ""), Ok((secs(1.5), secs(3.0))));
        assert_eq!(silences("1.000000", "2"), Ok((secs(1.0), secs(2.0))));
        assert_eq!(silences("5", ""), Ok((secs(5.0), secs(5.0))));
        assert_eq!(
            silences("0.5", ""),
            Err("HERDR_MATRIX_CALL_SILENCE 0.5 is not seconds from 0.7 to 10".into())
        );
        for bad in ["11", "-1", "NaN", "soon"] {
            assert!(silences("", bad).is_err(), "{bad}");
        }
        assert_eq!(
            silences("2", "1"),
            Err(
                "HERDR_MATRIX_CALL_UNFINISHED_SILENCE is shorter than HERDR_MATRIX_CALL_SILENCE"
                    .into()
            )
        );
    }

    #[test]
    fn call_echo_coupling_is_db_from_minus_40_to_0() {
        let dir = TempDir::new();
        let coupling = |db: &str| {
            let env = env(
                dir.path(),
                &[("HERDR_MATRIX_CALL_ECHO_COUPLING", db.into())],
            );
            settings(&|k| env.get(k).cloned())
                .map(|s| s.call_echo_coupling)
                .map_err(|err| err.to_string())
        };
        assert_eq!(coupling(""), Ok(-15.0));
        assert_eq!(coupling("-20.000000"), Ok(-20.0));
        assert_eq!(coupling("0"), Ok(0.0));
        assert_eq!(
            coupling("5"),
            Err("HERDR_MATRIX_CALL_ECHO_COUPLING 5 is not dB from -40 to 0".into())
        );
        for bad in ["-41", "NaN", "loud"] {
            assert!(coupling(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn call_hush_is_seconds_from_a_tenth_to_six_tenths() {
        let dir = TempDir::new();
        let hush = |secs: &str| {
            let env = env(dir.path(), &[("HERDR_MATRIX_CALL_HUSH", secs.into())]);
            settings(&|k| env.get(k).cloned())
                .map(|s| s.call_hush)
                .map_err(|err| err.to_string())
        };
        assert_eq!(hush(""), Ok(Duration::from_millis(250)));
        assert_eq!(hush("0.400000"), Ok(Duration::from_millis(400)));
        assert_eq!(hush("0.6"), Ok(Duration::from_millis(600)));
        assert_eq!(
            hush("0.7"),
            Err("HERDR_MATRIX_CALL_HUSH 0.7 is not seconds from 0.1 to 0.6".into())
        );
        for bad in ["0.05", "1", "NaN", "soon"] {
            assert!(hush(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keyword_settings_are_a_model_a_threshold_and_a_follow_up() {
        let dir = TempDir::new();
        let read = |name: &str, value: &str| {
            let env = env(dir.path(), &[(name, value.into())]);
            settings(&|k| env.get(k).cloned())
                .map(|s| {
                    (
                        s.call_keyword.model,
                        s.call_keyword.threshold,
                        s.call_keyword.follow_up,
                    )
                })
                .map_err(|err| err.to_string())
        };
        let defaults = (None, 0.25, Duration::from_secs(8));
        assert_eq!(
            read("HERDR_MATRIX_CALL_FOLLOW_UP", ""),
            Ok(defaults.clone())
        );
        assert_eq!(
            read("HERDR_MATRIX_CALL_KEYWORD_MODEL", "/nix/store/m"),
            Ok((Some("/nix/store/m".into()), 0.25, Duration::from_secs(8)))
        );
        assert_eq!(
            read("HERDR_MATRIX_CALL_KEYWORD_THRESHOLD", "0.4"),
            Ok((None, 0.4, Duration::from_secs(8)))
        );
        assert_eq!(
            read("HERDR_MATRIX_CALL_FOLLOW_UP", "12.5"),
            Ok((None, 0.25, Duration::from_millis(12_500)))
        );
        assert_eq!(
            read("HERDR_MATRIX_CALL_FOLLOW_UP", "1"),
            Err("HERDR_MATRIX_CALL_FOLLOW_UP 1 is not seconds from 2 to 60".into())
        );
        assert_eq!(
            read("HERDR_MATRIX_CALL_KEYWORD_THRESHOLD", "1.5"),
            Err("HERDR_MATRIX_CALL_KEYWORD_THRESHOLD 1.5 is not from 0 to 1".into())
        );
        assert_eq!(
            read("HERDR_MATRIX_CALL_KEYWORD_MODEL", "models/kws"),
            Err("HERDR_MATRIX_CALL_KEYWORD_MODEL models/kws is not an absolute path".into())
        );
    }

    #[test]
    fn record_is_an_absolute_directory_and_whole_days() {
        let dir = TempDir::new();
        let record = |path: &str, days: &str| {
            let env = env(
                dir.path(),
                &[
                    ("HERDR_MATRIX_RECORD", path.into()),
                    ("HERDR_MATRIX_RECORD_KEEP_DAYS", days.into()),
                ],
            );
            settings(&|k| env.get(k).cloned())
                .map(|s| s.record)
                .map_err(|err| err.to_string())
        };
        let kept = |keep_days| {
            Ok(Some(Record {
                dir: "/s/spoken".into(),
                keep_days,
            }))
        };
        assert_eq!(record("", ""), Ok(None));
        assert_eq!(record("/s/spoken", ""), kept(None));
        assert_eq!(record("/s/spoken", "30"), kept(Some(30)));
        assert_eq!(
            record("spoken", ""),
            Err("HERDR_MATRIX_RECORD spoken is not an absolute path".into())
        );
        for bad in ["0", "-1", "1.5", "soon"] {
            assert_eq!(
                record("/s/spoken", bad),
                Err(format!(
                    "HERDR_MATRIX_RECORD_KEEP_DAYS {bad} is not a whole number of days above 0"
                ))
            );
        }
        assert_eq!(
            record("", "30"),
            Err("HERDR_MATRIX_RECORD_KEEP_DAYS needs HERDR_MATRIX_RECORD".into())
        );
        let env = env(dir.path(), &[("HERDR_MATRIX_RECORD", "/s/spoken".into())]);
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert_eq!(bot.deps().record, kept(None).expect("kept"));
    }

    #[test]
    fn missing_model_is_said_to_be_downloading() {
        let dir = TempDir::new();
        let model = dir.path().join("ggml.bin");
        let env = env(
            dir.path(),
            &[
                ("HERDR_MATRIX_WHISPER_MODEL", model.display().to_string()),
                ("HERDR_MATRIX_WHISPER_LANGUAGE", "en".into()),
                ("HERDR_MATRIX_OWN_CHAT_AVATAR", "/pic.png".into()),
            ],
        );
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(
            s.whisper,
            Some((model.display().to_string(), "en".to_owned()))
        );
        assert_eq!(s.own_chat_avatar.as_deref(), Some(Path::new("/pic.png")));
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert!(bot.deps().hear.is_some());
        let hear = bot.deps().transcribe.as_ref().expect("a transcriber");
        let err = hear(&dir.path().join("a.ogg"), false).expect_err("no model yet");
        assert!(err.to_string().contains("still downloading"), "{err}");
    }

    #[test]
    fn voice_of_a_call_wakes_the_loop_when_a_sentence_that_streams_begins() {
        use base64::Engine as _;
        use std::io::{Read as _, Write as _};

        let dir = TempDir::new();
        let socket = dir.path().join("speak.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut buf = [0; 4096];
            while !request.ends_with(b"}") {
                let n = stream.read(&mut buf).expect("read");
                assert!(n > 0, "the whole request");
                request.extend_from_slice(&buf[..n]);
            }
            let chunk = |body: &str| format!("{:x}\r\n{body}\r\n", body.len());
            let audio = base64::engine::general_purpose::STANDARD.encode([1; 480]);
            let delta = format!(r#"data: {{"type":"speech.audio.delta","audio":"{audio}"}}"#);
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            let first = format!("{head}{}", chunk(&format!("{delta}\n\n")));
            stream.write_all(first.as_bytes()).expect("write");
            let _ = gate.recv();
            let done = chunk("data: {\"type\":\"speech.audio.done\"}\n\ndata: [DONE]\n\n");
            stream
                .write_all(format!("{done}0\r\n\r\n").as_bytes())
                .expect("write");
        });
        let (wake, woken) = std::sync::mpsc::channel();
        let mut deps = Deps {
            files: dir.path().to_owned(),
            ..Deps::default()
        };
        speak_by(&mut deps, socket, &wake);
        let voice = deps.voice.as_mut().expect("a voice");
        let file = dir.path().join("say-1.wav");
        voice.start(7, ("Hi.".into(), Some(file.clone())));
        let wait = Duration::from_secs(10);
        woken.recv_timeout(wait).expect("woken at the begin");
        let begun: Vec<u64> = voice.begun().into_iter().map(|(id, _)| id).collect();
        assert_eq!(begun, [7]);
        assert!(voice.done().is_empty());
        assert!(file.exists());
        open.send(()).expect("the server waits");
        woken.recv_timeout(wait).expect("woken with the result");
        let done = voice.done();
        assert_eq!(done.len(), 1);
        let (id, (spoken, _)) = &done[0];
        assert_eq!((*id, spoken.as_ref().ok()), (7, Some(&(Vec::new(), 10))));
        server.join().expect("server");
    }

    #[test]
    fn missing_voice_server_is_said_to_be_not_ready() {
        let dir = TempDir::new();
        let socket = dir.path().join("speak.sock");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_SPEAK_SOCKET", socket.display().to_string())],
        );
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(s.speak_socket.as_deref(), Some(socket.as_path()));
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert!(bot.deps().voice.is_some());
        let speak = bot.deps().speak.as_ref().expect("a speaker");
        let err = speak("Hello.", voice::Audio::Ogg).expect_err("no server yet");
        assert!(matches!(err, Error::Refused(_)), "{err}");
        assert!(err.to_string().contains("not ready"), "{err}");
        let env = self::env(dir.path(), &[("HERDR_MATRIX_SPEAK_SOCKET", String::new())]);
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert!(bot.deps().speak.is_none());
    }

    #[test]
    fn gpu_is_a_number() {
        let dir = TempDir::new();
        for (value, want) in [
            (None, Ok(None)),
            (Some(""), Ok(None)),
            (Some("0"), Ok(Some(0))),
            (
                Some("first"),
                Err("HERDR_MATRIX_WHISPER_GPU first is not a number".to_owned()),
            ),
        ] {
            let extra: Vec<(&str, String)> = value
                .map(|v| ("HERDR_MATRIX_WHISPER_GPU", v.to_owned()))
                .into_iter()
                .collect();
            let env = env(dir.path(), &extra);
            let s = settings(&|k| env.get(k).cloned());
            assert_eq!(
                s.map(|s| s.gpu).map_err(|e| e.to_string()),
                want,
                "{value:?}"
            );
        }
    }

    #[test]
    fn vocabulary_vad_and_whisper_socket_are_paths_unless_empty() {
        let dir = TempDir::new();
        let env = env(
            dir.path(),
            &[
                ("HERDR_MATRIX_WHISPER_VOCABULARY", "/run/words".into()),
                ("HERDR_MATRIX_WHISPER_VAD", "/m/silero.bin".into()),
                ("HERDR_MATRIX_WHISPER_SOCKET", "/run/hear.sock".into()),
            ],
        );
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(s.vocabulary.as_deref(), Some(Path::new("/run/words")));
        assert_eq!(s.vad.as_deref(), Some(Path::new("/m/silero.bin")));
        assert_eq!(
            s.whisper_socket.as_deref(),
            Some(Path::new("/run/hear.sock"))
        );
        let env = self::env(
            dir.path(),
            &[
                ("HERDR_MATRIX_WHISPER_VOCABULARY", String::new()),
                ("HERDR_MATRIX_WHISPER_VAD", String::new()),
                ("HERDR_MATRIX_WHISPER_SOCKET", String::new()),
            ],
        );
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!((s.vocabulary, s.vad, s.whisper_socket), (None, None, None));
    }

    #[test]
    fn mark_unsure_is_true_or_false() {
        let dir = TempDir::new();
        for (value, want) in [
            ("true", Ok(true)),
            ("false", Ok(false)),
            (
                "no",
                Err("HERDR_MATRIX_WHISPER_MARK_UNSURE no is not true or false".to_owned()),
            ),
        ] {
            let env = env(
                dir.path(),
                &[("HERDR_MATRIX_WHISPER_MARK_UNSURE", value.to_owned())],
            );
            let s = settings(&|k| env.get(k).cloned());
            assert_eq!(
                s.map(|s| s.mark_unsure).map_err(|e| e.to_string()),
                want,
                "{value}"
            );
        }
    }

    #[test]
    fn files_go_to_the_cache_directory() {
        let dir = TempDir::new();
        let home = dir.path().join(".cache/herdr-matrix");
        for (cache, want) in [
            (None, home.as_path()),
            (Some(""), home.as_path()),
            (Some("cache"), home.as_path()),
            (Some("/c"), Path::new("/c/herdr-matrix")),
        ] {
            let extra: Vec<(&str, String)> = cache
                .map(|c| ("XDG_CACHE_HOME", c.to_owned()))
                .into_iter()
                .collect();
            let env = env(dir.path(), &extra);
            let s = settings(&|k| env.get(k).cloned()).expect("settings");
            assert_eq!(s.files, want, "{cache:?}");
        }
        let mut env = env(dir.path(), &[]);
        env.remove("HOME");
        let err = settings(&|k| env.get(k).cloned()).expect_err("no files directory");
        assert_eq!(err.to_string(), "neither XDG_CACHE_HOME nor HOME is set");
    }

    #[test]
    fn typing_hold_is_whole_seconds() {
        let dir = TempDir::new();
        let hold = |secs: &str| {
            let env = env(dir.path(), &[("HERDR_MATRIX_TYPING_HOLD", secs.into())]);
            settings(&|k| env.get(k).cloned())
                .map(|s| s.typing_hold)
                .map_err(|err| err.to_string())
        };
        assert_eq!(hold(""), Ok(Duration::from_secs(20)));
        assert_eq!(hold("0"), Ok(Duration::ZERO));
        assert_eq!(hold("45"), Ok(Duration::from_secs(45)));
        assert_eq!(
            hold("-1"),
            Err("HERDR_MATRIX_TYPING_HOLD -1 is not a whole number of seconds".into())
        );
        for bad in ["1.5", "soon"] {
            assert!(hold(bad).is_err(), "{bad}");
        }
        let env = env(dir.path(), &[("HERDR_MATRIX_TYPING_HOLD", "7".into())]);
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert_eq!(bot.deps().typing_hold, Duration::from_secs(7));
    }

    #[test]
    fn own_chat_prefix_is_true_or_false() {
        let dir = TempDir::new();
        for (value, want) in [
            (None, Ok(true)),
            (Some("true"), Ok(true)),
            (Some("false"), Ok(false)),
            (
                Some("maybe"),
                Err("HERDR_MATRIX_OWN_CHAT_PREFIX maybe is not true or false".to_owned()),
            ),
        ] {
            let extra: Vec<(&str, String)> = value
                .map(|v| ("HERDR_MATRIX_OWN_CHAT_PREFIX", v.to_owned()))
                .into_iter()
                .collect();
            let env = env(dir.path(), &extra);
            let s = settings(&|k| env.get(k).cloned());
            assert_eq!(
                s.map(|s| s.own_chat_prefix).map_err(|e| e.to_string()),
                want,
                "{value:?}"
            );
        }
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_OWN_CHAT_PREFIX", "false".into())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert!(!bot.deps().own_chat_prefix);
        assert_eq!(
            bot.deps().inbox.as_deref(),
            Some(dir.path().join(".cache/herdr-matrix/prompts").as_path())
        );
    }

    #[test]
    fn agent_settings_come_from_a_file() {
        let dir = TempDir::new();
        let file = dir.path().join("agents.json");
        fs::write(
            &file,
            r#"[{"cwd": "/w/a", "name": "Kate", "prefix": false, "avatar": "/k.png",
                 "chat": true, "autostart": true},
                {"cwd": "/w/b", "name": null, "prefix": null, "avatar": null}]"#,
        )
        .expect("write");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_AGENTS", file.display().to_string())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert_eq!(
            bot.deps().agents,
            [
                AgentSettings {
                    cwd: "/w/a".into(),
                    name: Some("Kate".into()),
                    prefix: Some(false),
                    avatar: Some("/k.png".into()),
                    chat: true,
                    autostart: true,
                    ..AgentSettings::default()
                },
                AgentSettings {
                    cwd: "/w/b".into(),
                    chat: false,
                    ..AgentSettings::default()
                },
            ]
        );
        let env = self::env(dir.path(), &[]);
        assert!(
            settings(&|k| env.get(k).cloned())
                .expect("settings")
                .agents
                .is_empty()
        );
        fs::write(&file, "[{").expect("write");
        for path in [file.clone(), dir.path().join("missing.json")] {
            let env = self::env(
                dir.path(),
                &[("HERDR_MATRIX_AGENTS", path.display().to_string())],
            );
            let err = settings(&|k| env.get(k).cloned()).expect_err("refused");
            assert!(matches!(err, Error::Setting(_)), "{err}");
            assert!(
                err.to_string()
                    .starts_with(&format!("HERDR_MATRIX_AGENTS {}: ", path.display())),
                "{err}"
            );
        }
    }

    #[test]
    fn confined_agent_settings_come_from_a_file() {
        let dir = TempDir::new();
        let file = dir.path().join("agents.json");
        fs::write(
            &file,
            r#"[{"cwd": "/w/n", "name": null, "prefix": null, "avatar": null, "kind": "pi",
                 "sandbox": {"id": "nora", "state": "/s/pi", "uploads": "/c/uploads/nora",
                             "files": "/c/agents/nora"}},
                {"cwd": "/w/k", "hooks": "/h.json",
                 "sandbox": {"id": "kate", "state": "/s/claude", "uploads": "/c/uploads/kate",
                             "files": "/c/agents/kate", "events": "/c/events/kate"}}]"#,
        )
        .expect("write");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_AGENTS", file.display().to_string())],
        );
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(s.agents[0].kind, crate::kind::Kind::parse("pi"));
        assert_eq!(
            s.agents[0].sandbox,
            Some(crate::bot::Sandbox {
                id: "nora".into(),
                state: "/s/pi".into(),
                uploads: "/c/uploads/nora".into(),
                files: "/c/agents/nora".into(),
                reactions: None,
                events: None,
                wakes: None,
                status: None,
                poll: None,
            })
        );
        assert_eq!(s.agents[0].hooks, None);
        assert_eq!(s.agents[1].hooks.as_deref(), Some(Path::new("/h.json")));
        assert_eq!(
            s.agents[1]
                .sandbox
                .as_ref()
                .and_then(|s| s.events.as_deref()),
            Some(Path::new("/c/events/kate"))
        );
        fs::write(&file, r#"[{"cwd": "/w/n", "sandbox": {"id": "nora"}}]"#).expect("write");
        assert!(settings(&|k| env.get(k).cloned()).is_err());
        fs::write(&file, r#"[{"cwd": "/w/n", "kind": "codex"}]"#).expect("write");
        assert!(settings(&|k| env.get(k).cloned()).is_err());
    }

    #[test]
    fn confined_agent_reacts_through_its_own_queue_when_it_may() {
        let dir = TempDir::new();
        let file = dir.path().join("agents.json");
        fs::write(
            &file,
            r#"[{"cwd": "/w/n", "sandbox": {"id": "nora", "state": "/s", "uploads": "/u",
                 "files": "/f", "reactions": "/c/reactions/nora"}},
                {"cwd": "/w/q", "sandbox": {"id": "quiet", "state": "/s", "uploads": "/u",
                 "files": "/f"}}]"#,
        )
        .expect("write");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_AGENTS", file.display().to_string())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        let queues: Vec<Option<&Path>> = bot
            .deps()
            .agents
            .iter()
            .map(|a| a.sandbox.as_ref().and_then(|s| s.reactions.as_deref()))
            .collect();
        assert_eq!(queues, [Some(Path::new("/c/reactions/nora")), None]);
        assert_eq!(
            bot.deps().reactions.as_deref(),
            Some(dir.path().join(".cache/herdr-matrix/reactions").as_path())
        );
    }

    #[test]
    fn agent_sets_wakes_through_its_own_queue_or_the_shared_one() {
        let dir = TempDir::new();
        let file = dir.path().join("agents.json");
        fs::write(
            &file,
            r#"[{"cwd": "/w/n", "sandbox": {"id": "nora", "state": "/s", "uploads": "/u",
                 "files": "/f", "wakes": "/c/wakes/nora"}},
                {"cwd": "/w/q", "wakes": false},
                {"cwd": "/w/r"}]"#,
        )
        .expect("write");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_AGENTS", file.display().to_string())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        let agents = &bot.deps().agents;
        assert_eq!(
            agents[0].sandbox.as_ref().and_then(|s| s.wakes.as_deref()),
            Some(Path::new("/c/wakes/nora"))
        );
        assert_eq!(
            agents.iter().map(|a| a.wakes).collect::<Vec<_>>(),
            [None, Some(false), None]
        );
        assert_eq!(
            bot.deps().wakes.as_deref(),
            Some(dir.path().join(".cache/herdr-matrix/wakes").as_path())
        );
    }

    #[test]
    fn agent_sets_its_status_through_its_own_queue_or_the_shared_one() {
        let dir = TempDir::new();
        let file = dir.path().join("agents.json");
        fs::write(
            &file,
            r#"[{"cwd": "/w/n", "sandbox": {"id": "nora", "state": "/s", "uploads": "/u",
                 "files": "/f", "status": "/c/status/nora"}},
                {"cwd": "/w/q", "status": false},
                {"cwd": "/w/r"}]"#,
        )
        .expect("write");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_AGENTS", file.display().to_string())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        let agents = &bot.deps().agents;
        assert_eq!(
            agents[0].sandbox.as_ref().and_then(|s| s.status.as_deref()),
            Some(Path::new("/c/status/nora"))
        );
        assert_eq!(
            agents.iter().map(|a| a.status).collect::<Vec<_>>(),
            [None, Some(false), None]
        );
        assert_eq!(
            bot.deps().status.as_deref(),
            Some(dir.path().join(".cache/herdr-matrix/status").as_path())
        );
    }

    #[test]
    fn agent_posts_its_polls_through_its_own_queue_or_the_shared_one() {
        let dir = TempDir::new();
        let file = dir.path().join("agents.json");
        fs::write(
            &file,
            r#"[{"cwd": "/w/n", "sandbox": {"id": "nora", "state": "/s", "uploads": "/u",
                 "files": "/f", "poll": "/c/polls/nora"}},
                {"cwd": "/w/q", "poll": false},
                {"cwd": "/w/r"}]"#,
        )
        .expect("write");
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_AGENTS", file.display().to_string())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        let agents = &bot.deps().agents;
        assert_eq!(
            agents[0].sandbox.as_ref().and_then(|s| s.poll.as_deref()),
            Some(Path::new("/c/polls/nora"))
        );
        assert_eq!(
            agents.iter().map(|a| a.poll).collect::<Vec<_>>(),
            [None, Some(false), None]
        );
        assert_eq!(
            bot.deps().poll.as_deref(),
            Some(dir.path().join(".cache/herdr-matrix/polls").as_path())
        );
    }

    #[test]
    fn prompt_is_queued_where_the_bot_takes_it() {
        let dir = TempDir::new();
        let run = dir.path().join("run");
        for (env, inbox) in [
            (
                vec![("XDG_CACHE_HOME", run.display().to_string())],
                run.join("herdr-matrix/prompts"),
            ),
            (
                vec![("HOME", dir.path().display().to_string())],
                dir.path().join(".cache/herdr-matrix/prompts"),
            ),
        ] {
            let env: HashMap<&str, String> = env.into_iter().collect();
            let path = queue_prompt(&|k| env.get(k).cloned(), Target::Agent("mail"), "Check it")
                .expect("queued");
            assert_eq!(path.parent(), Some(inbox.as_path()));
            let taken = crate::inbox::take(&inbox, &|_| {}).expect("take");
            assert_eq!(
                taken
                    .iter()
                    .map(|p| (p.agent.as_str(), p.text.as_str()))
                    .collect::<Vec<_>>(),
                [("mail", "Check it")]
            );
            assert!(taken[0].at > 1_700_000_000.0);
        }
        let err = queue_prompt(&|_| None, Target::Agent("mail"), "Check it").expect_err("nowhere");
        assert!(matches!(err, Error::Setting(_)), "{err}");
        let env = HashMap::from([("XDG_CACHE_HOME", run.display().to_string())]);
        for (target, text) in [
            (Target::Agent(""), "Check it"),
            (Target::Agent("mail"), ""),
            (Target::Cwd(""), "Check it"),
            (Target::Cwd("/w"), ""),
        ] {
            let err = queue_prompt(&|k| env.get(k).cloned(), target, text).expect_err("empty");
            assert!(matches!(err, Error::Setting(_)), "{err}");
        }
    }

    #[test]
    fn reaction_is_queued_where_the_bot_takes_it() {
        let dir = TempDir::new();
        let cache = dir.path().display().to_string();
        let shared = dir.path().join("herdr-matrix/reactions");
        let own = dir.path().join("own");
        let env = HashMap::from([
            ("XDG_CACHE_HOME", cache.clone()),
            ("HERDR_PANE_ID", "w1:p2".to_owned()),
        ]);
        let path =
            queue_reaction(&|k| env.get(k).cloned(), Some("\u{1F440}"), None).expect("queued");
        assert_eq!(path.parent(), Some(shared.as_path()));
        queue_reaction(&|k| env.get(k).cloned(), None, Some("the plan")).expect("queued");
        let taken = crate::inbox::take_reactions(&shared, f64::MAX, &|_| {}).expect("take");
        let mut taken: Vec<_> = taken
            .iter()
            .map(|r| (r.pane.as_str(), r.key.as_deref(), r.to.as_deref()))
            .collect();
        taken.sort_unstable();
        assert_eq!(
            taken,
            [
                ("w1:p2", None, Some("the plan")),
                ("w1:p2", Some("\u{1F440}"), None)
            ]
        );
        let confined = HashMap::from([
            ("HERDR_MATRIX_REACTIONS", own.display().to_string()),
            ("HERDR_PANE_ID", "w1:p2".to_owned()),
        ]);
        let path =
            queue_reaction(&|k| confined.get(k).cloned(), Some("\u{2705}"), None).expect("queued");
        assert_eq!(path.parent(), Some(own.as_path()));
        let taken = crate::inbox::take_reactions(&own, f64::MAX, &|_| {}).expect("take");
        assert_eq!(taken[0].pane, "");
        let bare = HashMap::from([("XDG_CACHE_HOME", cache)]);
        let err = queue_reaction(&|k| bare.get(k).cloned(), Some("\u{1F440}"), None)
            .expect_err("no pane");
        assert_eq!(
            err.to_string(),
            "react works only in a herdr pane: HERDR_PANE_ID is not set"
        );
        for key in ["LGTM", "", "\u{1F440} x"] {
            let err =
                queue_reaction(&|k| env.get(k).cloned(), Some(key), None).expect_err("refused");
            assert_eq!(err.to_string(), format!("{key}: not an emoji"));
        }
        assert!(
            crate::inbox::take_reactions(&shared, f64::MAX, &|_| {})
                .expect("take")
                .is_empty()
        );
    }

    #[test]
    fn token_comes_from_the_variable_else_the_credential() {
        let dir = TempDir::new();
        let creds = dir.path().join("creds");
        fs::create_dir(&creds).expect("mkdir");
        let token = creds.join("token");
        fs::write(&token, "secret\n").expect("write");
        let mut env = env(
            dir.path(),
            &[("CREDENTIALS_DIRECTORY", creds.display().to_string())],
        );
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(s.token, "tok");
        env.remove("HERDR_MATRIX_TOKEN");
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert_eq!(s.token, "secret");
        for data in ["", "\n"] {
            fs::write(&token, data).expect("write");
            let err = settings(&|k| env.get(k).cloned()).expect_err("empty");
            assert_eq!(err.to_string(), format!("{}: empty", token.display()));
        }
        fs::remove_file(&token).expect("rm");
        let err = settings(&|k| env.get(k).cloned()).expect_err("missing");
        assert!(
            err.to_string()
                .starts_with(&format!("{}: ", token.display())),
            "{err}"
        );
        env.remove("CREDENTIALS_DIRECTORY");
        let err = settings(&|k| env.get(k).cloned()).expect_err("no token");
        assert_eq!(err.to_string(), "HERDR_MATRIX_TOKEN is not set");
    }

    #[test]
    fn workspace_comes_from_the_environment_else_home() {
        let dir = TempDir::new();
        let env = env(
            dir.path(),
            &[("HERDR_MATRIX_WORKSPACE", "/srv/code".into())],
        );
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert_eq!(bot.deps().workspace, Path::new("/srv/code"));
        let env = self::env(dir.path(), &[]);
        let bot = from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).expect("bot");
        assert_eq!(bot.deps().workspace, dir.path().join("Workspace"));
    }

    #[test]
    fn missing_setting_is_named() {
        let err = settings(&|_| None).expect_err("no settings");
        assert_eq!(err.to_string(), "HERDR_MATRIX_HOMESERVER is not set");
    }

    #[test]
    fn media_server_in_clear_only_on_this_host() {
        for (url, ok) in [
            ("wss://sfu.example.org", true),
            ("ws://localhost:7880", true),
            ("ws://[::1]:7880", true),
            ("ws://sfu.example.org", false),
            ("ws://localhost@evil.example", false),
            ("https://sfu.example.org", false),
        ] {
            assert_eq!(safe_media_url(url), ok, "{url}");
        }
    }

    #[test]
    fn plain_http_only_on_this_host() {
        for (url, ok) in [
            ("https://m.example.org", true),
            ("http://localhost:8008", true),
            ("http://127.0.0.1:8008/", true),
            ("http://[::1]:8008", true),
            ("http://m.example.org", false),
            ("http://127.0.0.1.example.org", false),
            ("http://localhost:@evil.example/", false),
            ("http://localhost@evil.example", false),
            ("http://[::1]@evil.example", false),
            ("http://evil.example@localhost", false),
            ("https://user:pw@m.example.org", false),
            ("ftp://m.example.org", false),
        ] {
            let dir = TempDir::new();
            let env = env(dir.path(), &[("HERDR_MATRIX_HOMESERVER", url.into())]);
            assert_eq!(settings(&|k| env.get(k).cloned()).is_ok(), ok, "{url}");
        }
    }

    #[test]
    fn token_stays_out_of_debug() {
        let dir = TempDir::new();
        let env = env(dir.path(), &[("HERDR_MATRIX_TOKEN", "s3cret".into())]);
        let s = settings(&|k| env.get(k).cloned()).expect("settings");
        assert!(!format!("{s:?}").contains("s3cret"));
    }

    #[test]
    fn unreadable_state_stops_the_start() {
        let dir = TempDir::new();
        fs::create_dir(dir.path().join("matrix-state.json")).expect("mkdir");
        let env = env(dir.path(), &[]);
        assert!(from_env(&|k| env.get(k).cloned(), &std::sync::mpsc::channel().0).is_err());
    }

    #[test]
    fn failures_back_off() {
        let outcomes = RefCell::new(
            [false, false, true, false]
                .into_iter()
                .chain([false; 6])
                .collect::<Vec<_>>(),
        );
        let mut tick = || {
            if outcomes.borrow_mut().remove(0) {
                Ok(())
            } else {
                Err(Error::Herdr("down".into()))
            }
        };
        let lines = RefCell::new(Vec::new());
        let clock = Cell::new(Duration::ZERO);
        let mut waits = Vec::new();
        let mut wait = |wait: Duration| {
            clock.set(clock.get() + wait);
            if wait >= Duration::from_secs(1) {
                waits.push(wait.as_secs());
            }
            !outcomes.borrow().is_empty()
        };
        serve(
            &mut tick,
            &mut || {},
            &mut || Pace {
                tick: MIN_TICK,
                step: None,
            },
            &|line| lines.borrow_mut().push(line.to_owned()),
            &mut wait,
            &|| clock.get(),
        );
        assert_eq!(waits, [2, 4, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(lines.borrow()[0], "error: herdr: down");
    }

    /// The ticks and steps of `serve` as `pace` and `woken` go, until
    /// `until`, each at the time it came, in ms: a wait ends when its time
    /// passed, or at the first time of `woken` within it.
    fn run(failing: bool, pace: Pace, woken: &[u64], until: u64) -> (Vec<u64>, Vec<u64>) {
        let clock = Cell::new(Duration::ZERO);
        let ms = |d: Duration| u64::try_from(d.as_millis()).expect("ms");
        let (ticks, steps) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        serve(
            &mut || {
                ticks.borrow_mut().push(ms(clock.get()));
                if failing {
                    Err(Error::Herdr("down".into()))
                } else {
                    Ok(())
                }
            },
            &mut || steps.borrow_mut().push(ms(clock.get())),
            &mut || pace,
            &|_| {},
            &mut |wait| {
                let now = ms(clock.get());
                let end = woken
                    .iter()
                    .copied()
                    .find(|at| (now + 1..now + ms(wait)).contains(at))
                    .unwrap_or(now + ms(wait));
                clock.set(Duration::from_millis(end));
                end < until
            },
            &|| clock.get(),
        );
        (ticks.into_inner(), steps.into_inner())
    }

    #[test]
    fn tick_comes_as_the_pace_says_and_a_wake_steps_between() {
        let idle = Pace {
            tick: Duration::from_secs(3),
            step: None,
        };
        let (ticks, steps) = run(false, idle, &[700, 1200], 6001);
        assert_eq!(ticks, [0, 3000, 6000]);
        assert_eq!(steps, [700, 1200]);
    }

    #[test]
    fn steps_come_on_their_time_and_go_on_while_a_failed_tick_backs_off() {
        let call = Pace {
            tick: MIN_TICK,
            step: Some(Duration::from_millis(100)),
        };
        let (ticks, steps) = run(false, call, &[], 1001);
        assert_eq!(ticks, [0, 500, 1000]);
        assert_eq!(steps, [100, 200, 300, 400, 600, 700, 800, 900]);
        let (ticks, steps) = run(true, call, &[], 6001);
        assert_eq!(ticks, [0, 2000, 6000]);
        assert_eq!(steps.len(), 19 + 39, "{steps:?}");
    }

    #[test]
    fn nap_ends_at_a_wake_or_once_stop_is_set() {
        let stop = AtomicBool::new(false);
        let (wake, woken) = std::sync::mpsc::channel();
        let started = Instant::now();
        assert!(nap(Duration::from_millis(60), &stop, &woken));
        assert!(started.elapsed() >= Duration::from_millis(60));
        for _ in 0..3 {
            wake.send(()).expect("a wake");
        }
        let started = Instant::now();
        assert!(nap(Duration::from_mins(1), &stop, &woken));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(woken.try_recv().is_err());
        stop.store(true, Ordering::SeqCst);
        let started = Instant::now();
        assert!(!nap(Duration::from_mins(1), &stop, &woken));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
