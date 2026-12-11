//! The Matrix client-server API.

mod http;
mod sync;
mod syncs;

use std::time::Duration;

use serde_json::{Value, json};

pub use self::http::{Http, Matrix, Source, post_json, quote, urlencode};
pub use self::sync::{
    CALL_EXPIRES, CALL_MEMBER, CallMember, ENCRYPTED, Inbound, Media, Presence, Sync, What,
    private_room,
};
pub(crate) use self::sync::{member, present, unquoted};
pub use self::syncs::{Connect, SyncJob, SyncThreads, Synced, Syncs, eventful};
use crate::json::key_str;
use crate::{Error, Result};

/// How long a request may take, unless it says otherwise
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a download or an upload may take
pub const TRANSFER_TIMEOUT: Duration = Duration::from_mins(1);
/// How long the homeserver holds a sync open for new events
pub const SYNC_WAIT: Duration = Duration::from_secs(3);
/// How long the question whether the homeserver answers may take
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the fetch of one event may take
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the read of one page of missed events may take
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a typing notice lasts unless renewed
pub const TYPING_TIMEOUT: Duration = Duration::from_secs(10);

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

/// The requests of the client-server API the bot makes.
pub trait Api: Matrix {
    /// Asks the homeserver for its versions, which it answers at once and
    /// without a token: true when it answers within `PROBE_TIMEOUT`.
    fn answers(&mut self) -> bool {
        self.call("GET", "/_matrix/client/versions", None, &[], PROBE_TIMEOUT)
            .is_ok()
    }

    /// # Errors
    /// When the request fails.
    fn whoami(&mut self) -> Result<String> {
        let resp = self.call("GET", "/account/whoami", None, &[], DEFAULT_TIMEOUT)?;
        Ok(key_str(&resp, "user_id")?.to_owned())
    }

    /// Sends a message under the transaction id `txn`; its id.
    ///
    /// # Errors
    /// When the request fails.
    fn send(&mut self, room: &str, by: As, txn: &str, content: &Value) -> Result<Option<String>> {
        self.send_event(room, by, "m.room.message", txn, content)
    }

    /// Sends an event of the type `kind` under the transaction id `txn`;
    /// its id.
    ///
    /// # Errors
    /// When the request fails.
    fn send_event(
        &mut self,
        room: &str,
        by: As,
        kind: &str,
        txn: &str,
        content: &Value,
    ) -> Result<Option<String>> {
        let resp = self.call(
            "PUT",
            &format!("/rooms/{}/send/{kind}/{txn}", quote(room)),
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
    fn room_state(&mut self, room: &str, by: As) -> Result<Vec<Value>> {
        let resp = self.call(
            "GET",
            &format!("/rooms/{}/state", quote(room)),
            None,
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        match resp {
            Value::Array(events) => Ok(events),
            _ => Err(Error::Malformed("room state is not a list".into())),
        }
    }

    /// The content of the state event of the type `kind` and the key `key`
    /// of a room; none when the room has none.
    ///
    /// # Errors
    /// When the request fails.
    fn state_event(&mut self, room: &str, by: As, kind: &str, key: &str) -> Result<Option<Value>> {
        let got = self.call(
            "GET",
            &format!("/rooms/{}/state/{kind}/{}", quote(room), quote(key)),
            None,
            &by.query(),
            DEFAULT_TIMEOUT,
        );
        match got {
            Err(Error::Http { status: 404, .. }) => Ok(None),
            got => got.map(Some),
        }
    }

    /// Puts the state event of the type `kind` and the key `key` in a room.
    ///
    /// # Errors
    /// When the request fails.
    fn put_state(
        &mut self,
        room: &str,
        by: As,
        kind: &str,
        key: &str,
        content: &Value,
    ) -> Result<()> {
        self.call(
            "PUT",
            &format!("/rooms/{}/state/{kind}/{}", quote(room), quote(key)),
            Some(content),
            &by.query(),
            DEFAULT_TIMEOUT,
        )?;
        Ok(())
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

    /// Up to 100 events of a room before `from`, or the newest without it,
    /// back to `to`, or the first without it, newest first; and where the
    /// next of them start, unless these are the last.
    ///
    /// # Errors
    /// When the request fails or the answer has no events.
    fn messages(
        &mut self,
        room: &str,
        by: As,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<(Vec<Value>, Option<String>)> {
        let mut query = vec![("dir", "b")];
        query.extend(from.map(|from| ("from", from)));
        query.extend(to.map(|to| ("to", to)));
        query.push(("limit", "100"));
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
    use std::io;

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
        assert!(
            matrix
                .messages("!r:e.org", As::Bot, Some("p0"), Some("n"))
                .is_err()
        );
        assert_eq!(matrix.0, [Duration::from_secs(10)]);
    }

    #[test]
    fn event_waits_five_seconds_at_most() {
        let mut matrix = Timed(Vec::new());
        matrix.event("!r:e.org", As::Bot, "$e").expect("event");
        assert_eq!(matrix.0, [Duration::from_secs(5)]);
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
}
