//! What the bot saw of the owner in the chat of each agent, and the file
//! it writes for the agent, which `herdr-matrix owner seen` prints.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::wake::utc;

/// The file of a confined agent, in its read-only folder of files
pub const FILE: &str = "seen.json";
/// The folder, in the bot's folder of files, of the files of the agents
/// that are not confined, one per pane
pub const DIR: &str = "seen";
/// Events from the bot's newest message on that a room keeps at most
pub const AFTER_MAX: usize = 200;

/// What the bot keeps of the owner: by room, and his presence.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rooms: BTreeMap<String, Room>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence: Option<Presence>,
}

/// What the bot saw of the owner in one room. Times are in seconds since
/// the epoch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Room {
    /// The time of his newest message or reaction
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    /// The bot's newest message and the events after it, in timeline
    /// order, `AFTER_MAX` at most
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    #[serde(skip)]
    pub typing: Option<Typing>,
}

/// The owner's public read receipt: the event it is on, and its time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub event: String,
    pub ts: f64,
}

/// The owner's presence, the time he was last active, whether he is
/// active now, and when the bot got it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Presence {
    pub presence: String,
    pub last_active: Option<f64>,
    pub currently_active: Option<bool>,
    pub got: f64,
}

/// Whether the owner types, and since when the bot saw that.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Typing {
    pub now: bool,
    pub since: f64,
}

/// The read receipt in a file: with whether it is on the bot's newest
/// message or an event after it, none when the bot does not know its
/// newest message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileReceipt {
    pub event: String,
    pub ts: f64,
    pub newest: Option<bool>,
}

/// What the file of an agent holds: whether its chat is its own, and what
/// the bot saw of the owner there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct File {
    pub own: bool,
    pub message: Option<f64>,
    pub receipt: Option<FileReceipt>,
    pub presence: Option<Presence>,
    pub typing: Option<Typing>,
}

impl File {
    /// The file of an agent whose chat is `room`, its own with `own`.
    #[must_use]
    pub fn of(seen: &Seen, room: Option<&Room>, own: bool) -> Self {
        let room = room.cloned().unwrap_or_default();
        Self {
            own,
            message: room.message,
            receipt: room.receipt.map(|r| FileReceipt {
                newest: (!room.after.is_empty()).then(|| room.after.contains(&r.event)),
                event: r.event,
                ts: r.ts,
            }),
            presence: seen.presence.clone(),
            typing: room.typing,
        }
    }
}

/// The name of the file of the agent in `pane`; none for a pane id that
/// cannot be a file name.
#[must_use]
pub fn pane_file(pane: &str) -> Option<String> {
    let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.');
    (!pane.is_empty() && !pane.starts_with('.') && pane.chars().all(safe))
        .then(|| format!("{pane}.json"))
}

/// What `herdr-matrix owner seen` prints of `file`, at `now`: a line per
/// source, each `unknown` that the bot did not see.
#[must_use]
pub fn show(file: Option<&File>, now: f64) -> String {
    let at = |t: f64| format!("{}, {}", utc(t), ago(t, now));
    let yes = |b: Option<bool>| match b {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    };
    let unknown = || "unknown".to_owned();
    let chat = file.map_or("unknown", |f| if f.own { "own chat" } else { "main chat" });
    let message = file.and_then(|f| f.message).map_or_else(unknown, at);
    let receipt = file
        .and_then(|f| f.receipt.as_ref())
        .map_or_else(unknown, |r| {
            format!(
                "{}, {}, at the bot's newest message: {}",
                r.event,
                at(r.ts),
                yes(r.newest)
            )
        });
    let presence = file
        .and_then(|f| f.presence.as_ref())
        .map_or_else(unknown, |p| {
            format!(
                "{}, last active {}, active now: {}, got {}",
                p.presence,
                p.last_active.map_or_else(unknown, at),
                yes(p.currently_active),
                at(p.got)
            )
        });
    let typing = file.and_then(|f| f.typing).map_or_else(unknown, |t| {
        format!("{} since {}", yes(Some(t.now)), at(t.since))
    });
    format!(
        "Chat: {chat}\nLast message or reaction: {message}\nRead receipt: {receipt}\nPresence: {presence}\nTyping: {typing}"
    )
}

