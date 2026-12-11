//! The events a sync brings, and what the bot reads in them.

use std::time::Duration;

use serde_json::Value;

use crate::Result;
use crate::json::key_str;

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
    /// A vote in the poll `poll`: the ids of the answers picked
    Vote {
        poll: String,
        answers: Vec<String>,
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
            "m.poll.response" | "org.matrix.msc3381.poll.response" => {
                if rel("rel_type") != Some("m.reference") {
                    return None;
                }
                let answers = content
                    .get("m.selections")
                    .or_else(|| content.pointer("/org.matrix.msc3381.poll.response/answers"))?
                    .as_array()?;
                What::Vote {
                    poll: rel("event_id")?.to_owned(),
                    answers: answers
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                }
            }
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

/// True for a type of event that is no message: room state, a call, the
/// end of a poll, and a step of a shared live location.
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
            "m.poll.end" | "org.matrix.msc3381.poll.end" | "m.beacon" | "org.matrix.msc3672.beacon"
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
    /// When it was made, in ms since the epoch: `created_ts`, else the
    /// event's time
    pub created: f64,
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
            created,
        })
    }

    /// True while the device is in the call at `now`.
    #[must_use]
    pub fn active(&self, now: f64) -> bool {
        self.content.is_some() && now < self.ends
    }
}

/// A user's presence, as a sync gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Presence {
    /// `online`, `unavailable` or `offline`
    pub presence: String,
    /// Seconds since the user was last active
    pub last_active_ago: Option<f64>,
    pub currently_active: Option<bool>,
}

/// The answer to a sync.
pub struct Sync {
    pub next_batch: String,
    rooms: Value,
    presence: Value,
}

impl Sync {
    /// # Errors
    /// When the answer has no `next_batch`.
    pub fn parse(mut resp: Value) -> Result<Self> {
        Ok(Self {
            next_batch: key_str(&resp, "next_batch")?.to_owned(),
            rooms: resp.get_mut("rooms").map(Value::take).unwrap_or_default(),
            presence: resp
                .get_mut("presence")
                .map(Value::take)
                .unwrap_or_default(),
        })
    }

