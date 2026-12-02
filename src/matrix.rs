//! The Matrix client-server API.

use std::fmt::Write as _;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use ureq::http::{Request, Response};
use ureq::{AsSendBody, Body, SendBody};

use crate::json::key_str;
use crate::{Error, Result};

/// How long a request may take, unless it says otherwise
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a download or an upload may take
pub const TRANSFER_TIMEOUT: Duration = Duration::from_mins(1);
/// How long the homeserver holds a sync open for new events
pub const SYNC_WAIT: Duration = Duration::from_secs(3);
/// How long the fetch of one event may take
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the read of one page of missed events may take
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a typing notice lasts unless renewed
pub const TYPING_TIMEOUT: Duration = Duration::from_secs(10);
/// The wait after a rate limit that names none, and the longest one
/// waited out
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(1);
const RATE_LIMIT_WAIT_MAX: Duration = Duration::from_secs(30);

/// What an upload reads, from the start again when it is sent again.
pub trait Source: Read + Seek {}

impl<T: Read + Seek> Source for T {}

pub trait Matrix {
    /// A request to `path` under `/_matrix/client/v3`, or under the root
    /// of the homeserver when it starts with `/_matrix/`.
    ///
    /// # Errors
    /// When the request fails.
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<Value>;
    /// Uploads the `len` bytes of `data`; their mxc URI.
    ///
    /// # Errors
    /// When the upload fails.
    fn upload(&mut self, data: &mut dyn Source, len: u64, content_type: &str) -> Result<String>;
    /// Writes a file of the homeserver to `out` as it comes.
    ///
    /// # Errors
    /// When the download or a write fails.
    fn download(&mut self, mxc: &str, out: &mut dyn io::Write) -> Result<()>;
    /// The size of the largest upload the homeserver takes, when it says.
    ///
    /// # Errors
    /// When the request fails.
    fn upload_limit(&mut self) -> Result<Option<u64>>;
    fn next_txn(&mut self) -> String;
}

pub struct Http {
    root: String,
    token: String,
    txn: u128,
    agent: ureq::Agent,
}

impl Http {
    #[must_use]
    pub fn new(homeserver: &str, token: &str) -> Self {
        Self {
            root: format!("{}/_matrix", homeserver.trim_end_matches('/')),
            token: token.to_owned(),
            txn: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
            agent: agent(),
        }
    }

    /// A request with a body of `len` bytes, else of the size `body` has.
    fn open<B: AsSendBody>(
        &self,
        method: &str,
        url: &str,
        content_type: Option<&str>,
        body: B,
        len: Option<u64>,
        timeout: Duration,
    ) -> Result<Response<Body>> {
        let mut request = Request::builder()
            .method(method)
            .uri(url)
            .header("Authorization", format!("Bearer {}", self.token));
        if let Some(kind) = content_type {
            request = request.header("Content-Type", kind);
        }
        if let Some(len) = len {
            request = request.header("Content-Length", len);
        }
        let request = request
            .body(body)
            .map_err(|err| Error::Setting(err.to_string()))?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(timeout))
            .build();
        checked(self.agent.run(request))
    }
}

/// A request; one the homeserver rate-limits is sent again once, after the
/// wait it asks for.
fn retried(mut send: impl FnMut() -> Result<Response<Body>>) -> Result<Response<Body>> {
    match send() {
        Err(err) => match retry_after(&err) {
            Some(wait) => {
                std::thread::sleep(wait);
                send()
            }
            None => Err(err),
        },
        ok => ok,
    }
}

/// The wait a rate-limited request asks for, when it is short enough to
/// wait out.
fn retry_after(err: &Error) -> Option<Duration> {
    let Error::Http {
        status: 429, body, ..
    } = err
    else {
        return None;
    };
    let asked = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("retry_after_ms")?.as_u64())
        .map_or(RATE_LIMIT_WAIT, Duration::from_millis);
    (asked <= RATE_LIMIT_WAIT_MAX).then_some(asked)
}

/// An HTTP client that leaves error statuses to `checked`.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// A response; an error status is an `Error::Http` with its body.
fn checked(response: Result<Response<Body>, ureq::Error>) -> Result<Response<Body>> {
    let mut response = response.map_err(|err| Error::Transport(err.to_string()))?;
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        let mut body = Vec::new();
        let _ = response.body_mut().as_reader().read_to_end(&mut body);
        let code = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("errcode")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| status.canonical_reason().unwrap_or_default().to_owned());
        return Err(Error::Http {
            status: status.as_u16(),
            code,
            body,
        });
    }
    Ok(response)
}

fn json(mut response: Response<Body>) -> Result<Value> {
    Ok(serde_json::from_reader(response.body_mut().as_reader())?)
}

/// POSTs `body` to a service off the homeserver, without the token; its
/// answer.
///
/// # Errors
/// When the service cannot be reached, or answers with an error status or
/// no JSON.
pub fn post_json(url: &str, body: &Value) -> Result<Value> {
    let request = Request::builder()
        .method("POST")
        .uri(url)
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .map_err(|err| Error::Setting(err.to_string()))?;
    let agent = agent();
    let request = agent
        .configure_request(request)
        .timeout_global(Some(DEFAULT_TIMEOUT))
        .build();
    match checked(agent.run(request)) {
        Ok(response) => json(response),
        Err(Error::Http { status, code, .. }) => {
            Err(Error::Tool(format!("{url} answered {status} {code}")))
        }
        Err(Error::Transport(why)) => Err(Error::Tool(format!("cannot reach {url}: {why}"))),
        Err(err) => Err(err),
    }
}

impl Matrix for Http {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<Value> {
        let mut url = match path.strip_prefix("/_matrix") {
            Some(rest) => format!("{}{rest}", self.root),
            None => format!("{}/client/v3{path}", self.root),
        };
        if !query.is_empty() {
            url.push('?');
            url.push_str(&urlencode(query));
        }
        let data = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
        json(retried(|| {
            self.open(
                method,
                &url,
                Some("application/json"),
                data.as_slice(),
                None,
                timeout,
            )
        })?)
    }

    fn upload(&mut self, data: &mut dyn Source, len: u64, content_type: &str) -> Result<String> {
        let url = format!("{}/media/v3/upload", self.root);
        let start = data.stream_position()?;
        let resp = json(retried(|| {
            data.seek(SeekFrom::Start(start))?;
            self.open(
                "POST",
                &url,
                Some(content_type),
                SendBody::from_reader(&mut *data),
                Some(len),
                TRANSFER_TIMEOUT,
            )
        })?)?;
        Ok(key_str(&resp, "content_uri")?.to_owned())
    }

    fn download(&mut self, mxc: &str, out: &mut dyn io::Write) -> Result<()> {
        let rest = mxc.strip_prefix("mxc://").unwrap_or(mxc);
        let (server, media) = rest.split_once('/').unwrap_or((rest, ""));
        let url = format!(
            "{}/client/v1/media/download/{}/{}",
            self.root,
            quote(server),
            quote(media)
        );
        let mut response =
            retried(|| self.open("GET", &url, None, &b""[..], None, TRANSFER_TIMEOUT))?;
        io::copy(&mut response.body_mut().as_reader(), out)?;
        Ok(())
    }