/// How long before `now` the time `at` was: `12 s ago`, `5 min ago`,
/// `3 h 2 min ago` or `2 d 4 h ago`.
fn ago(at: f64, now: f64) -> String {
    let s = Duration::try_from_secs_f64(now - at)
        .unwrap_or_default()
        .as_secs();
    match s {
        0..60 => format!("{s} s ago"),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h {} min ago", s / 3600, s % 3600 / 60),
        _ => format!("{} d {} h ago", s / 86_400, s % 86_400 / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_765_000_000.0;

    #[test]
    fn show_says_unknown_for_each_missing_source() {
        let unknown = "Chat: unknown
Last message or reaction: unknown
Read receipt: unknown
Presence: unknown
Typing: unknown";
        assert_eq!(show(None, NOW), unknown);
        let empty = File::of(&Seen::default(), None, false);
        assert_eq!(
            show(Some(&empty), NOW),
            unknown.replace("Chat: unknown", "Chat: main chat")
        );
    }

    #[test]
    fn show_gives_each_source_with_its_time_and_how_long_ago() {
        let seen = Seen {
            rooms: BTreeMap::new(),
            presence: Some(Presence {
                presence: "online".into(),
                last_active: Some(NOW - 7200.0 - 180.0),
                currently_active: Some(false),
                got: NOW - 30.0,
            }),
        };
        let room = Room {
            message: Some(NOW - 300.0),
            receipt: Some(Receipt {
                event: "$b".into(),
                ts: NOW - 2.0 * 86_400.0 - 3600.0,
            }),
            after: vec!["$a".into(), "$b".into()],
            typing: Some(Typing {
                now: true,
                since: NOW - 5.0,
            }),
        };
        let file = File::of(&seen, Some(&room), true);
        assert_eq!(
            show(Some(&file), NOW),
            "Chat: own chat
Last message or reaction: 2025-12-06 05:41 UTC, 5 min ago
Read receipt: $b, 2025-12-04 04:46 UTC, 2 d 1 h ago, at the bot's newest message: yes
Presence: online, last active 2025-12-06 03:43 UTC, 2 h 3 min ago, active now: no, got 2025-12-06 05:46 UTC, 30 s ago
Typing: yes since 2025-12-06 05:46 UTC, 5 s ago"
        );
        let older = Room {
            after: vec!["$c".into()],
            ..room.clone()
        };
        assert_eq!(
            File::of(&seen, Some(&older), true)
                .receipt
                .and_then(|r| r.newest),
            Some(false)
        );
        let unread = Room {
            after: Vec::new(),
            ..room
        };
        let shown = show(Some(&File::of(&seen, Some(&unread), true)), NOW);
        assert!(
            shown.contains(" ago, at the bot's newest message: unknown\n"),
            "{shown}"
        );
    }

    #[test]
    fn pane_file_takes_only_a_safe_name() {
        assert_eq!(pane_file("w1:p2").as_deref(), Some("w1:p2.json"));
        for bad in ["", ".x", "a/b", "../a", "a b", "é"] {
            assert_eq!(pane_file(bad), None, "{bad}");
        }
    }

    #[test]
    fn typing_is_not_kept() {
        let room = Room {
            message: Some(1.0),
            typing: Some(Typing {
                now: true,
                since: 1.0,
            }),
            ..Room::default()
        };
        let saved = serde_json::to_value(&room).expect("JSON");
        assert_eq!(saved, serde_json::json!({"message": 1.0}));
        let loaded: Room = serde_json::from_value(saved).expect("a room");
        assert_eq!(loaded.typing, None);
    }
}