    /// True when it names no room and brings no presence: nothing came
    /// before its wait ended. A room with ephemeral events alone counts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let no_presence = self
            .presence
            .get("events")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
        no_presence
            && self.rooms.as_object().is_none_or(|kinds| {
                kinds
                    .values()
                    .all(|rooms| rooms.as_object().is_none_or(serde_json::Map::is_empty))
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

    /// The time of the newest message or reaction of `owner` in the
    /// timeline of a joined room, in seconds since the epoch.
    #[must_use]
    pub fn owner_said(&self, room: &str, owner: &str) -> Option<f64> {
        self.inbound(room, owner)
            .iter()
            .map(|ev| ev.ts)
            .filter(|ts| *ts > 0.0)
            .max_by(f64::total_cmp)
    }

    /// The events in the timeline of a joined room, in order, each with
    /// whether it is a message that `owner` did not send; an edit is none.
    #[must_use]
    pub fn timeline_ids(&self, room: &str, owner: &str) -> Vec<(&str, bool)> {
        self.rooms
            .get("join")
            .and_then(|j| j.get(room)?.get("timeline")?.get("events")?.as_array())
            .into_iter()
            .flatten()
            .filter_map(|ev| {
                let message = ev.get("type").and_then(Value::as_str) == Some("m.room.message")
                    && ev.get("sender").and_then(Value::as_str) != Some(owner)
                    && ev.get("state_key").is_none()
                    && ev
                        .pointer("/content/m.relates_to/rel_type")
                        .and_then(Value::as_str)
                        != Some("m.replace");
                Some((ev.get("event_id")?.as_str()?, message))
            })
            .collect()
    }

    /// The ephemeral events of the type `kind` in a joined room.
    fn ephemeral<'a>(&'a self, room: &str, kind: &'a str) -> impl Iterator<Item = &'a Value> {
        self.rooms
            .get("join")
            .and_then(|j| j.get(room)?.get("ephemeral")?.get("events")?.as_array())
            .into_iter()
            .flatten()
            .filter(move |ev| ev.get("type").and_then(Value::as_str) == Some(kind))
    }

    /// The newest public read receipt of `user` in the main timeline of a
    /// joined room: the event it is on, and its time in seconds since the
    /// epoch. A receipt of a thread is none.
    #[must_use]
    pub fn read_receipt(&self, room: &str, user: &str) -> Option<(String, f64)> {
        self.ephemeral(room, "m.receipt")
            .filter_map(|ev| ev.get("content")?.as_object())
            .flatten()
            .filter_map(|(event, kinds)| {
                let read = kinds.get("m.read")?.get(user)?;
                let thread = read.get("thread_id").and_then(Value::as_str);
                if thread.is_some_and(|thread| thread != "main") {
                    return None;
                }
                Some((event.clone(), read.get("ts")?.as_f64()? / 1000.0))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Whether `user` types in a joined room, by the last `m.typing` of
    /// the sync; none when it has none.
    #[must_use]
    pub fn typing(&self, room: &str, user: &str) -> Option<bool> {
        self.ephemeral(room, "m.typing").last().map(|ev| {
            ev.pointer("/content/user_ids")
                .and_then(Value::as_array)
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(user)))
        })
    }

    /// The last presence of `user` in the sync; one that is not `online`,
    /// `unavailable` or `offline` is none.
    #[must_use]
    pub fn presence(&self, user: &str) -> Option<Presence> {
        let content = self
            .presence
            .get("events")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .rev()
            .find(|ev| {
                ev.get("type").and_then(Value::as_str) == Some("m.presence")
                    && ev.get("sender").and_then(Value::as_str) == Some(user)
            })?
            .get("content")?;
        let presence = content.get("presence")?.as_str()?;
        if !matches!(presence, "online" | "unavailable" | "offline") {
            return None;
        }
        Some(Presence {
            presence: presence.to_owned(),
            last_active_ago: content
                .get("last_active_ago")
                .and_then(Value::as_f64)
                .map(|ms| ms / 1000.0),
            currently_active: content.get("currently_active").and_then(Value::as_bool),
        })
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
    fn vote_names_its_poll_and_answers_in_either_form() {
        let to = json!({"rel_type": "m.reference", "event_id": "$p"});
        let vote = Some(What::Vote {
            poll: "$p".into(),
            answers: vec!["2".into()],
        });
        assert_eq!(
            what(
                "m.poll.response",
                json!({"m.relates_to": to, "m.selections": ["2"]})
            ),
            vote
        );
        assert_eq!(
            what(
                "org.matrix.msc3381.poll.response",
                json!({"m.relates_to": to,
                    "org.matrix.msc3381.poll.response": {"answers": ["2"]}})
            ),
            vote
        );
        let annotation = json!({"rel_type": "m.annotation", "event_id": "$p"});
        for content in [
            json!({"m.selections": ["2"]}),
            json!({"m.relates_to": annotation, "m.selections": ["2"]}),
            json!({"m.relates_to": to}),
            json!({"m.relates_to": to, "m.selections": "2"}),
        ] {
            assert_eq!(what("m.poll.response", content.clone()), None, "{content}");
        }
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

    /// A sync of the room `!r:e.org` with `timeline` and `ephemeral`
    /// events, and `presence` events.
    fn seen_sync(timeline: &Value, ephemeral: &Value, presence: &Value) -> Sync {
        Sync::parse(json!({"next_batch": "n", "presence": {"events": presence},
            "rooms": {"join": {"!r:e.org": {"timeline": {"events": timeline},
                "ephemeral": {"events": ephemeral}}}}}))
        .expect("a sync")
    }

    #[test]
    fn sync_with_presence_or_ephemeral_events_alone_is_not_empty() {
        let empty = |resp: Value| Sync::parse(resp).expect("a sync").is_empty();
        assert!(empty(json!({"next_batch": "n"})));
        assert!(empty(
            json!({"next_batch": "n", "presence": {"events": []}})
        ));
        assert!(!empty(json!({"next_batch": "n", "presence": {"events": [
            {"type": "m.presence", "sender": "@o:e.org", "content": {"presence": "online"}}]}})));
        assert!(!empty(
            json!({"next_batch": "n", "rooms": {"join": {"!r:e.org": {
            "ephemeral": {"events": [{"type": "m.typing", "content": {"user_ids": []}}]}}}}})
        ));
    }

    #[test]
    fn read_receipt_is_the_owners_newest_public_one() {
        let sync = seen_sync(
            &json!([]),
            &json!([
                {"type": "m.receipt", "content": {
                    "$a": {"m.read": {"@o:e.org": {"ts": 1000}, "@x:e.org": {"ts": 9000}}},
                    "$b": {"m.read": {"@o:e.org": {"ts": 3000, "thread_id": "main"}},
                           "m.read.private": {"@o:e.org": {"ts": 8000}}}}},
                {"type": "m.receipt", "content": {
                    "$c": {"m.read.private": {"@o:e.org": {"ts": 7000}}},
                    "$d": {"m.read": {"@x:e.org": {"ts": 6000}}},
                    "$t": {"m.read": {"@o:e.org": {"ts": 5000, "thread_id": "$root"}}}}}
            ]),
            &json!([]),
        );
        assert_eq!(
            sync.read_receipt("!r:e.org", "@o:e.org"),
            Some(("$b".to_owned(), 3.0))
        );
        assert_eq!(sync.read_receipt("!x:e.org", "@o:e.org"), None);
        let others = seen_sync(
            &json!([]),
            &json!([{"type": "m.receipt", "content": {
                "$a": {"m.read": {"@x:e.org": {"ts": 1000}}},
                "$b": {"m.read": {"@o:e.org": {}}}}}]),
            &json!([]),
        );
        assert_eq!(others.read_receipt("!r:e.org", "@o:e.org"), None);
    }

    #[test]
    fn typing_is_the_owners_in_the_last_typing_event() {
        let typing = |ids: &[&str]| json!({"type": "m.typing", "content": {"user_ids": ids}});
        let owner_types = |events: &Value| {
            seen_sync(&json!([]), events, &json!([])).typing("!r:e.org", "@o:e.org")
        };
        let (owner, other) = ("@o:e.org", "@x:e.org");
        assert_eq!(owner_types(&json!([typing(&[other, owner])])), Some(true));
        assert_eq!(
            owner_types(&json!([typing(&[owner]), typing(&[other])])),
            Some(false)
        );
        assert_eq!(owner_types(&json!([typing(&[])])), Some(false));
        let none = json!([{"type": "m.receipt", "content": {}}]);
        assert_eq!(owner_types(&none), None);
        let elsewhere = seen_sync(&json!([]), &json!([typing(&[owner])]), &json!([]));
        assert_eq!(elsewhere.typing("!x:e.org", "@o:e.org"), None);
    }

    #[test]
    fn presence_is_the_owners_last() {
        let presence = |sender: &str, content: Value| json!({"type": "m.presence", "sender": sender, "content": content});
        let sync = seen_sync(
            &json!([]),
            &json!([]),
            &json!([
                presence("@o:e.org", json!({"presence": "unavailable"})),
                presence(
                    "@o:e.org",
                    json!({"presence": "online", "last_active_ago": 5000,
                    "currently_active": true})
                ),
                presence("@x:e.org", json!({"presence": "offline"}))
            ]),
        );
        assert_eq!(
            sync.presence("@o:e.org"),
            Some(Presence {
                presence: "online".into(),
                last_active_ago: Some(5.0),
                currently_active: Some(true),
            })
        );
        assert_eq!(sync.presence("@y:e.org"), None);
        let odd = seen_sync(
            &json!([]),
            &json!([]),
            &json!([presence("@o:e.org", json!({"presence": "away\u{1b}"}))]),
        );
        assert_eq!(odd.presence("@o:e.org"), None);
        let bare = seen_sync(
            &json!([]),
            &json!([]),
            &json!([presence("@o:e.org", json!({"presence": "offline"}))]),
        );
        assert_eq!(
            bare.presence("@o:e.org"),
            Some(Presence {
                presence: "offline".into(),
                last_active_ago: None,
                currently_active: None,
            })
        );
    }

    #[test]
    fn owner_said_and_the_newest_message_of_the_bot() {
        let ev = |id: &str, sender: &str, ts: i64, kind: &str, content: Value| {
            json!({"type": kind, "event_id": id, "sender": sender, "origin_server_ts": ts,
                "content": content})
        };
        let text = json!({"msgtype": "m.text", "body": "hi"});
        let notice = json!({"msgtype": "m.notice", "body": "hi"});
        let edit = json!({"msgtype": "m.text", "body": "* hi",
            "m.new_content": {"msgtype": "m.text", "body": "hi"},
            "m.relates_to": {"rel_type": "m.replace", "event_id": "$b1"}});
        let reaction = json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": "$b1",
            "key": "x"}});
        let sync = seen_sync(
            &json!([
                ev("$o1", "@o:e.org", 1000, "m.room.message", text.clone()),
                ev("$b1", "@bot:e.org", 2000, "m.room.message", notice),
                ev("$o2", "@o:e.org", 3000, "m.reaction", reaction),
                ev("$b2", "@bot:e.org", 4000, "m.reaction", json!({})),
                ev("$b3", "@bot:e.org", 5000, "m.room.message", edit),
                ev("$x", "@x:e.org", 6000, "m.room.message", text)
            ]),
            &json!([]),
            &json!([]),
        );
        assert_eq!(sync.owner_said("!r:e.org", "@o:e.org"), Some(3.0));
        assert_eq!(
            sync.timeline_ids("!r:e.org", "@o:e.org"),
            [
                ("$o1", false),
                ("$b1", true),
                ("$o2", false),
                ("$b2", false),
                ("$b3", false),
                ("$x", true)
            ]
        );
        assert_eq!(sync.owner_said("!r:e.org", "@x:e.org"), Some(6.0));
        let quiet = seen_sync(&json!([]), &json!([]), &json!([]));
        assert_eq!(quiet.owner_said("!r:e.org", "@o:e.org"), None);
        assert!(quiet.timeline_ids("!r:e.org", "@o:e.org").is_empty());
    }
}