    fn upload_limit(&mut self) -> Result<Option<u64>> {
        let url = format!("{}/client/v1/media/config", self.root);
        let resp = json(retried(|| {
            self.open("GET", &url, None, &b""[..], None, DEFAULT_TIMEOUT)
        })?)?;
        Ok(resp.get("m.upload.size").and_then(Value::as_u64))
    }

    fn next_txn(&mut self) -> String {
        self.txn += 1;
        self.txn.to_string()
    }
}

/// A path segment, every reserved character escaped.
#[must_use]
pub fn quote(value: &str) -> String {
    escape(value, false)
}

fn escape(value: &str, plus: bool) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                out.push(char::from(b));
            }
            b' ' if plus => out.push('+'),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// A query string, as a form encodes it.
#[must_use]
pub fn urlencode(query: &[(&str, &str)]) -> String {
    query
        .iter()
        .map(|(k, v)| format!("{}={}", escape(k, true), escape(v, true)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Who acts in a room: the bot, or a user of its appservice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum As<'a> {
    Bot,
    User(&'a str),
}

impl<'a> As<'a> {
    fn query(self) -> Vec<(&'static str, &'a str)> {
        match self {
            Self::Bot => Vec::new(),
            Self::User(user) => vec![("user_id", user)],
        }
    }
}

/// A file or recording the owner sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    pub url: Option<String>,
    pub name: String,
    pub body: String,
}

/// The kind of an encrypted message, as `What::Unread` names it
pub const ENCRYPTED: &str = "an encrypted message";
/// Any other kind of event the bot cannot read, as `What::Unread` names it
const UNREAD: &str = "that kind of message";
/// Items of a gallery read at most
const GALLERY_MAX: usize = 100;
/// Characters of the type of an event, and of its msgtype, kept at most
const NAME_MAX: usize = 100;

/// What an event of the owner says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    Text(String),
    File(Media),
    /// The files of a gallery, its caption, and how many of its items the
    /// bot cannot read
    Files {
        caption: Option<String>,
        items: Vec<Media>,
        unread: usize,
    },
    Voice(Media),
    Reaction {
        key: String,
        target: Option<String>,
    },
    /// The new text of the message `target`
    Edit {
        target: String,
        text: String,
    },
    Redaction {
        target: String,
    },
    /// A kind of event the bot cannot read, as the chat names it
    Unread(&'static str),
    /// A kind of event the bot cannot read that needs no answer
    Unanswered,
}

/// A message, edit, deletion or reaction of the owner.
#[derive(Clone, Debug, PartialEq)]
pub struct Inbound {
    pub id: Option<String>,
    /// Seconds since the epoch
    pub ts: f64,
    /// The event a message replies to
    pub reply_to: Option<String>,
    /// The first event of the thread a message is in
    pub thread: Option<String>,
    /// The event the fallback of a message in a thread replies to: the
    /// first event of the thread for the first message after it, else the
    /// message before
    pub fallback: Option<String>,
    /// The type of the event, and its msgtype when it has one
    pub kind: String,
    pub what: What,
}

impl Inbound {
    /// An event of `owner` the bot acts on: a message, an edit, a
    /// deletion, a reaction, or one of a kind it cannot read. A state
    /// event, a deleted event and one that is no message are none.
    #[must_use]
    pub fn parse(ev: &Value, owner: &str) -> Option<Self> {
        if ev.get("sender").and_then(Value::as_str) != Some(owner)
            || ev.get("state_key").is_some()
            || ev.pointer("/unsigned/redacted_because").is_some()
        {
            return None;
        }
        let content = ev.get("content").unwrap_or(&Value::Null);
        let relates = content.get("m.relates_to");
        let rel = |name: &str| relates.and_then(|r| r.get(name)?.as_str());
        let kind = ev.get("type").and_then(Value::as_str)?;
        let what = match kind {
            "m.reaction" => What::Reaction {
                key: rel("key").unwrap_or_default().to_owned(),
                target: rel("event_id").map(str::to_owned),
            },
            "m.room.redaction" => What::Redaction {
                target: ev
                    .get("redacts")
                    .or_else(|| content.get("redacts"))?
                    .as_str()?
                    .to_owned(),
            },
            "m.room.message" if rel("rel_type") == Some("m.replace") => What::Edit {
                target: rel("event_id")?.to_owned(),
                text: match message(content.get("m.new_content")?, None)? {
                    What::Text(text) => text,
                    _ => return None,
                },
            },
            "m.room.message" => message(content, relates)?,
            "m.sticker" => What::Unread("a sticker"),
            "m.poll.start" | "org.matrix.msc3381.poll.start" => What::Unread("a poll"),
            "m.room.encrypted" => What::Unread(ENCRYPTED),
            _ if kind.starts_with("m.key.verification.") => What::Unanswered,
            _ if no_message(kind) => return None,
            _ => What::Unread(UNREAD),
        };
        let thread = (rel("rel_type") == Some("m.thread"))
            .then(|| rel("event_id").map(str::to_owned))
            .flatten();
        let falling_back = relates
            .and_then(|r| r.get("is_falling_back")?.as_bool())
            .unwrap_or(false);
        let in_reply_to = relates
            .and_then(|r| r.pointer("/m.in_reply_to/event_id")?.as_str())
            .map(str::to_owned);
        let (reply_to, fallback) = if thread.is_some() && falling_back {
            (None, in_reply_to)
        } else {
            (in_reply_to, None)
        };
        Some(Self {
            id: ev
                .get("event_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            ts: ev
                .get("origin_server_ts")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                / 1000.0,
            reply_to,
            thread,
            fallback,
            kind: [Some(kind), content.get("msgtype").and_then(Value::as_str)]
                .into_iter()
                .flatten()
                .map(|name| {
                    name.chars()
                        .filter(|c| !c.is_control() && !c.is_whitespace())
                        .take(NAME_MAX)
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join(" "),
            what,
        })
    }
}

/// True for a type of event that is no message: room state, a call, an
/// answer to a poll or its end, and a step of a shared live location.
fn no_message(kind: &str) -> bool {
    [
        "m.room.",
        "m.call.",
        "m.rtc.",
        "org.matrix.msc3401.",
        "org.matrix.msc4075.",
    ]
    .iter()
    .any(|prefix| kind.starts_with(prefix))
        || matches!(
            kind,
            "m.poll.response"
                | "m.poll.end"
                | "org.matrix.msc3381.poll.response"
                | "org.matrix.msc3381.poll.end"
                | "m.beacon"
                | "org.matrix.msc3672.beacon"
        )
}

/// What the content of an `m.room.message` says; a text of an edit is
/// only text or emote. A notice says nothing to the bot.
fn message(content: &Value, relates: Option<&Value>) -> Option<What> {
    let text = |name: &str| content.get(name).and_then(Value::as_str);
    let msgtype = text("msgtype");
    if msgtype == Some("m.notice") {
        return None;
    }
    let (Some(msgtype), Some(body)) = (msgtype, text("body")) else {
        return Some(What::Unread(UNREAD));
    };
    Some(match msgtype {
        "m.text" => What::Text(unquoted(body, relates)),
        // A leading `/` would make it a slash command
        "m.emote" => What::Text(format!("* {}", unquoted(body, relates))),
        "m.location" => What::Text(match text("geo_uri") {
            Some(geo) => format!("Location: {body} ({geo})"),
            None => format!("Location: {body}"),
        }),
        "m.audio" if content.get("org.matrix.msc3245.voice").is_some() => {
            What::Voice(media(content)?)
        }
        "m.image" | "m.file" | "m.video" | "m.audio" => What::File(media(content)?),
        "m.gallery" | "dm.filament.gallery" => gallery(content, body),
        _ => What::Unread(UNREAD),
    })
}

/// The file of a message or of an item of a gallery; none without a body.
fn media(content: &Value) -> Option<Media> {
    let text = |name: &str| content.get(name).and_then(Value::as_str);
    let body = text("body")?;
    Some(Media {
        url: text("url").map(str::to_owned),
        name: text("filename")
            .filter(|f| !f.is_empty())
            .unwrap_or(body)
            .to_owned(),
        body: body.to_owned(),
    })
}

/// The files of a gallery with its caption `body`. An item that is not an
/// image, a video, a sound or a file, or one past `GALLERY_MAX`, is unread;
/// a gallery without items cannot be read.
fn gallery(content: &Value, body: &str) -> What {
    let Some(all) = content
        .get("itemtypes")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    else {
        return What::Unread(UNREAD);
    };
    let items: Vec<Media> = all
        .iter()
        .take(GALLERY_MAX)
        .filter(|item| {
            matches!(
                item.get("itemtype").and_then(Value::as_str),
                Some("m.image" | "m.video" | "m.audio" | "m.file")
            )
        })
        .filter_map(media)
        .collect();
    What::Files {
        caption: Some(body.trim())
            .filter(|c| !c.is_empty())
            .map(str::to_owned),
        unread: all.len() - items.len(),
        items,
    }
}

/// The body without the quoted fallback of a reply.
pub(crate) fn unquoted(body: &str, relates: Option<&Value>) -> String {
    let lines: Vec<&str> = body.split('\n').collect();
    let start =
        if relates.and_then(|r| r.get("m.in_reply_to")).is_some() && lines[0].starts_with("> <") {
            lines
                .iter()
                .position(|l| l.is_empty())
                .map_or(lines.len(), |i| i + 1)
        } else {
            0
        };
    lines[start..].join("\n").trim().to_owned()
}

/// The type of the state event that holds a device's membership of a call
/// (MSC3401)
pub const CALL_MEMBER: &str = "org.matrix.msc3401.call.member";
/// How long a call membership lasts that names no `expires`, as in
/// matrix-js-sdk
pub const CALL_EXPIRES: Duration = Duration::from_hours(4);

/// The membership of a user's device in a call.
#[derive(Clone, Debug, PartialEq)]
pub struct CallMember {
    pub sender: String,
    pub state_key: String,
    /// What it holds; none once the device left
    pub content: Option<Value>,
    /// When it ends, in seconds since the epoch: `expires` after
    /// `created_ts`, else after the event
    pub ends: f64,
}

impl CallMember {
    /// A call membership; none for another event, and for one whose
    /// content lacks what matrix-js-sdk requires.
    #[must_use]
    pub fn parse(ev: &Value) -> Option<Self> {
        if ev.get("type").and_then(Value::as_str) != Some(CALL_MEMBER) {
            return None;
        }
        let fields = ev.get("content")?.as_object()?;
        let content = if fields.is_empty() {
            None
        } else {
            for name in ["application", "call_id", "device_id"] {
                fields.get(name)?.as_str()?;
            }
            fields.get("focus_active")?.get("type")?.as_str()?;
            Some(Value::Object(fields.clone()))
        };
        let ms = |name: &str| fields.get(name).and_then(Value::as_f64);
        let created = ms("created_ts")
            .or_else(|| ev.get("origin_server_ts").and_then(Value::as_f64))
            .unwrap_or(0.0);
        let expires = ms("expires").unwrap_or(CALL_EXPIRES.as_secs_f64() * 1000.0);
        Some(Self {
            sender: ev.get("sender")?.as_str()?.to_owned(),
            state_key: ev.get("state_key")?.as_str()?.to_owned(),
            content,
            ends: (created + expires) / 1000.0,
        })
    }

    /// True while the device is in the call at `now`.
    #[must_use]
    pub fn active(&self, now: f64) -> bool {
        self.content.is_some() && now < self.ends
    }
}

/// The answer to a sync.
pub struct Sync {
    pub next_batch: String,
    rooms: Value,
}

impl Sync {
    /// # Errors
    /// When the answer has no `next_batch`.
    pub fn parse(mut resp: Value) -> Result<Self> {
        Ok(Self {
            next_batch: key_str(&resp, "next_batch")?.to_owned(),
            rooms: resp.get_mut("rooms").map(Value::take).unwrap_or_default(),
        })
    }

    fn invites(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.rooms
            .get("invite")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
    }

    #[must_use]
    pub fn has_invites(&self) -> bool {
        self.invites().next().is_some()
    }

    /// Rooms `owner` invited `me` to, as the inviting server tells it.
    #[must_use]
    pub fn invites_from(&self, owner: &str, me: &str) -> Vec<String> {
        self.invites()
            .filter(|(_, data)| {
                data.pointer("/invite_state/events")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|e| {
                        member(e)
                            .is_some_and(|(user, membership)| user == me && membership == "invite")
                            && e.get("sender").and_then(Value::as_str) == Some(owner)
                    })
            })
            .map(|(room, _)| room.clone())
            .collect()
    }

    /// True when anyone but `users` joined a room, was invited or knocks.
    #[must_use]
    pub fn strangers(&self, room: &str, users: &[&str]) -> bool {
        let joined = self.rooms.get("join").and_then(|j| j.get(room));
        ["timeline", "state"]
            .iter()
            .filter_map(|part| joined?.get(part)?.get("events")?.as_array())
            .flatten()
            .filter_map(member)
            .any(|(user, membership)| present(membership) && !users.contains(&user))
    }

    /// Where the events a joined room had since the last sync, but this
    /// one left out, end.
    #[must_use]
    pub fn gap(&self, room: &str) -> Option<&str> {
        let timeline = self.rooms.get("join")?.get(room)?.get("timeline")?;
        if timeline.get("limited")? != true {
            return None;
        }
        timeline.get("prev_batch")?.as_str()
    }

    /// Puts `older` before the timeline of a joined room, but for events
    /// it has.
    pub fn fill(&mut self, room: &str, mut older: Vec<Value>) {
        let Some(Value::Array(timeline)) = self
            .rooms
            .get_mut("join")
            .and_then(|j| j.get_mut(room)?.get_mut("timeline")?.get_mut("events"))
        else {
            return;
        };
        older.retain(|ev| {
            let id = ev.get("event_id");
            id.is_none() || !timeline.iter().any(|t| t.get("event_id") == id)
        });
        timeline.splice(0..0, older);
    }

    /// The owner's messages and reactions in a joined room.
    #[must_use]
    pub fn inbound(&self, room: &str, owner: &str) -> Vec<Inbound> {
        self.rooms
            .get("join")
            .and_then(|j| j.get(room)?.get("timeline")?.get("events")?.as_array())
            .into_iter()
            .flatten()
            .filter_map(|ev| Inbound::parse(ev, owner))
            .collect()
    }

    /// The call memberships in a joined room, the room's state before its
    /// timeline.
    #[must_use]
    pub fn call_members(&self, room: &str) -> Vec<CallMember> {
        let joined = self.rooms.get("join").and_then(|j| j.get(room));
        ["state", "timeline"]
            .iter()
            .filter_map(|part| joined?.get(part)?.get("events")?.as_array())
            .flatten()
            .filter_map(CallMember::parse)
            .collect()
    }
}

/// The user and membership of an `m.room.member` event.
pub(crate) fn member(ev: &Value) -> Option<(&str, &str)> {
    if ev.get("type").and_then(Value::as_str) != Some("m.room.member") {
        return None;
    }
    Some((
        ev.get("state_key")?.as_str()?,
        ev.pointer("/content/membership")?.as_str()?,
    ))
}

/// True for a membership that lets a user read the room, or soon may.
pub(crate) fn present(membership: &str) -> bool {
    matches!(membership, "join" | "invite" | "knock")
}

/// True when a room's state shows a room of `users` alone: one of them
/// made it, it is joined by invite, and no one else is in it, invited or
/// knocking.
#[must_use]
pub fn private_room(state: &[Value], users: &[&str]) -> bool {
    let of = |kind: &str| {
        state
            .iter()
            .find(|e| e.get("type").and_then(Value::as_str) == Some(kind))
    };
    let made = of("m.room.create")
        .and_then(|e| e.get("sender")?.as_str())
        .is_some_and(|sender| users.contains(&sender));
    let invite_only = of("m.room.join_rules")
        .and_then(|e| e.pointer("/content/join_rule")?.as_str())
        == Some("invite");
    let mut members: Vec<&str> = state
        .iter()
        .filter_map(member)
        .filter(|(_, membership)| present(membership))
        .map(|(user, _)| user)
        .collect();
    members.sort_unstable();
    members.dedup();
    let mut want = users.to_vec();
    want.sort_unstable();
    made && invite_only && members == want
}

/// The requests of the client-server API the bot makes.
pub trait Api: Matrix {
    /// # Errors
    /// When the request fails.
    fn whoami(&mut self) -> Result<String> {
        let resp = self.call("GET", "/account/whoami", None, &[], DEFAULT_TIMEOUT)?;
        Ok(key_str(&resp, "user_id")?.to_owned())
    }

    /// Sends an event under the transaction id `txn`; its id.
    ///
    /// # Errors
    /// When the request fails.
    fn send(&mut self, room: &str, by: As, txn: &str, content: &Value) -> Result<Option<String>> {
        let resp = self.call(
            "PUT",
            &format!("/rooms/{}/send/m.room.message/{txn}", quote(room)),
            Some(content),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(resp
            .get("event_id")
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    /// Shows `user` typing in a room, or stops it.
    ///
    /// # Errors
    /// When the request fails.
    fn typing(&mut self, room: &str, by: As, user: &str, on: bool) -> Result<()> {
        let body = if on {
            json!({"typing": true, "timeout": TYPING_TIMEOUT.as_millis()})
        } else {
            json!({"typing": false})
        };
        self.call(
            "PUT",
            &format!("/rooms/{}/typing/{}", quote(room), quote(user)),
            Some(&body),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// # Errors
    /// When the request fails.
    fn receipt(&mut self, room: &str, by: As, event: &str) -> Result<()> {
        self.call(
            "POST",
            &format!("/rooms/{}/receipt/m.read/{}", quote(room), quote(event)),
            Some(&json!({})),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// A new direct chat with `invite`; its room id.
    ///
    /// # Errors
    /// When the request fails.
    fn create_dm(&mut self, by: As, invite: &str) -> Result<String> {
        let body = json!({"preset": "trusted_private_chat", "is_direct": true, "invite": [invite]});
        let resp = self.call(
            "POST",
            "/createRoom",
            Some(&body),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(key_str(&resp, "room_id")?.to_owned())
    }

    /// # Errors
    /// When the request fails.
    fn join(&mut self, room: &str) -> Result<()> {
        self.call(
            "POST",
            &format!("/join/{}", quote(room)),
            Some(&json!({})),
            &[],
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// # Errors
    /// When the request fails.
    fn leave(&mut self, room: &str, by: As) -> Result<()> {
        self.call(
            "POST",
            &format!("/rooms/{}/leave", quote(room)),
            Some(&json!({})),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// The state events of a room, as the homeserver holds them.
    ///
    /// # Errors
    /// When the request fails.
    fn room_state(&mut self, room: &str) -> Result<Vec<Value>> {
        let resp = self.call(
            "GET",
            &format!("/rooms/{}/state", quote(room)),
            None,
            &[],
            DEFAULT_TIMEOUT,
        )?;
        match resp {
            Value::Array(events) => Ok(events),
            _ => Err(Error::Malformed("room state is not a list".into())),
        }
    }

    /// An event of a room, as the homeserver holds it.
    ///
    /// # Errors
    /// When `id` is not an event id, the request fails, or the event is
    /// of another room.
    fn event(&mut self, room: &str, by: As, id: &str) -> Result<Value> {
        if !id.starts_with('$') {
            return Err(Error::Malformed(format!("event id {id:?}")));
        }
        let ev = self.call(
            "GET",
            &format!("/rooms/{}/event/{}", quote(room), quote(id)),
            None,
            &by.query(),
            EVENT_TIMEOUT,
        )?;
        if ev
            .get("room_id")
            .and_then(Value::as_str)
            .is_some_and(|r| r != room)
        {
            return Err(Error::Malformed("an event of another room".into()));
        }
        Ok(ev)
    }

    /// Puts the reaction `key` on the event `target` under the transaction
    /// id `txn`; the id of the reaction.
    ///
    /// # Errors
    /// When `target` is not an event id, or the request fails or names no
    /// event.
    fn react(&mut self, room: &str, by: As, txn: &str, target: &str, key: &str) -> Result<String> {
        if !target.starts_with('$') {
            return Err(Error::Malformed(format!("event id {target:?}")));
        }
        let body =
            json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": target, "key": key}});
        let resp = self.call(
            "PUT",
            &format!("/rooms/{}/send/m.reaction/{txn}", quote(room)),
            Some(&body),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(key_str(&resp, "event_id")?.to_owned())
    }

    /// Removes the event `id` under the transaction id `txn`.
    ///
    /// # Errors
    /// When `id` is not an event id, or the request fails.
    fn redact(&mut self, room: &str, by: As, txn: &str, id: &str) -> Result<()> {
        if !id.starts_with('$') {
            return Err(Error::Malformed(format!("event id {id:?}")));
        }
        self.call(
            "PUT",
            &format!("/rooms/{}/redact/{}/{txn}", quote(room), quote(id)),
            Some(&json!({})),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// The bot's display name in one room.
    ///
    /// # Errors
    /// When the request fails.
    fn set_room_name(&mut self, room: &str, user: &str, name: &str) -> Result<()> {
        let path = format!("/rooms/{}/state/m.room.member/{}", quote(room), quote(user));
        let mut member = self.call("GET", &path, None, &[], DEFAULT_TIMEOUT)?;
        member["displayname"] = json!(name);
        self.call("PUT", &path, Some(&member), &[], DEFAULT_TIMEOUT)?;
        Ok(())
    }

    /// # Errors
    /// When the request fails.
    fn set_displayname(&mut self, user: &str, by: As, name: Option<&str>) -> Result<()> {
        self.call(
            "PUT",
            &format!("/profile/{}/displayname", quote(user)),
            Some(&json!({"displayname": name})),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// # Errors
    /// When the request fails.
    fn set_avatar(&mut self, user: &str, by: As, url: &str) -> Result<()> {
        self.call(
            "PUT",
            &format!("/profile/{}/avatar_url", quote(user)),
            Some(&json!({"avatar_url": url})),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
    }

    /// Registers a user of the appservice; one that exists is fine.
    ///
    /// # Errors
    /// When the request fails.
    fn register(&mut self, username: &str) -> Result<()> {
        let body = json!({"type": "m.login.application_service", "username": username, "inhibit_login": true});
        match self.call("POST", "/register", Some(&body), &[], DEFAULT_TIMEOUT) {
            Err(err) if err.errcode().as_deref() != Some("M_USER_IN_USE") => Err(err),
            _ => Ok(()),
        }
    }

    /// Up to 100 events of a room before `from`, back to `to`, newest
    /// first; and where the next of them start, unless these are the last.
    ///
    /// # Errors
    /// When the request fails or the answer has no events.
    fn messages(
        &mut self,
        room: &str,
        by: As,
        from: &str,
        to: &str,
    ) -> Result<(Vec<Value>, Option<String>)> {
        let mut query = vec![("dir", "b"), ("from", from), ("to", to), ("limit", "100")];
        query.extend(by.query());
        let mut resp = self.call(
            "GET",
            &format!("/rooms/{}/messages", quote(room)),
            None,
            &query,
            PAGE_TIMEOUT,
        )?;
        let end = resp.get("end").and_then(Value::as_str).map(str::to_owned);
        match resp.get_mut("chunk").map(Value::take) {
            Some(Value::Array(events)) => Ok((events, end)),
            _ => Err(Error::Malformed("messages without a chunk".into())),
        }
    }

    /// Puts the call membership `key` of a room. With `delay`, it is a
    /// delayed event (MSC4140), whose `delay_id` the answer holds.
    ///
    /// # Errors
    /// When the request fails.
    fn call_member(
        &mut self,
        room: &str,
        by: As,
        key: &str,
        content: &Value,
        delay: Option<Duration>,
    ) -> Result<Value> {
        let delay = delay.map(|d| d.as_millis().to_string());
        let mut query = by.query();
        if let Some(ms) = &delay {
            query.push(("org.matrix.msc4140.delay", ms));
        }
        self.call(
            "PUT",
            &format!("/rooms/{}/state/{CALL_MEMBER}/{}", quote(room), quote(key)),
            Some(content),
            &query,
            DEFAULT_TIMEOUT,
        )
    }

    /// `restart`, `cancel` or `send` the delayed event `id`, as matrix-js-sdk
    /// does: the action in the path, else in the body.
    ///
    /// # Errors
    /// When the request fails.
    fn delayed(&mut self, id: &str, by: As, action: &str) -> Result<()> {
        let path = format!("{DELAYED_EVENTS}/{}", quote(id));
        let query = by.query();
        let first = self.call(
            "POST",
            &format!("{path}/{action}"),
            Some(&json!({})),
            &query,
            DEFAULT_TIMEOUT,
        );
        match first {
            Err(err) if unrecognized(&err) => {
                let body = json!({"action": action});
                self.call("POST", &path, Some(&body), &query, DEFAULT_TIMEOUT)?;
            }
            done => {
                done?;
            }
        }
        Ok(())
    }

    /// A token of `user` for a service off the homeserver to check, as
    /// `OpenID` has it.
    ///
    /// # Errors
    /// When the request fails.
    fn openid(&mut self, user: &str, by: As) -> Result<Value> {
        self.call(
            "POST",
            &format!("/user/{}/openid/request_token", quote(user)),
            Some(&json!({})),
            &by.query(),
            DEFAULT_TIMEOUT,
        )
    }

    /// New events since `since`, waiting up to `wait` for some; the first
    /// sync skips history.
    ///
    /// # Errors
    /// When the request fails.
    fn sync(&mut self, since: Option<&str>, by: As, wait: Duration) -> Result<Sync> {
        let wait = wait.as_millis().to_string();
        let mut query: Vec<(&str, &str)> = match since {
            None => vec![("filter", r#"{"room": {"timeline": {"limit": 0}}}"#)],
            Some(since) => vec![
                ("timeout", wait.as_str()),
                ("since", since),
                ("filter", r#"{"room": {"timeline": {"limit": 50}}}"#),
            ],
        };
        query.extend(by.query());
        Sync::parse(self.call("GET", "/sync", None, &query, SYNC_WAIT + DEFAULT_TIMEOUT)?)
    }
}

impl<T: Matrix + ?Sized> Api for T {}

/// Where the delayed events of MSC4140 are restarted, cancelled and sent
const DELAYED_EVENTS: &str = "/_matrix/client/unstable/org.matrix.msc4140/delayed_events";

/// True for a request the homeserver does not know.
#[must_use]
pub fn unrecognized(err: &Error) -> bool {
    matches!(err, Error::Http { status: 404, .. })
        || matches!(err, Error::Http { code, .. } if code == "M_UNRECOGNIZED")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A homeserver that answers `{}` and keeps how long each request may
    /// take.
    struct Timed(Vec<Duration>);

    impl Matrix for Timed {
        fn call(
            &mut self,
            _: &str,
            _: &str,
            _: Option<&Value>,
            _: &[(&str, &str)],
            timeout: Duration,
        ) -> Result<Value> {
            self.0.push(timeout);
            Ok(json!({}))
        }

        fn upload(&mut self, _: &mut dyn Source, _: u64, _: &str) -> Result<String> {
            Ok(String::new())
        }

        fn download(&mut self, _: &str, _: &mut dyn io::Write) -> Result<()> {
            Ok(())
        }

        fn upload_limit(&mut self) -> Result<Option<u64>> {
            Ok(None)
        }

        fn next_txn(&mut self) -> String {
            String::new()
        }
    }

    #[test]
    fn page_of_a_gap_waits_ten_seconds_at_most() {
        let mut matrix = Timed(Vec::new());
        assert!(matrix.messages("!r:e.org", As::Bot, "p0", "n").is_err());
        assert_eq!(matrix.0, [Duration::from_secs(10)]);
    }

    #[test]
    fn event_waits_five_seconds_at_most() {
        let mut matrix = Timed(Vec::new());
        matrix.event("!r:e.org", As::Bot, "$e").expect("event");
        assert_eq!(matrix.0, [Duration::from_secs(5)]);
    }

    fn decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' => {
                    out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).expect("hex"));
                    i += 3;
                }
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).expect("UTF-8")
    }

    #[test]
    fn quoting_round_trips() {
        let atoms = [
            "a",
            "Z9",
            " ",
            "&",
            "=",
            "+",
            "%",
            "/",
            "?",
            "#",
            ":",
            "!",
            "\"",
            "{",
            "\u{e4}",
            "\u{1F600}",
            "_.~-",
        ];
        let mut seed: u64 = 11;
        for _ in 0..200 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let text: String = (0..8)
                .map(|k| {
                    atoms[usize::try_from((seed >> (k * 5)) % atoms.len() as u64).expect("small")]
                })
                .collect();
            for quoted in [quote(&text), urlencode(&[("k", &text)])[2..].to_owned()] {
                assert!(
                    quoted
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_.~%+-".contains(c)),
                    "{quoted}"
                );
                assert_eq!(decode(&quoted), text);
            }
        }
    }

    #[test]
    fn video_is_a_file() {
        let ev = serde_json::json!({"type": "m.room.message", "sender": "@o:e.org",
            "event_id": "$v", "origin_server_ts": 2000,
            "content": {"msgtype": "m.video", "body": "clip.mp4", "url": "mxc://e.org/v"}});
        let parsed = Inbound::parse(&ev, "@o:e.org").expect("a message");
        assert_eq!(
            parsed.what,
            What::File(Media {
                url: Some("mxc://e.org/v".into()),
                name: "clip.mp4".into(),
                body: "clip.mp4".into(),
            })
        );
        assert_eq!((parsed.id.as_deref(), parsed.ts), (Some("$v"), 2.0));
    }

    #[test]
    fn only_a_voice_message_is_heard() {
        let audio = |extra: serde_json::Value| {
            let mut content = serde_json::json!({"msgtype": "m.audio", "body": "song.mp3",
                "url": "mxc://e.org/a"});
            content
                .as_object_mut()
                .expect("an object")
                .extend(extra.as_object().expect("an object").clone());
            let ev = serde_json::json!({"type": "m.room.message", "sender": "@o:e.org",
                "content": content});
            Inbound::parse(&ev, "@o:e.org").expect("a message").what
        };
        assert!(matches!(audio(serde_json::json!({})), What::File(_)));
        assert!(matches!(
            audio(serde_json::json!({"org.matrix.msc3245.voice": {}})),
            What::Voice(_)
        ));
    }

    fn parsed(kind: &str, content: Value, sender: &str) -> Option<Inbound> {
        let mut ev = json!({"type": kind, "sender": sender, "event_id": "$x",
            "origin_server_ts": 1000});
        ev["content"] = content;
        Inbound::parse(&ev, "@o:e.org")
    }

    fn what(kind: &str, content: Value) -> Option<What> {
        parsed(kind, content, "@o:e.org").map(|p| p.what)
    }

    #[test]
    fn reply_drops_its_fallback_quote() {
        let reply = json!({"m.in_reply_to": {"event_id": "$q"}});
        for body in ["> <@b:e.org> hi\n> there\n\nok", "ok"] {
            let got = parsed(
                "m.room.message",
                json!({"msgtype": "m.text", "body": body, "m.relates_to": reply}),
                "@o:e.org",
            )
            .expect("a message");
            assert_eq!(got.what, What::Text("ok".into()));
            assert_eq!(got.reply_to.as_deref(), Some("$q"));
            assert_eq!(got.thread, None);
        }
    }

    #[test]
    fn edit_takes_its_new_text() {
        let edit = |new: Value| {
            let mut content = json!({"msgtype": "m.text", "body": "* fixed",
                "m.relates_to": {"rel_type": "m.replace", "event_id": "$old"}});
            if !new.is_null() {
                content["m.new_content"] = new;
            }
            what("m.room.message", content)
        };
        assert_eq!(
            edit(json!({"msgtype": "m.text", "body": "fixed"})),
            Some(What::Edit {
                target: "$old".into(),
                text: "fixed".into()
            })
        );
        assert_eq!(
            edit(json!({"msgtype": "m.emote", "body": "waves"})),
            Some(What::Edit {
                target: "$old".into(),
                text: "* waves".into()
            })
        );
        assert_eq!(edit(json!({"msgtype": "m.notice", "body": "fixed"})), None);
        assert_eq!(edit(Value::Null), None);
        assert_eq!(
            edit(json!({"msgtype": "m.image", "body": "p.png", "url": "mxc://e.org/p"})),
            None
        );
    }

    #[test]
    fn redaction_names_its_target() {
        let top = json!({"type": "m.room.redaction", "sender": "@o:e.org", "redacts": "$a",
            "origin_server_ts": 1000, "content": {}});
        assert_eq!(
            Inbound::parse(&top, "@o:e.org").map(|p| p.what),
            Some(What::Redaction {
                target: "$a".into()
            })
        );
        assert_eq!(
            what("m.room.redaction", json!({"redacts": "$b"})),
            Some(What::Redaction {
                target: "$b".into()
            })
        );
        assert_eq!(what("m.room.redaction", json!({})), None);
    }

    #[test]
    fn reaction_names_its_key_and_target() {
        assert_eq!(
            what(
                "m.reaction",
                json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": "$t", "key": "x"}})
            ),
            Some(What::Reaction {
                key: "x".into(),
                target: Some("$t".into())
            })
        );
    }

    #[test]
    fn unreadable_kinds_are_named() {
        let poll = json!({"m.relates_to": {}});
        assert_eq!(
            what("m.sticker", json!({"body": "cat", "url": "mxc://e.org/s"})),
            Some(What::Unread("a sticker"))
        );
        for kind in ["m.poll.start", "org.matrix.msc3381.poll.start"] {
            assert_eq!(what(kind, poll.clone()), Some(What::Unread("a poll")));
        }
        assert_eq!(
            what(
                "m.room.encrypted",
                json!({"algorithm": "m.megolm.v1.aes-sha2"})
            ),
            Some(What::Unread(ENCRYPTED))
        );
        assert_eq!(
            what(
                "m.room.message",
                json!({"msgtype": "m.key.verification.request", "body": "verify"})
            ),
            Some(What::Unread("that kind of message"))
        );
        for kind in [
            "m.poll.response",
            "org.matrix.msc3381.poll.end",
            "m.room.topic",
            "m.call.invite",
        ] {
            assert_eq!(what(kind, poll.clone()), None, "{kind}");
        }
    }

    fn item(kind: &str, extra: &Value) -> Value {
        let mut item = json!({"itemtype": kind, "body": "a.png", "url": "mxc://e.org/a",
            "info": {"mimetype": "image/png"}});
        for (k, v) in extra.as_object().into_iter().flatten() {
            item[k] = v.clone();
        }
        item
    }

    fn gallery(caption: &str, items: &Value) -> Option<What> {
        what(
            "m.room.message",
            json!({"msgtype": "dm.filament.gallery", "body": caption, "itemtypes": items}),
        )
    }

    #[test]
    fn gallery_holds_its_files_and_its_caption() {
        let a = Media {
            url: Some("mxc://e.org/a".into()),
            name: "a.png".into(),
            body: "a.png".into(),
        };
        for msgtype in ["m.gallery", "dm.filament.gallery"] {
            let items = json!([
                item("m.image", &json!({})),
                item(
                    "m.video",
                    &json!({"body": "Look", "filename": "b.mp4", "url": "mxc://e.org/b"})
                )
            ]);
            assert_eq!(
                what(
                    "m.room.message",
                    json!({"msgtype": msgtype, "body": "Two", "itemtypes": items})
                ),
                Some(What::Files {
                    caption: Some("Two".into()),
                    items: vec![
                        a.clone(),
                        Media {
                            url: Some("mxc://e.org/b".into()),
                            name: "b.mp4".into(),
                            body: "Look".into(),
                        }
                    ],
                    unread: 0,
                }),
                "{msgtype}"
            );
        }
        let voice = item("m.audio", &json!({"org.matrix.msc3245.voice": {}}));
        assert_eq!(
            gallery("", &json!([voice, item("m.file", &json!({}))])),
            Some(What::Files {
                caption: None,
                items: vec![a.clone(), a.clone()],
                unread: 0,
            })
        );
    }

    #[test]
    fn gallery_counts_the_items_it_cannot_read() {
        let encrypted = json!({"itemtype": "m.image", "body": "e.png",
            "file": {"url": "mxc://e.org/e"}});
        assert_eq!(
            gallery(
                "Some",
                &json!([
                    encrypted,
                    item("m.location", &json!({})),
                    {"body": "x"},
                    "not an item",
                    item("m.image", &json!({"body": null})),
                ])
            ),
            Some(What::Files {
                caption: Some("Some".into()),
                items: vec![Media {
                    url: None,
                    name: "e.png".into(),
                    body: "e.png".into(),
                }],
                unread: 4,
            })
        );
        let many: Vec<Value> = (0..105).map(|_| item("m.image", &json!({}))).collect();
        let Some(What::Files { items, unread, .. }) = gallery("", &Value::Array(many)) else {
            panic!("a gallery");
        };
        assert_eq!((items.len(), unread), (100, 5));
    }

    #[test]
    fn gallery_without_items_cannot_be_read() {
        for items in &[json!([]), json!({}), json!("a.png"), Value::Null] {
            assert_eq!(
                gallery("x", items),
                Some(What::Unread("that kind of message")),
                "{items}"
            );
        }
    }

    #[test]
    fn message_without_a_kind_or_a_body_cannot_be_read() {
        for content in [
            json!({"body": "hi"}),
            json!({"msgtype": "m.text"}),
            json!({"msgtype": "m.image", "url": "mxc://e.org/a"}),
            json!({"msgtype": "m.text", "body": 5}),
        ] {
            assert_eq!(
                what("m.room.message", content.clone()),
                Some(What::Unread("that kind of message")),
                "{content}"
            );
        }
        assert_eq!(what("m.room.message", json!({"msgtype": "m.notice"})), None);
        let deleted = json!({"type": "m.room.message", "sender": "@o:e.org", "content": {},
            "unsigned": {"redacted_because": {"type": "m.room.redaction"}}});
        assert_eq!(Inbound::parse(&deleted, "@o:e.org"), None);
    }

    #[test]
    fn unknown_event_is_unread_unless_it_is_no_message() {
        let named = |kind: &str, content: Value| parsed(kind, content, "@o:e.org");
        let unknown = named("com.example.thing", json!({"body": "x"})).expect("an event");
        assert_eq!(unknown.what, What::Unread("that kind of message"));
        assert_eq!(unknown.kind, "com.example.thing");
        let verify = named("m.key.verification.start", json!({})).expect("an event");
        assert_eq!(verify.what, What::Unanswered);
        assert_eq!(verify.kind, "m.key.verification.start");
        let message =
            named("m.room.message", json!({"msgtype": "dm.filament.poll"})).expect("an event");
        assert_eq!(message.kind, "m.room.message dm.filament.poll");
        let odd = named("a b\nc", json!({"msgtype": "x\ny"})).expect("an event");
        assert_eq!(odd.kind, "abc xy");
        for kind in [
            "m.room.member",
            "m.room.name",
            "m.room.power_levels",
            "m.call.hangup",
            "org.matrix.msc3401.call.member",
            "m.rtc.notification",
            "org.matrix.msc4075.rtc.notification",
            "m.poll.end",
            "org.matrix.msc3381.poll.response",
            "m.beacon",
            "org.matrix.msc3672.beacon",
        ] {
            assert_eq!(named(kind, json!({})), None, "{kind}");
        }
        let state = json!({"type": "com.example.thing", "sender": "@o:e.org",
            "state_key": "", "content": {"body": "x"}});
        assert_eq!(Inbound::parse(&state, "@o:e.org"), None);
    }

    #[test]
    fn emote_and_location_are_text_and_a_notice_is_none() {
        assert_eq!(
            what(
                "m.room.message",
                json!({"msgtype": "m.emote", "body": "/waves"})
            ),
            Some(What::Text("* /waves".into()))
        );
        assert_eq!(
            what(
                "m.room.message",
                json!({"msgtype": "m.notice", "body": "note"})
            ),
            None
        );
        assert_eq!(
            what(
                "m.room.message",
                json!({"msgtype": "m.location", "body": "Home", "geo_uri": "geo:60.1,24.9"})
            ),
            Some(What::Text("Location: Home (geo:60.1,24.9)".into()))
        );
        assert_eq!(
            what(
                "m.room.message",
                json!({"msgtype": "m.location", "body": "Home"})
            ),
            Some(What::Text("Location: Home".into()))
        );
    }

    #[test]
    fn thread_message_replies_to_its_root_unless_it_replies() {
        let in_thread = |falling_back: bool| {
            parsed(
                "m.room.message",
                json!({"msgtype": "m.text", "body": "ok", "m.relates_to": {
                    "rel_type": "m.thread", "event_id": "$root", "is_falling_back": falling_back,
                    "m.in_reply_to": {"event_id": "$last"}}}),
                "@o:e.org",
            )
            .expect("a message")
        };
        let fallback = in_thread(true);
        assert_eq!(
            (fallback.thread.as_deref(), fallback.reply_to),
            (Some("$root"), None)
        );
        let reply = in_thread(false);
        assert_eq!(
            (reply.thread.as_deref(), reply.reply_to.as_deref()),
            (Some("$root"), Some("$last"))
        );
        let bare = parsed(
            "m.room.message",
            json!({"msgtype": "m.text", "body": "ok",
                "m.relates_to": {"rel_type": "m.thread", "event_id": "$root"}}),
            "@o:e.org",
        )
        .expect("a message");
        assert_eq!(
            (bare.thread.as_deref(), bare.reply_to),
            (Some("$root"), None)
        );
    }

    #[test]
    fn thread_message_keeps_the_target_of_its_fallback() {
        let in_thread = |falling_back: bool| {
            parsed(
                "m.room.message",
                json!({"msgtype": "m.text", "body": "ok", "m.relates_to": {
                    "rel_type": "m.thread", "event_id": "$root", "is_falling_back": falling_back,
                    "m.in_reply_to": {"event_id": "$last"}}}),
                "@o:e.org",
            )
            .expect("a message")
            .fallback
        };
        assert_eq!(in_thread(true).as_deref(), Some("$last"));
        assert_eq!(in_thread(false), None);
    }

    #[test]
    fn only_the_owner_edits_redacts_and_reacts() {
        let stranger = "@x:evil";
        assert!(
            parsed(
                "m.room.message",
                json!({"msgtype": "m.text", "body": "* rm", "m.new_content":
                    {"msgtype": "m.text", "body": "rm"},
                    "m.relates_to": {"rel_type": "m.replace", "event_id": "$old"}}),
                stranger
            )
            .is_none()
        );
        assert!(parsed("m.room.redaction", json!({"redacts": "$a"}), stranger).is_none());
        assert!(
            parsed(
                "m.reaction",
                json!({"m.relates_to": {"event_id": "$t", "key": "x"}}),
                stranger
            )
            .is_none()
        );
        for kind in ["m.sticker", "m.room.encrypted", "m.poll.start"] {
            assert!(
                parsed(kind, json!({"body": "x"}), stranger).is_none(),
                "{kind}"
            );
        }
    }

    fn call_member(content: &Value) -> Value {
        json!({"type": CALL_MEMBER, "sender": "@o:e.org", "origin_server_ts": 1_000_000,
            "state_key": "_@o:e.org_PHONE_m.call", "content": content})
    }

    /// The content of a membership as Element Call sends it.
    fn joined() -> Value {
        json!({"application": "m.call", "call_id": "", "scope": "m.room", "device_id": "PHONE",
            "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
            "foci_preferred": [{"type": "livekit",
                "livekit_service_url": "https://rtc.e.org/jwt", "livekit_alias": "!r:e.org"}],
            "expires": 14_400_000, "m.call.intent": "audio"})
    }

    #[test]
    fn call_member_holds_its_content_until_it_ends() {
        let member = CallMember::parse(&call_member(&joined())).expect("a membership");
        assert_eq!(member.sender, "@o:e.org");
        assert_eq!(member.state_key, "_@o:e.org_PHONE_m.call");
        assert_eq!(member.content, Some(joined()));
        assert!((member.ends - 15_400.0).abs() < f64::EPSILON);
        assert!(member.active(15_399.0));
        assert!(!member.active(15_400.0));
        let mut renewed = joined();
        renewed["created_ts"] = json!(2_000_000);
        renewed["expires"] = json!(60_000);
        let member = CallMember::parse(&call_member(&renewed)).expect("a membership");
        assert!((member.ends - 2060.0).abs() < f64::EPSILON);
        let mut bare = joined();
        bare.as_object_mut().expect("an object").remove("expires");
        let member = CallMember::parse(&call_member(&bare)).expect("a membership");
        assert!((member.ends - (1000.0 + 4.0 * 3600.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn empty_call_member_has_left() {
        let member = CallMember::parse(&call_member(&json!({}))).expect("a membership");
        assert_eq!(member.content, None);
        assert!(!member.active(0.0));
    }

    #[test]
    fn call_member_without_what_matrix_js_sdk_requires_is_none() {
        for name in ["application", "call_id", "device_id", "focus_active"] {
            let mut content = joined();
            content.as_object_mut().expect("an object").remove(name);
            assert_eq!(CallMember::parse(&call_member(&content)), None, "{name}");
        }
        let mut odd = joined();
        odd["focus_active"] = json!({"focus_selection": "x"});
        assert_eq!(CallMember::parse(&call_member(&odd)), None);
        let mut other = call_member(&joined());
        other["type"] = json!("m.room.member");
        assert_eq!(CallMember::parse(&other), None);
        let mut keyless = call_member(&joined());
        keyless
            .as_object_mut()
            .expect("an object")
            .remove("state_key");
        assert_eq!(CallMember::parse(&keyless), None);
    }

    #[test]
    fn call_members_of_a_room_come_state_first() {
        let left = call_member(&json!({}));
        let sync = Sync::parse(json!({"next_batch": "n", "rooms": {"join": {"!r:e.org": {
            "state": {"events": [call_member(&joined())]},
            "timeline": {"events": [left, {"type": "m.room.message", "content": {}}]}}}}}))
        .expect("a sync");
        let members = sync.call_members("!r:e.org");
        assert_eq!(
            members
                .iter()
                .map(|m| m.content.is_some())
                .collect::<Vec<_>>(),
            [true, false]
        );
        assert!(sync.call_members("!x:e.org").is_empty());
    }

    #[test]
    fn delayed_event_action_falls_back_to_the_body() {
        struct Old(Vec<(String, Option<Value>)>);
        impl Matrix for Old {
            fn call(
                &mut self,
                _: &str,
                path: &str,
                body: Option<&Value>,
                _: &[(&str, &str)],
                _: Duration,
            ) -> Result<Value> {
                self.0.push((path.to_owned(), body.cloned()));
                if path.ends_with("/restart") {
                    return Err(Error::Http {
                        status: 400,
                        code: "M_UNRECOGNIZED".into(),
                        body: Vec::new(),
                    });
                }
                Ok(json!({}))
            }
            fn upload(&mut self, _: &mut dyn Source, _: u64, _: &str) -> Result<String> {
                Ok(String::new())
            }
            fn download(&mut self, _: &str, _: &mut dyn io::Write) -> Result<()> {
                Ok(())
            }
            fn upload_limit(&mut self) -> Result<Option<u64>> {
                Ok(None)
            }
            fn next_txn(&mut self) -> String {
                String::new()
            }
        }
        let mut old = Old(Vec::new());
        old.delayed("d/1", As::Bot, "restart").expect("restarted");
        let path = "/_matrix/client/unstable/org.matrix.msc4140/delayed_events/d%2F1";
        assert_eq!(
            old.0,
            [
                (format!("{path}/restart"), Some(json!({}))),
                (path.to_owned(), Some(json!({"action": "restart"}))),
            ]
        );
    }

    #[test]
    fn only_a_room_of_the_two_is_private() {
        let users = ["@o:e.org", "@b:e.org"];
        let room = |creator: &str, rule: &str, members: &[(&str, &str)]| {
            let mut state = vec![
                serde_json::json!({"type": "m.room.create", "sender": creator, "state_key": ""}),
                serde_json::json!({"type": "m.room.join_rules", "state_key": "",
                                   "content": {"join_rule": rule}}),
            ];
            state.extend(members.iter().map(|(user, membership)| {
                serde_json::json!({"type": "m.room.member", "state_key": user,
                                   "content": {"membership": membership}})
            }));
            state
        };
        let two = [("@o:e.org", "join"), ("@b:e.org", "join")];
        assert!(private_room(&room("@o:e.org", "invite", &two), &users));
        assert!(private_room(
            &room(
                "@b:e.org",
                "invite",
                &[two[0], two[1], ("@x:evil", "leave")]
            ),
            &users
        ));
        assert!(!private_room(&room("@x:evil", "invite", &two), &users));
        assert!(!private_room(&room("@o:e.org", "public", &two), &users));
        for membership in ["invite", "knock", "join"] {
            assert!(!private_room(
                &room(
                    "@o:e.org",
                    "invite",
                    &[two[0], two[1], ("@x:evil", membership)]
                ),
                &users
            ));
        }
        assert!(!private_room(&[], &users));
    }
}
