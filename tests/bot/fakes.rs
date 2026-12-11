//! herdr and a homeserver in memory, and a bot wired to them.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crate::testutil::TempDir;
use herdr_matrix::bot::{
    Bot, Deps, MARK, Sentence, Speak, Spoken, TYPING_HOLD, To, Transcribe, Transcript, VOICE,
};
use herdr_matrix::herdr::Herdr;
use herdr_matrix::kind::Turn;
use herdr_matrix::matrix::{Api as _, As, Matrix, Source, SyncJob, Synced, Syncs, eventful, quote};
use herdr_matrix::state::{Away, Store};
use herdr_matrix::voice::{Audio, Heard, Runs};
use herdr_matrix::wake::utc;
use herdr_matrix::worker::Jobs;
use herdr_matrix::{Error, Result};
use indexmap::IndexMap;
use serde_json::{Value, json};

pub const OWNER: &str = "@alice:example.org";
pub const BOT: &str = "@herdr:example.org";
/// The state event of the pinned events of a room
pub const PINS: &str = "m.room.pinned_events";

/// The next two times of a calendar expression after `base`, as
/// systemd-analyze gives them: `hourly` and `minutely` at each full hour or
/// minute, `@<seconds>` once at that time; another is refused.
pub fn calendar(expression: &str, base: f64) -> Result<Vec<f64>> {
    let step = match expression {
        "hourly" => 3600.0,
        "minutely" => 60.0,
        _ => {
            return match expression.strip_prefix('@').map(str::parse::<f64>) {
                Some(Ok(at)) => Ok(Some(at).filter(|at| *at > base).into_iter().collect()),
                _ => Err(Error::Refused(format!(
                    "{expression}: not a systemd calendar expression"
                ))),
            };
        }
    };
    let next = (base / step).floor() * step + step;
    Ok(vec![next, next + step])
}

pub fn fruit() -> Value {
    json!([{"question": "Pick a fruit?", "header": "Fruit", "multiSelect": false,
            "options": [{"label": "Apple", "description": "red"},
                        {"label": "Pear", "description": "green"}]}])
}

pub const PERMISSION: &str = "\
● Bash(rm -r build)
  ⎿  Running…

 Bash command

   rm -r build
   Remove the build directory

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for rm commands
   3. No, and tell Claude what to do differently (esc)

 Esc to cancel
";

pub fn push() -> String {
    PERMISSION
        .replace("rm -r build", "git push --force")
        .replace("Remove the build directory", "Force-push main")
}

/// One call, as a list of its words.
pub fn c(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

pub type Hook = Box<dyn Fn(&[&str])>;
pub type SendHook = Rc<dyn Fn(&Value)>;

#[derive(Default)]
pub struct HerdrState {
    pub agents: IndexMap<String, String>,
    pub cwd: HashMap<String, String>,
    pub screens: HashMap<String, String>,
    pub calls: Vec<Vec<String>>,
    pub fail: usize,
    pub broken: HashSet<(String, String)>,
    /// What `agent list` answers instead of the agents
    pub list_out: Option<String>,
    /// Workspace id → its label, when not `repo-<id>`
    pub labels: HashMap<String, String>,
    /// Pane → the kind of its agent, when not Claude, which herdr knows no session of
    pub kinds: HashMap<String, String>,
    /// Runs before each call, with its words
    pub hook: Option<Hook>,
    /// The pane of the next workspace it creates, when not `wN:p1`
    pub created: Option<String>,
}

#[derive(Clone, Default)]
pub struct FakeHerdr(pub Rc<RefCell<HerdrState>>);

impl FakeHerdr {
    pub fn set(&self, pane: &str, status: &str) {
        self.0
            .borrow_mut()
            .agents
            .insert(pane.into(), status.into());
    }

    pub fn remove(&self, pane: &str) {
        self.0.borrow_mut().agents.shift_remove(pane);
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        self.0.borrow().calls.clone()
    }

    pub fn last(&self) -> Vec<String> {
        self.calls().last().cloned().unwrap_or_default()
    }

    /// Calls of one verb, prompts without the bot's marker and the mark
    /// of a transcript, and the other marks on the line of the text.
    pub fn did(&self, verb: &str) -> Vec<Vec<String>> {
        self.calls()
            .into_iter()
            .filter(|c| c.len() >= 2 && c[0] == "agent" && c[1] == verb)
            .map(|mut c| {
                if verb == "prompt" {
                    c[3] = bare(&c[3]);
                }
                c
            })
            .collect()
    }

    pub fn raw_prompts(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| c[0] == "agent" && c[1] == "prompt")
            .map(|c| c[3].clone())
            .collect()
    }
}

/// `prompt` without the bot's marker and the mark of a transcript, with
/// the other marks on the line of the text.
fn bare(prompt: &str) -> String {
    let Some(rest) = prompt.strip_prefix(MARK) else {
        return prompt.to_owned();
    };
    let rest = rest.strip_prefix(&format!(" {VOICE}")).unwrap_or(rest);
    match rest.strip_prefix('\n') {
        Some(text) => text.to_owned(),
        None => rest.trim_start_matches(' ').replacen('\n', " ", 1),
    }
}

impl Herdr for FakeHerdr {
    fn run(&mut self, args: &[&str]) -> Result<(i32, String)> {
        let mut s = self.0.borrow_mut();
        s.calls.push(c(args));
        if let Some(hook) = &s.hook {
            hook(args);
        }
        let verb = (args[0], args.get(1).copied().unwrap_or_default());
        if verb == ("agent", "list") && s.fail > 0 {
            s.fail -= 1;
            return Ok((1, "herdr is down".into()));
        }
        if s.broken.contains(&(verb.0.to_owned(), verb.1.to_owned())) {
            return Ok((1, format!("{} failed", verb.1)));
        }
        Ok(match verb {
            ("agent", "list") => {
                if let Some(out) = &s.list_out {
                    return Ok((0, out.clone()));
                }
                let agents: Vec<Value> = s
                    .agents
                    .iter()
                    .map(|(p, status)| {
                        let mut agent = json!({
                            "agent": "claude",
                            "agent_session": {"agent": "claude", "kind": "id",
                                              "source": "herdr:claude", "value": format!("s-{p}")},
                            "agent_status": status, "completion_seq": 0, "cwd": s.cwd.get(p),
                            "focused": false, "foreground_cwd": "/w/repo", "pane_id": p,
                            "revision": 1, "state_change_seq": 1, "tab_id": "w1:t1",
                            "terminal_id": "term_1", "terminal_title": "claude",
                            "terminal_title_stripped": "claude",
                            "workspace_id": p.split(':').next().unwrap_or_default()});
                        if let Some(kind) = s.kinds.get(p) {
                            agent["agent"] = json!(kind);
                            agent
                                .as_object_mut()
                                .expect("an object")
                                .remove("agent_session");
                        }
                        agent
                    })
                    .collect();
                (
                    0,
                    json!({"id": "1", "result": {"type": "agent_list", "agents": agents}})
                        .to_string(),
                )
            }
            ("workspace", "create") => {
                let pane = s.created.clone().unwrap_or_else(|| "wN:p1".into());
                (
                    0,
                    json!({"result": {"root_pane": {"pane_id": pane}}}).to_string(),
                )
            }
            ("workspace", "list") => {
                let ids: HashSet<&str> = s
                    .agents
                    .keys()
                    .filter_map(|p| p.split(':').next())
                    .collect();
                let spaces: Vec<Value> = ids
                    .into_iter()
                    .map(|w| {
                        let label = s.labels.get(w).cloned();
                        json!({"workspace_id": w, "label": label.unwrap_or_else(|| format!("repo-{w}"))})
                    })
                    .collect();
                (0, json!({"result": {"workspaces": spaces}}).to_string())
            }
            ("agent", "read") => (
                0,
                s.screens
                    .get(args[2])
                    .cloned()
                    .unwrap_or_else(|| format!("screen of {}\n", args[2])),
            ),
            _ => (0, "{}".into()),
        })
    }
}

pub type Call = (String, String, Option<Value>, Vec<(String, String)>);

#[derive(Default)]
pub struct MatrixState {
    pub calls: Vec<Call>,
    pub syncs: Vec<Value>,
    pub user_syncs: HashMap<String, Vec<Value>>,
    pub users: HashSet<String>,
    pub broken: HashSet<String>,
    pub rooms: usize,
    pub txn: usize,
    /// Members of a room, joined or invited; owner and bot by default
    pub members: HashMap<String, Vec<String>>,
    /// Who made a room; the owner by default
    pub creators: HashMap<String, String>,
    /// The version of a room, which its `m.room.create` says; none by
    /// default
    pub versions: HashMap<String, String>,
    /// How a room is joined; by invite by default
    pub join_rules: HashMap<String, String>,
    /// More state events of a room
    pub state: HashMap<String, Vec<Value>>,
    /// The messages the bot sent, by event id
    pub ids: Vec<String>,
    /// The reactions the bot put, by event id
    pub reacted: Vec<String>,
    pub uploads: Vec<Vec<u8>>,
    pub mimes: Vec<String>,
    /// The largest upload, as the homeserver says it
    pub limit: Option<u64>,
    pub fail_send: usize,
    /// Sends the homeserver stores but whose answer is lost
    pub lose_reply: usize,
    pub refuse: Vec<String>,
    /// The status a refused request answers with; none for a transport
    /// failure
    pub refuse_status: Option<u16>,
    /// Sends whose body holds this text are refused as too large
    pub refuse_body: Option<String>,
    /// Events the homeserver hands out, by room and id
    pub events: HashMap<(String, String), Value>,
    /// The answers to `/messages`, in order; then an empty page
    pub pages: Vec<Value>,
    /// The answer to each send by its path, which holds its transaction id
    pub answered: HashMap<String, Value>,
    /// Who made a room the bot made, or the user of an agent's own chat
    pub made: HashMap<String, String>,
    /// True for a homeserver without delayed events, which sends a delayed
    /// event at once
    pub no_delays: bool,
    /// Runs with the content of each message the homeserver stores
    pub on_send: Option<SendHook>,
    /// Runs with the wait of each sync of the bot, in ms
    pub on_sync: Option<Rc<dyn Fn(u64)>>,
}

impl MatrixState {
    /// The failure of a request the test refuses.
    fn refused(&self, path: &str) -> Option<Error> {
        if !self.refuse.iter().any(|part| path.contains(part.as_str())) {
            return None;
        }
        Some(match self.refuse_status {
            Some(status) => Error::Http {
                status,
                code: "M_UNKNOWN".into(),
                body: Vec::new(),
            },
            None => Error::Transport(format!("{path} failed")),
        })
    }

    /// A message the bot sends, which the homeserver then hands out; its
    /// event id.
    fn keep_sent(&mut self, path: &str, sender: &str, content: Option<&Value>) -> String {
        let id = format!("$e{}", self.ids.len() + self.reacted.len());
        if path.contains("/m.reaction/") {
            self.reacted.push(id.clone());
        } else {
            self.ids.push(id.clone());
        }
        let room = unquote(path.split('/').nth(2).unwrap_or_default());
        let ev = json!({"type": "m.room.message", "sender": sender, "event_id": id,
            "room_id": room, "content": content.cloned().unwrap_or_default()});
        self.events.insert((room, id.clone()), ev);
        id
    }

    /// The answer to a request for an event: one of a room the test
    /// stored, else not found. None for another request.
    fn event(&self, method: &str, path: &str) -> Option<Result<Value>> {
        let ["", "rooms", room, "event", id] = path.split('/').collect::<Vec<_>>()[..] else {
            return None;
        };
        if method != "GET" {
            return None;
        }
        Some(
            self.events
                .get(&(unquote(room), unquote(id)))
                .cloned()
                .ok_or_else(|| Error::Http {
                    status: 404,
                    code: "M_NOT_FOUND".into(),
                    body: br#"{"errcode": "M_NOT_FOUND"}"#.to_vec(),
                }),
        )
    }

    /// A redaction by `user` of an event it may not redact: one of another
    /// sender, in a room `user` did not make.
    fn forbidden(&self, path: &str, user: &str) -> Option<Error> {
        let ["", "rooms", room, "redact", id, _] = path.split('/').collect::<Vec<_>>()[..] else {
            return None;
        };
        let room = unquote(room);
        let sender = self.events.get(&(room.clone(), unquote(id)))?["sender"].as_str()?;
        if sender == user || self.made.get(&room).is_some_and(|by| by == user) {
            return None;
        }
        Some(Error::Http {
            status: 403,
            code: "M_FORBIDDEN".into(),
            body: br#"{"errcode": "M_FORBIDDEN"}"#.to_vec(),
        })
    }

    /// The answer to a send, a redaction, or a read or change of the pins,
    /// of `user`, else `{}`. A send again under the same transaction id
    /// answers as the first did, and stores nothing.
    fn put(&mut self, method: &str, path: &str, user: &str, body: Option<&Value>) -> Result<Value> {
        if path.contains("/send/") && self.fail_send > 0 {
            self.fail_send -= 1;
            self.calls.pop();
            return Err(Error::Transport("send failed".into()));
        }
        if let Some(answer) = self.answered.get(path) {
            return Ok(answer.clone());
        }
        if path.contains("/send/")
            && let Some(word) = &self.refuse_body
            && body
                .and_then(|b| b["body"].as_str())
                .is_some_and(|b| b.contains(word.as_str()))
        {
            return Err(Error::Http {
                status: 413,
                code: "M_TOO_LARGE".into(),
                body: Vec::new(),
            });
        }
        if let Some(err) = self.forbidden(path, user) {
            return Err(err);
        }
        if let ["", "rooms", room, "state", PINS, key] = path.split('/').collect::<Vec<_>>()[..] {
            if method == "GET" {
                let events = self.state.get(&unquote(room)).into_iter().flatten();
                return events
                    .filter(|ev| ev["type"] == PINS && ev["state_key"] == unquote(key).as_str())
                    .map(|ev| ev["content"].clone())
                    .next()
                    .ok_or_else(|| Error::Http {
                        status: 404,
                        code: "M_NOT_FOUND".into(),
                        body: br#"{"errcode": "M_NOT_FOUND"}"#.to_vec(),
                    });
            }
            let events = self.state.entry(unquote(room)).or_default();
            events.retain(|ev| ev["type"] != PINS);
            events.push(
                json!({"type": PINS, "state_key": unquote(key), "sender": user,
                "content": body.cloned().unwrap_or_default()}),
            );
            return Ok(json!({"event_id": "$pins"}));
        }
        if path.contains("/send/") {
            let id = self.keep_sent(path, user, body);
            self.answered.insert(path.into(), json!({"event_id": id}));
            if let Some(hook) = &self.on_send {
                hook(body.unwrap_or(&Value::Null));
            }
            if self.lose_reply > 0 {
                self.lose_reply -= 1;
                return Err(Error::Transport("reply lost".into()));
            }
            return Ok(json!({"event_id": id}));
        }
        if path.contains("/redact/") {
            self.answered.insert(path.into(), json!({}));
        }
        Ok(json!({}))
    }

    /// The answer to a request for a token of a user, or to a delayed event;
    /// none for another request.
    fn rtc(&self, path: &str, user: Option<&str>) -> Option<Value> {
        if path.ends_with("/openid/request_token") {
            return Some(
                json!({"access_token": format!("oid-{}", user.unwrap_or(BOT)),
                "token_type": "Bearer", "matrix_server_name": "example.org", "expires_in": 3600}),
            );
        }
        let delayed = self
            .calls
            .last()
            .is_some_and(|c| c.3.iter().any(|(k, _)| k == "org.matrix.msc4140.delay"));
        if !delayed {
            return None;
        }
        Some(if self.no_delays {
            json!({"event_id": "$state"})
        } else {
            json!({"delay_id": format!("d{}", self.calls.len())})
        })
    }

    /// The answer to a read of the whole state of a room: its creation,
    /// its join rule, its members and the state the test added. None for
    /// another request.
    fn room_state(&self, method: &str, path: &str) -> Option<Value> {
        if !(path.starts_with("/rooms/") && path.ends_with("/state") && method == "GET") {
            return None;
        }
        let room = unquote(path.split('/').nth(2).unwrap_or_default());
        let members = self
            .members
            .get(&room)
            .cloned()
            .unwrap_or_else(|| vec![OWNER.into(), BOT.into()]);
        let creator = self.creators.get(&room).map_or(OWNER, String::as_str);
        let rule = self.join_rules.get(&room).map_or("invite", String::as_str);
        let create = self
            .versions
            .get(&room)
            .map_or_else(|| json!({}), |v| json!({"room_version": v}));
        let mut events = vec![
            json!({"type": "m.room.create", "sender": creator, "state_key": "", "content": create}),
            json!({"type": "m.room.join_rules", "sender": creator, "state_key": "",
                   "content": {"join_rule": rule}}),
        ];
        events.extend(members.into_iter().map(|m| {
            json!({"type": "m.room.member", "sender": creator, "state_key": m,
                   "content": {"membership": "join"}})
        }));
        events.extend(self.state.get(&room).into_iter().flatten().cloned());
        Some(Value::Array(events))
    }

    /// The answer to `/messages`: the next page the test queued, else an
    /// empty one. None for another request.
    fn page(&mut self, path: &str) -> Option<Value> {
        if !path.ends_with("/messages") {
            return None;
        }
        Some(if self.pages.is_empty() {
            json!({"chunk": []})
        } else {
            self.pages.remove(0)
        })
    }
}

#[derive(Clone, Default)]
pub struct FakeMatrix(pub Rc<RefCell<MatrixState>>);

impl FakeMatrix {
    pub fn calls(&self) -> Vec<Call> {
        self.0.borrow().calls.clone()
    }

    pub fn ids(&self) -> Vec<String> {
        self.0.borrow().ids.clone()
    }

    pub fn last_id(&self) -> String {
        self.ids().last().cloned().expect("an event")
    }

    /// A field of every message sent, or of those in one room.
    pub fn sent_key(&self, key: &str, room: Option<&str>) -> Vec<String> {
        let inside = room.map_or_else(
            || "/send/".to_owned(),
            |r| format!("/rooms/{}/send/", quote(r)),
        );
        self.calls()
            .into_iter()
            .filter(|c| c.0 == "PUT" && c.1.contains(&inside) && !c.1.contains("/m.reaction/"))
            .map(|c| {
                c.2.and_then(|b| b.get(key).and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_default()
            })
            .collect()
    }

    /// The reactions sent: room, who, target and key.
    pub fn reactions(&self) -> Vec<(String, String, String, String)> {
        self.calls()
            .into_iter()
            .filter(|c| c.0 == "PUT" && c.1.contains("/send/m.reaction/"))
            .map(|c| {
                let relates = &c.2.expect("a body")["m.relates_to"];
                let who =
                    c.3.iter()
                        .find(|(k, _)| k == "user_id")
                        .map_or(BOT.to_owned(), |(_, v)| v.clone());
                (
                    unquote(c.1.split('/').nth(2).unwrap_or_default()),
                    who,
                    relates["event_id"].as_str().unwrap_or_default().to_owned(),
                    relates["key"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    /// The events redacted: room, who and event.
    pub fn redactions(&self) -> Vec<(String, String, String)> {
        self.calls()
            .into_iter()
            .filter(|c| c.0 == "PUT" && c.1.contains("/redact/"))
            .map(|c| {
                let who =
                    c.3.iter()
                        .find(|(k, _)| k == "user_id")
                        .map_or(BOT.to_owned(), |(_, v)| v.clone());
                let parts: Vec<&str> = c.1.split('/').collect();
                (unquote(parts[2]), who, unquote(parts[4]))
            })
            .collect()
    }

    pub fn sent(&self) -> Vec<String> {
        self.sent_key("body", None)
    }

    pub fn as_user(&self, user: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|c| c.3.iter().any(|(k, v)| k == "user_id" && v == user))
            .collect()
    }

    pub fn typing(&self) -> Vec<bool> {
        self.calls()
            .into_iter()
            .filter(|c| c.1.contains("/typing/"))
            .map(|c| c.2.and_then(|b| b["typing"].as_bool()).expect("typing"))
            .collect()
    }

    pub fn has(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        query: &[(&str, &str)],
    ) -> bool {
        let want: Call = (
            method.into(),
            path.into(),
            body,
            query
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
        );
        self.calls().contains(&want)
    }
}

impl Matrix for FakeMatrix {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, &str)],
        _: Duration,
    ) -> Result<Value> {
        let mut s = self.0.borrow_mut();
        let query: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let user = query
            .iter()
            .find(|(k, _)| k == "user_id")
            .map(|(_, v)| v.clone());
        s.calls
            .push((method.into(), path.into(), body.cloned(), query));
        if let Some(err) = s.refused(path) {
            return Err(err);
        }
        if let Some(answer) = s.rtc(path, user.as_deref()) {
            return Ok(answer);
        }
        if path == "/createRoom" {
            s.rooms += 1;
            let room = format!("!r{}:example.org", s.rooms);
            s.made
                .insert(room.clone(), user.unwrap_or_else(|| BOT.into()));
            return Ok(json!({"room_id": room}));
        }
        if path == "/sync" {
            if let Some(user) = user {
                if s.broken.contains(&user) {
                    return Err(Error::Transport("sync failed".into()));
                }
                let queued = s.user_syncs.entry(user).or_default();
                return Ok(if queued.is_empty() {
                    json!({"next_batch": "v"})
                } else {
                    queued.remove(0)
                });
            }
            let wait = s.calls.last().and_then(|c| {
                let timeout = c.3.iter().find(|(k, _)| k == "timeout")?;
                timeout.1.parse().ok()
            });
            if let Some((hook, wait)) = s.on_sync.clone().zip(wait) {
                hook(wait);
            }
            return Ok(if s.syncs.is_empty() {
                json!({"next_batch": "n"})
            } else {
                s.syncs.remove(0)
            });
        }
        if path == "/register" {
            let name = body
                .and_then(|b| b["username"].as_str())
                .unwrap_or_default()
                .to_owned();
            if !s.users.insert(name.clone()) {
                return Err(Error::Http {
                    status: 400,
                    code: "M_USER_IN_USE".into(),
                    body: br#"{"errcode": "M_USER_IN_USE"}"#.to_vec(),
                });
            }
            return Ok(json!({"user_id": format!("@{name}:example.org")}));
        }
        if path.contains("/state/m.room.member/") && method == "GET" {
            return Ok(
                json!({"membership": "join", "avatar_url": "mxc://a/b", "displayname": "Claude"}),
            );
        }
        if let Some(answer) = fixed(path) {
            return Ok(answer);
        }
        if let Some(events) = s.room_state(method, path) {
            return Ok(events);
        }
        if let Some(answer) = s.event(method, path).or_else(|| s.page(path).map(Ok)) {
            return answer;
        }
        if path == "/upload" {
            return Ok(json!({"content_uri": "mxc://example.org/pic"}));
        }
        s.put(method, path, user.as_deref().unwrap_or(BOT), body)
    }

    fn upload(&mut self, data: &mut dyn Source, len: u64, content_type: &str) -> Result<String> {
        let mut read = Vec::new();
        data.read_to_end(&mut read)?;
        assert_eq!(read.len() as u64, len);
        {
            let mut s = self.0.borrow_mut();
            s.uploads.push(read);
            s.mimes.push(content_type.into());
        }
        let resp = self.call("POST", "/upload", None, &[], Duration::from_secs(30))?;
        Ok(resp["content_uri"].as_str().unwrap_or_default().to_owned())
    }

    fn download(&mut self, mxc: &str, out: &mut dyn Write) -> Result<()> {
        if let Some(err) = self.0.borrow().refused(mxc) {
            out.write_all(b"part")?;
            return Err(err);
        }
        out.write_all(format!("img {mxc}").as_bytes())?;
        Ok(())
    }

    fn upload_limit(&mut self) -> Result<Option<u64>> {
        self.call("GET", "/media/config", None, &[], Duration::from_secs(30))?;
        Ok(self.0.borrow().limit)
    }

    fn next_txn(&mut self) -> String {
        let mut s = self.0.borrow_mut();
        s.txn += 1;
        s.txn.to_string()
    }
}

/// The answer of the homeserver to `path` that is always the same.
fn fixed(path: &str) -> Option<Value> {
    match path {
        "/_matrix/client/versions" => Some(json!({"versions": ["v1.11"]})),
        "/account/whoami" => Some(json!({"user_id": BOT})),
        _ => None,
    }
}

/// The syncs of the bot on threads of their own, as the tests drive them:
/// a sync answers as the homeserver does once `takes` seconds passed on
/// the clock since it started.
pub struct FakeSyncs {
    pub matrix: FakeMatrix,
    pub clock: Rc<Cell<f64>>,
    pub takes: f64,
    pub log: Rc<RefCell<SyncLog>>,
    /// The syncs that ended and were not taken, by user, each with how
    /// long it ran
    pub came: HashMap<Option<String>, (Synced, f64)>,
}

/// What the fake sync threads did: the syncs that run, when each started,
/// and the syncs that the bot took, each with when.
#[derive(Default)]
pub struct SyncLog {
    pub running: HashMap<Option<String>, (SyncJob, f64)>,
    pub taken: Vec<(SyncJob, f64)>,
    /// The syncs that ended: each would wake the loop
    pub ended: usize,
}

impl FakeSyncs {
    /// Syncs with `matrix` that take `takes` seconds of `clock` each; what
    /// they did.
    pub fn new(
        matrix: &FakeMatrix,
        clock: &Rc<Cell<f64>>,
        takes: f64,
    ) -> (Self, Rc<RefCell<SyncLog>>) {
        let log = Rc::new(RefCell::new(SyncLog::default()));
        let syncs = Self {
            matrix: matrix.clone(),
            clock: Rc::clone(clock),
            takes,
            log: Rc::clone(&log),
            came: HashMap::new(),
        };
        (syncs, log)
    }

    /// Ends the syncs that ran their time, at the first look after it, as
    /// the thread's result wakes the loop: each brings what the homeserver
    /// has then.
    fn look(&mut self) {
        let now = self.clock.get();
        let ended: Vec<Option<String>> = self
            .log
            .borrow()
            .running
            .iter()
            .filter(|(_, (_, at))| now >= at + self.takes)
            .map(|(user, _)| user.clone())
            .collect();
        for user in ended {
            let Some((job, at)) = self.log.borrow_mut().running.remove(&user) else {
                continue;
            };
            let by = job.user.as_deref().map_or(As::Bot, As::User);
            let synced = self.matrix.sync(job.since.as_deref(), by, job.wait);
            self.came.insert(user, ((job, synced), now - at));
            self.log.borrow_mut().ended += 1;
        }
    }
}

impl Syncs for FakeSyncs {
    /// A sync that the homeserver refuses fails at once, as a refused
    /// connection does, and its failure waits to be taken.
    fn start(&mut self, job: SyncJob) {
        if self.log.borrow().running.contains_key(&job.user) || self.came.contains_key(&job.user) {
            return;
        }
        if self.matrix.0.borrow().refused("/sync").is_some() {
            let by = job.user.as_deref().map_or(As::Bot, As::User);
            let synced = self.matrix.sync(job.since.as_deref(), by, job.wait);
            self.came.insert(job.user.clone(), ((job, synced), 0.0));
            self.log.borrow_mut().ended += 1;
            return;
        }
        let at = self.clock.get();
        self.log
            .borrow_mut()
            .running
            .insert(job.user.clone(), (job, at));
    }

    fn take(&mut self, user: Option<&str>) -> Option<Synced> {
        self.look();
        let (came, _) = self.came.remove(&user.map(str::to_owned))?;
        let now = self.clock.get();
        self.log.borrow_mut().taken.push((came.0.clone(), now));
        Some(came)
    }

    fn came(&mut self, empty_after: Option<Duration>) -> bool {
        self.look();
        self.came.values().any(|(came, ran)| {
            eventful(came) || empty_after.is_some_and(|min| *ran >= min.as_secs_f64())
        })
    }

    fn keep_only(&mut self, users: &[Option<String>]) {
        self.log
            .borrow_mut()
            .running
            .retain(|user, _| users.contains(user));
        self.came.retain(|user, _| users.contains(user));
    }
}

/// What a fake worker thread did: each job it ended, when it started on
/// it, and when it ended; and the jobs that the bot dropped.
#[derive(Default)]
pub struct WorkLog {
    pub jobs: Vec<(String, f64, f64)>,
    pub dropped: Vec<u64>,
}

/// The results of a worker thread as the tests drive it: one job at a
/// time, `takes` seconds of the clock each, from when it came or the job
/// before ended.
pub struct Queue<R> {
    clock: Rc<Cell<f64>>,
    takes: f64,
    items: VecDeque<(u64, String, R, f64)>,
    free: f64,
    log: Rc<RefCell<WorkLog>>,
}

impl<R> Queue<R> {
    fn new(clock: Rc<Cell<f64>>, takes: f64) -> (Self, Rc<RefCell<WorkLog>>) {
        let log = Rc::new(RefCell::new(WorkLog::default()));
        let queue = Self {
            clock,
            takes,
            items: VecDeque::new(),
            free: 0.0,
            log: Rc::clone(&log),
        };
        (queue, log)
    }

    fn push(&mut self, id: u64, label: String, result: R) {
        let at = self.clock.get();
        self.items.push_back((id, label, result, at));
    }

    /// Drops the jobs of `ids` that did not start: all but the first, once
    /// its time began.
    fn drop_jobs(&mut self, ids: &[u64]) {
        self.log.borrow_mut().dropped.extend(ids);
        let (now, free) = (self.clock.get(), self.free);
        let mut first = true;
        self.items.retain(|(id, _, _, at)| {
            let started = first && at.max(free) <= now;
            first = false;
            started || !ids.contains(id)
        });
    }

    /// The jobs that started by now, and when each did.
    fn started(&self) -> Vec<(u64, f64)> {
        let (now, mut free) = (self.clock.get(), self.free);
        let mut started = Vec::new();
        for (id, _, _, at) in &self.items {
            let began = at.max(free);
            if began > now {
                break;
            }
            started.push((*id, began));
            free = began + self.takes;
        }
        started
    }

    fn done(&mut self) -> Vec<(u64, R)> {
        let mut done = Vec::new();
        while let Some((_, _, _, at)) = self.items.front() {
            let began = at.max(self.free);
            if self.clock.get() < began + self.takes {
                break;
            }
            let Some((id, label, result, _)) = self.items.pop_front() else {
                break;
            };
            self.free = began + self.takes;
            self.log.borrow_mut().jobs.push((label, began, self.free));
            done.push((id, result));
        }
        done
    }
}

/// The voice of the test, which the bot's own voice and its voice thread
/// share
pub type SpeakSlot = Rc<RefCell<Option<Speak>>>;
/// whisper of the test, which the bot's own and its hearing thread share
pub type HearSlot = Rc<RefCell<Option<Transcribe>>>;

/// The voice thread of the bot as the tests drive it: the test's voice
/// speaks each sentence when the bot gives it, and the result is out as
/// its queue says; its time is the voice's and the queue's. A voice that
/// streams writes the file of a sentence that streams `begins` seconds
/// after it started on it: its wav, or a part of one when it fails.
pub struct FakeVoice {
    queue: Queue<Spoken>,
    speak: SpeakSlot,
    begins: Option<f64>,
    /// The file of each sentence that streams, until it began
    streams: HashMap<u64, PathBuf>,
    began: Vec<(u64, f64)>,
}

impl FakeVoice {
    /// Writes the file of each sentence that streams and began by now.
    fn begin(&mut self) {
        let (Some(begins), now) = (self.begins, self.queue.clock.get()) else {
            return;
        };
        for (id, began) in self.queue.started() {
            if now < began + begins {
                continue;
            }
            let Some(file) = self.streams.remove(&id) else {
                continue;
            };
            let wav = self.queue.items.iter().find(|item| item.0 == id).map_or(
                b"part".to_vec(),
                |(_, _, (spoken, _), _)| match spoken {
                    Ok((wav, _)) => wav.clone(),
                    Err(_) => b"part".to_vec(),
                },
            );
            std::fs::write(&file, wav).expect("the voice writes");
            self.began.push((id, begins));
        }
    }
}

impl Jobs<Sentence, Spoken> for FakeVoice {
    fn start(&mut self, id: u64, (sentence, file): Sentence) {
        let started = self.queue.clock.get();
        let spoken = match self.speak.borrow().as_ref() {
            Some(speak) => speak(&sentence, Audio::Wav),
            None => Err(Error::Refused("no voice".into())),
        };
        let took = self.queue.clock.get() - started + self.queue.takes;
        if let Some(file) = file.filter(|_| self.begins.is_some()) {
            self.streams.insert(id, file);
        }
        self.queue.push(id, sentence, (spoken, took));
    }

    fn drop_jobs(&mut self, ids: &[u64]) {
        self.queue.drop_jobs(ids);
    }

    fn done(&mut self) -> Vec<(u64, Spoken)> {
        self.begin();
        self.queue.done()
    }

    fn begun(&mut self) -> Vec<(u64, f64)> {
        self.begin();
        std::mem::take(&mut self.began)
    }
}

/// The hearing thread of the bot as the tests drive it, as `FakeVoice`
/// goes, with the test's whisper.
pub struct FakeHear {
    queue: Queue<Transcript>,
    hear: HearSlot,
    /// The wav of each job: one that is gone when its time ends cannot
    /// be heard, as the thread reads it then
    paths: HashMap<u64, PathBuf>,
}

impl Jobs<PathBuf, Transcript> for FakeHear {
    fn start(&mut self, id: u64, path: PathBuf) {
        let started = self.queue.clock.get();
        let heard = match self.hear.borrow().as_ref() {
            Some(hear) => hear(&path, true),
            None => Err(Error::Refused("no transcriber".into())),
        };
        let took = self.queue.clock.get() - started + self.queue.takes;
        self.paths.insert(id, path.clone());
        self.queue
            .push(id, path.display().to_string(), (heard, took));
    }

    fn drop_jobs(&mut self, ids: &[u64]) {
        self.queue.drop_jobs(ids);
    }

    fn done(&mut self) -> Vec<(u64, Transcript)> {
        let paths = &mut self.paths;
        self.queue
            .done()
            .into_iter()
            .map(|(id, (heard, took))| match paths.remove(&id) {
                Some(path) if !path.exists() => {
                    let gone = Error::Tool(format!("{}: gone", path.display()));
                    (id, (Err(gone), took))
                }
                _ => (id, (heard, took)),
            })
            .collect()
    }
}

fn unquote(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A sync with one message of the owner in a room.
pub fn msg(room: &str, body: &str, sender: &str, ts: i64, extra: &Value) -> Value {
    let mut content = json!({"msgtype": "m.text", "body": body});
    if let Some(extra) = extra.as_object() {
        for (k, v) in extra {
            content[k] = v.clone();
        }
    }
    json!({"next_batch": "n2", "rooms": {"join": {room: {"timeline": {"prev_batch": "p0", "events": [
        {"type": "m.room.message", "sender": sender, "event_id": "$mine",
         "origin_server_ts": ts, "content": content}]}}}}})
}

pub fn react(room: &str, target: &str, key: &str, sender: &str, ts: i64) -> Value {
    json!({"next_batch": "n4", "rooms": {"join": {room: {"timeline": {"prev_batch": "p0", "events": [
        {"type": "m.reaction", "sender": sender, "origin_server_ts": ts,
         "content": {"m.relates_to": {"rel_type": "m.annotation", "event_id": target, "key": key}}}]}}}}})
}

pub fn invite(room: &str, sender: &str) -> Value {
    json!({"next_batch": "n3", "rooms": {"invite": {room: {"invite_state": {"events": [
        {"type": "m.room.member", "sender": sender, "state_key": BOT,
         "content": {"membership": "invite"}}]}}}}})
}

/// Seconds as Matrix's milliseconds.
pub fn ms(seconds: f64) -> i64 {
    format!("{:.0}", seconds * 1000.0)
        .parse()
        .expect("whole milliseconds")
}

/// A reply to an event.
pub fn reply_to(event: &str) -> Value {
    json!({"m.relates_to": {"m.in_reply_to": {"event_id": event}}})
}

/// A text of the owner with its own event id.
pub fn text_ev(id: &str, body: &str, extra: &Value) -> Value {
    let mut ev = json!({"type": "m.room.message", "event_id": id,
        "content": {"msgtype": "m.text", "body": body}});
    if let Some(extra) = extra.as_object() {
        for (k, v) in extra {
            ev["content"][k] = v.clone();
        }
    }
    ev
}

/// An edit of the owner that gives `target` a new text.
pub fn edit_ev(target: &str, text: &str) -> Value {
    json!({"type": "m.room.message", "event_id": format!("$edit-{target}"),
        "content": {"msgtype": "m.text", "body": format!("* {text}"),
            "m.new_content": {"msgtype": "m.text", "body": text},
            "m.relates_to": {"rel_type": "m.replace", "event_id": target}}})
}

/// A reaction of the owner with its own event id.
pub fn reaction_ev(id: &str, target: &str, key: &str) -> Value {
    json!({"type": "m.reaction", "event_id": id,
        "content": {"m.relates_to": {"rel_type": "m.annotation", "event_id": target, "key": key}}})
}

/// A deletion of the owner.
pub fn redaction_ev(target: &str) -> Value {
    json!({"type": "m.room.redaction", "event_id": format!("$del-{target}"), "redacts": target,
        "content": {"redacts": target}})
}

/// The bot as the tests drive it: a clock, presence, answers, voice and
/// the journal all in hand.
pub struct T {
    pub dir: TempDir,
    pub herdr: FakeHerdr,
    pub matrix: FakeMatrix,
    pub clock: Rc<Cell<f64>>,
    pub answers: Rc<RefCell<HashMap<String, Turn>>>,
    /// Reads of the agents' records left that read nothing
    pub unread: Rc<Cell<u32>>,
    pub heard: Rc<RefCell<Vec<Vec<u8>>>>,
    pub transcript: Rc<RefCell<String>>,
    pub lines: Rc<RefCell<Vec<String>>>,
    /// The voice and whisper of the test, which the bot and its threads
    /// share
    pub speak_fn: SpeakSlot,
    pub hear_fn: HearSlot,
    pub bot: Bot,
    pub room: String,
    pub start: usize,
}

impl T {
    pub fn new() -> Self {
        let dir = TempDir::new();
        let herdr = FakeHerdr::default();
        let matrix = FakeMatrix::default();
        let clock = Rc::new(Cell::new(1000.0));
        let mut t = Self {
            bot: Bot::new(
                Box::new(matrix.clone()),
                Box::new(FakeSyncs::new(&matrix, &clock, 0.0).0),
                Store::new(dir.path().join("unused.json")),
                herdr_matrix::state::State::default(),
                Deps::default(),
            ),
            dir,
            herdr,
            matrix,
            clock,
            answers: Rc::default(),
            unread: Rc::default(),
            heard: Rc::default(),
            transcript: Rc::default(),
            lines: Rc::default(),
            speak_fn: Rc::default(),
            hear_fn: Rc::default(),
            room: String::new(),
            start: 0,
        };
        t.bot = t.make();
        t.bot.onboard().expect("onboard");
        t.bot.sync().expect("sync");
        t.room = t.bot.state().control.clone().expect("a chat");
        t.start = t.matrix.sent().len();
        t
    }

    pub fn state_path(&self) -> std::path::PathBuf {
        self.dir.path().join("state.json")
    }

    pub fn make(&self) -> Bot {
        let (herdr, clock, answers, unread) = (
            self.herdr.clone(),
            self.clock.clone(),
            self.answers.clone(),
            self.unread.clone(),
        );
        let (heard, transcript, lines) = (
            self.heard.clone(),
            self.transcript.clone(),
            self.lines.clone(),
        );
        let store = Store::new(self.state_path());
        let log = lines.clone();
        let state = store
            .load(&move |line| log.borrow_mut().push(line.to_owned()))
            .expect("a state");
        let mut records =
            herdr_matrix::kind::Records::new(Box::new(|_| None), self.dir.path().join("home"));
        *self.speak_fn.borrow_mut() = None;
        *self.hear_fn.borrow_mut() = Some(Box::new(move |path, _| {
            heard.borrow_mut().push(std::fs::read(path)?);
            Ok((
                Heard {
                    text: transcript.borrow().clone(),
                    ..Heard::default()
                },
                Runs::default(),
            ))
        }));
        Bot::new(
            Box::new(self.matrix.clone()),
            Box::new(FakeSyncs::new(&self.matrix, &self.clock, 0.0).0),
            store,
            state,
            Deps {
                owner: OWNER.into(),
                herdr: Box::new(herdr),
                now: Box::new(move || clock.get()),
                answer: Box::new(move |ask| {
                    if unread.get() > 0 {
                        unread.set(unread.get() - 1);
                        return Err(herdr_matrix::kind::Unread);
                    }
                    if ask.confined.is_some() {
                        return records.read(ask);
                    }
                    Ok(answers.borrow().get(&ask.agent.pane_id).cloned())
                }),
                transcribe: Some(self.own_hearing()),
                hear: Some(Box::new(self.fake_hear(0.0).0)),
                speak: None,
                voice: None,
                sleep: Box::new({
                    let clock = self.clock.clone();
                    move |wait| clock.set(clock.get() + wait.as_secs_f64())
                }),
                speak_ready: Box::new(|| true),
                hear_ready: Box::new(|| true),
                log: Box::new(move |line| lines.borrow_mut().push(line.to_owned())),
                files: self.dir.path().join("files"),
                workspace: self.dir.path().join("ws"),
                name: None,
                avatar: None,
                own_chat_avatar: None,
                own_chat_prefix: true,
                inbox: Some(self.inbox()),
                uploads: Some(self.uploads()),
                reactions: Some(self.reactions()),
                events: Some(self.events()),
                wakes: Some(self.wakes()),
                status: Some(self.status()),
                poll: Some(self.polls()),
                calendar: Box::new(calendar),
                local_times: Box::new(|times| times.iter().map(|t| utc(*t)).collect()),
                agents: Vec::new(),
                calls: None,
                music: None,
                record: None,
                typing_hold: TYPING_HOLD,
            },
        )
    }

    pub fn now(&self) -> f64 {
        self.clock.get()
    }

    /// The bot syncs on threads of their own, and each sync takes `takes`
    /// seconds; what they did.
    pub fn sync_threads(&mut self, takes: f64) -> Rc<RefCell<SyncLog>> {
        let (syncs, log) = FakeSyncs::new(&self.matrix, &self.clock, takes);
        self.bot.set_syncs(Box::new(syncs));
        log
    }

    /// The bot's own whisper, the test's.
    fn own_hearing(&self) -> Transcribe {
        let hear = Rc::clone(&self.hear_fn);
        Box::new(move |path, whole| match hear.borrow().as_ref() {
            Some(hear) => hear(path, whole),
            None => Err(Error::Refused("no transcriber".into())),
        })
    }

    /// A hearing thread with the test's whisper, `takes` seconds an
    /// utterance; what it did.
    fn fake_hear(&self, takes: f64) -> (FakeHear, Rc<RefCell<WorkLog>>) {
        let (queue, log) = Queue::new(self.clock.clone(), takes);
        let hear = Rc::clone(&self.hear_fn);
        let paths = HashMap::new();
        (FakeHear { queue, hear, paths }, log)
    }

    /// whisper hears as `hear` does, at once in a call.
    pub fn hear_by(&mut self, hear: Transcribe) {
        *self.hear_fn.borrow_mut() = Some(hear);
        let own = self.own_hearing();
        let (thread, _) = self.fake_hear(0.0);
        let deps = self.bot.deps_mut();
        deps.transcribe = Some(own);
        deps.hear = Some(Box::new(thread));
    }

    /// The bot cannot hear: no whisper.
    pub fn no_hearing(&mut self) {
        let deps = self.bot.deps_mut();
        (deps.transcribe, deps.hear) = (None, None);
    }

    /// whisper in a call takes `takes` seconds an utterance; what its
    /// thread did.
    pub fn hearing_takes(&mut self, takes: f64) -> Rc<RefCell<WorkLog>> {
        let (thread, log) = self.fake_hear(takes);
        self.bot.deps_mut().hear = Some(Box::new(thread));
        log
    }

    /// The voice speaks as `speak` does, at once in a call.
    pub fn speak_by(&mut self, speak: Speak) {
        *self.speak_fn.borrow_mut() = Some(speak);
        let slot = Rc::clone(&self.speak_fn);
        let own: Speak = Box::new(move |text, audio| match slot.borrow().as_ref() {
            Some(speak) => speak(text, audio),
            None => Err(Error::Refused("no voice".into())),
        });
        self.bot.deps_mut().speak = Some(own);
        self.voice_takes(0.0);
    }

    /// The voice of a call takes `takes` seconds a sentence; what its
    /// thread did.
    pub fn voice_takes(&mut self, takes: f64) -> Rc<RefCell<WorkLog>> {
        self.fake_voice(takes, None)
    }

    /// `voice_takes`, and a sentence that streams holds its first audio
    /// `begins` seconds after the voice started on it.
    pub fn voice_streams(&mut self, takes: f64, begins: f64) -> Rc<RefCell<WorkLog>> {
        self.fake_voice(takes, Some(begins))
    }

    fn fake_voice(&mut self, takes: f64, begins: Option<f64>) -> Rc<RefCell<WorkLog>> {
        let (queue, log) = Queue::new(self.clock.clone(), takes);
        let speak = Rc::clone(&self.speak_fn);
        self.bot.deps_mut().voice = Some(Box::new(FakeVoice {
            queue,
            speak,
            begins,
            streams: HashMap::new(),
            began: Vec::new(),
        }));
        log
    }

    pub fn advance(&self, seconds: f64) {
        self.clock.set(self.clock.get() + seconds);
    }

    pub fn ts(&self) -> i64 {
        ms(self.now())
    }

    pub fn set(&self, pane: &str, status: &str) {
        self.herdr.set(pane, status);
    }

    /// `messages` since the last prompt `pane` got.
    pub fn said(&self, pane: &str, messages: &[(&str, &str)], question: Option<Value>) {
        self.said_after(self.prompted_times(pane), pane, messages, question);
    }

    /// `messages` written before the last prompt `pane` got starts.
    pub fn said_late(&self, pane: &str, messages: &[(&str, &str)]) {
        let before = self.prompted_times(pane).saturating_sub(1);
        self.said_after(before, pane, messages, None);
    }

    /// How many prompts `pane` got: the id of the last one's entry.
    fn prompted_times(&self, pane: &str) -> usize {
        self.herdr
            .did("prompt")
            .iter()
            .filter(|c| c[2] == pane)
            .count()
    }

    /// `messages` and `question` after the prompt `pane` got as its
    /// `prompt`th, 0 for the one before the bot's first.
    pub fn said_after(
        &self,
        prompt: usize,
        pane: &str,
        messages: &[(&str, &str)],
        question: Option<Value>,
    ) {
        self.answers.borrow_mut().insert(
            pane.into(),
            Turn {
                prompt: Some(format!("p{prompt}")),
                messages: messages
                    .iter()
                    .map(|(u, t)| (Some((*u).into()), (*t).into()))
                    .collect(),
                question: question.map(Into::into),
                ..Turn::default()
            },
        );
    }

    /// A tool call after the last message of `pane` waits for its result.
    pub fn tool_waits(&self, pane: &str) {
        if let Some(turn) = self.answers.borrow_mut().get_mut(pane) {
            turn.tool_waits = true;
        }
    }

    /// The messages of the turn before the last prompt of `pane`.
    pub fn said_earlier(&self, pane: &str, messages: &[(&str, &str)]) {
        self.answers
            .borrow_mut()
            .entry(pane.into())
            .or_default()
            .earlier = messages
            .iter()
            .map(|(u, t)| (Some((*u).into()), (*t).into()))
            .collect();
    }

    /// The bodies posted since the chat was set up.
    pub fn new_msgs(&self) -> Vec<String> {
        self.matrix.sent()[self.start..].to_vec()
    }

    pub fn last_msg(&self) -> String {
        self.matrix.sent().last().cloned().unwrap_or_default()
    }

    pub fn sync(&mut self) {
        self.bot.sync().expect("sync");
    }

    pub fn poll(&mut self) {
        self.bot.poll().expect("poll");
    }

    pub fn queue(&self, batch: Value) {
        self.matrix.0.borrow_mut().syncs.push(batch);
    }

    pub fn tell_full(&mut self, body: &str, sender: &str, extra: &Value) {
        self.queue(msg(&self.room, body, sender, self.ts(), extra));
        self.sync();
    }

    pub fn tell(&mut self, body: &str) {
        self.tell_full(body, OWNER, &json!({}));
    }

    pub fn tell_with(&mut self, body: &str, extra: &Value) {
        self.tell_full(body, OWNER, extra);
    }

    pub fn react_from(&mut self, target: &str, key: &str, sender: &str) {
        self.queue(react(&self.room, target, key, sender, self.ts()));
        self.sync();
    }

    pub fn react(&mut self, target: &str, key: &str) {
        self.react_from(target, key, OWNER);
    }

    /// Away on, as `!away` turns it on.
    pub fn go_away(&mut self) {
        self.bot.state_mut().away = Away::On;
    }

    pub fn working_then(&mut self, status: &str, pane: &str) {
        self.set(pane, "working");
        self.poll();
        self.go_away();
        self.set(pane, status);
        self.poll();
    }

    /// The agent in `pane` waits on the permission prompt, which the chat
    /// shows with numbered options; the event that shows it.
    pub fn permission(&mut self, pane: &str) -> String {
        self.herdr
            .0
            .borrow_mut()
            .screens
            .insert(pane.into(), PERMISSION.into());
        self.working_then("blocked", pane);
        self.matrix.last_id()
    }

    pub fn speak_with(&mut self, transcript: &str, extra: &Value) {
        *self.transcript.borrow_mut() = transcript.into();
        let mut extra = extra.clone();
        extra["msgtype"] = json!("m.audio");
        extra["url"] = json!("mxc://x/v");
        extra["org.matrix.msc3245.voice"] = json!({});
        self.tell_with("Voice message.ogg", &extra);
    }

    pub fn speak(&mut self, transcript: &str) {
        self.speak_with(transcript, &json!({}));
    }

    pub fn prompted(&mut self, text: &str) {
        ready(self);
        self.tell(text);
    }

    pub fn say(&mut self, text: &str, to: To) {
        self.bot.say(text, to).expect("say");
    }

    /// An agent gone from the list for good: its own chat ends.
    pub fn gone(&mut self, pane: &str) {
        self.herdr.remove(pane);
        for _ in 0..4 {
            self.advance(30.0);
            self.poll();
        }
    }

    pub fn files(&self) -> std::path::PathBuf {
        self.dir.path().join("files")
    }

    pub fn inbox(&self) -> std::path::PathBuf {
        self.dir.path().join("prompts")
    }

    /// Files from the chat, once no more come.
    pub fn files_wait(&mut self) {
        self.advance(herdr_matrix::bot::FILES_WAIT.as_secs_f64());
        self.bot.hand_over_files();
    }

    pub fn uploads(&self) -> std::path::PathBuf {
        self.dir.path().join("uploads")
    }

    /// Queues a file as `herdr-matrix send` does in `pane`.
    pub fn send_file(&self, pane: &str, name: &str, data: &[u8], caption: Option<&str>) {
        let source = self.dir.path().join(name);
        std::fs::write(&source, data).expect("write");
        let upload = herdr_matrix::inbox::Upload {
            pane: pane.into(),
            name: name.into(),
            caption: caption.map(str::to_owned),
            at: self.now(),
            play: false,
        };
        let mut file = std::fs::File::open(&source).expect("open");
        herdr_matrix::inbox::queue_upload(&self.uploads(), &upload, &mut file).expect("queued");
    }

    pub fn reactions(&self) -> std::path::PathBuf {
        self.dir.path().join("reactions")
    }

    /// Queues a reaction as `herdr-matrix react` does in `pane`.
    pub fn react_as(&self, pane: &str, key: Option<&str>, to: Option<&str>) {
        let reaction = herdr_matrix::inbox::Reaction {
            pane: pane.into(),
            key: key.map(str::to_owned),
            to: to.map(str::to_owned),
            at: self.now(),
        };
        herdr_matrix::inbox::queue_reaction(&self.reactions(), &reaction).expect("queued");
    }

    pub fn wakes(&self) -> std::path::PathBuf {
        self.dir.path().join("wakes")
    }

    pub fn status(&self) -> std::path::PathBuf {
        self.dir.path().join("status")
    }

    pub fn polls(&self) -> std::path::PathBuf {
        self.dir.path().join("polls")
    }

    pub fn events(&self) -> std::path::PathBuf {
        self.dir.path().join("events")
    }

    /// Queues the event `event` of a hook of Claude Code in `pane`, as
    /// `herdr-matrix hook` does, with the prompt id `prompt` and `text`.
    pub fn hook_as(&self, pane: &str, event: &str, prompt: &str, text: Option<&str>) {
        let event = herdr_matrix::inbox::HookEvent {
            pane: pane.into(),
            event: event.into(),
            prompt: Some(prompt.into()),
            text: text.map(str::to_owned),
            at: self.now(),
        };
        herdr_matrix::inbox::queue_event(&self.events(), &event).expect("queued");
    }

    /// The `UserPromptSubmit` of the last prompt the bot typed in `pane`,
    /// with the prompt id `prompt`.
    pub fn hook_began(&self, pane: &str, prompt: &str) {
        let typed = self
            .herdr
            .calls()
            .into_iter()
            .rfind(|c| c[0] == "agent" && c[1] == "prompt" && c[2] == pane)
            .map(|c| c[3].clone())
            .expect("a prompt");
        self.hook_as(pane, "UserPromptSubmit", prompt, Some(&typed));
    }

    /// The events with a file the bot sent, in one room or in all.
    pub fn files_sent(&self, room: Option<&str>) -> Vec<Value> {
        let inside = room.map_or_else(
            || "/send/".to_owned(),
            |r| format!("/rooms/{}/send/", quote(r)),
        );
        self.matrix
            .calls()
            .into_iter()
            .filter(|c| c.0 == "PUT" && c.1.contains(&inside))
            .filter_map(|c| c.2)
            .filter(|b| b.get("url").is_some())
            .collect()
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.lines.borrow().clone()
    }

    pub fn clear_log(&self) {
        self.lines.borrow_mut().clear();
    }

    // Own chats

    pub fn spawn(&mut self, pane: &str, name: &str) -> herdr_matrix::state::Chat {
        self.tell(&format!("!chat {name}"));
        self.bot.state().own_chats[pane].clone()
    }

    pub fn tell_in_full(
        &mut self,
        chat: &herdr_matrix::state::Chat,
        body: &str,
        ts: Option<i64>,
        room: Option<&str>,
        sender: &str,
        extra: &Value,
    ) {
        let ts = ts.unwrap_or_else(|| self.ts());
        let batch = msg(room.unwrap_or(&chat.room), body, sender, ts, extra);
        self.matrix
            .0
            .borrow_mut()
            .user_syncs
            .entry(chat.user.clone())
            .or_default()
            .push(batch);
        self.sync();
    }

    pub fn tell_in(&mut self, chat: &herdr_matrix::state::Chat, body: &str) {
        self.tell_in_full(chat, body, None, None, OWNER, &json!({}));
    }

    pub fn in_chat(&self, chat: &herdr_matrix::state::Chat) -> Vec<String> {
        self.matrix.sent_key("body", Some(&chat.room))
    }

    pub fn in_chat_key(&self, chat: &herdr_matrix::state::Chat, key: &str) -> Vec<String> {
        self.matrix.sent_key(key, Some(&chat.room))
    }

    pub fn main(&self) -> Vec<String> {
        self.matrix.sent_key("body", Some(&self.room))[self.start..].to_vec()
    }

    pub fn picture(&mut self, data: &[u8]) -> std::path::PathBuf {
        let pic = self.dir.path().join("contact.png");
        std::fs::write(&pic, data).expect("write");
        self.bot.deps_mut().own_chat_avatar = Some(pic.clone());
        pic
    }

    pub fn react_in(&mut self, chat: &herdr_matrix::state::Chat, target: &str, key: &str) {
        let batch = react(&chat.room, target, key, OWNER, self.ts());
        self.matrix
            .0
            .borrow_mut()
            .user_syncs
            .entry(chat.user.clone())
            .or_default()
            .push(batch);
        self.sync();
    }

    /// One event in the main chat, or in an agent's own chat; from the
    /// owner, now, unless it says otherwise. The homeserver hands it out.
    pub fn event_in(&mut self, chat: Option<&herdr_matrix::state::Chat>, ev: Value) {
        self.events_in(chat, vec![ev]);
    }

    /// Events in one sync, as `event_in` sends one.
    pub fn events_in(&mut self, chat: Option<&herdr_matrix::state::Chat>, mut evs: Vec<Value>) {
        let room = chat.map_or_else(|| self.room.clone(), |c| c.room.clone());
        for ev in &mut evs {
            if ev.get("sender").is_none() {
                ev["sender"] = json!(OWNER);
            }
            if ev.get("origin_server_ts").is_none() {
                ev["origin_server_ts"] = json!(self.ts());
            }
            if let Some(id) = ev["event_id"].as_str() {
                let mut held = ev.clone();
                held["room_id"] = json!(room);
                self.matrix
                    .0
                    .borrow_mut()
                    .events
                    .insert((room.clone(), id.to_owned()), held);
            }
        }
        let batch = json!({"next_batch": "n5", "rooms": {"join": {room: {"timeline":
            {"prev_batch": "p0", "events": evs}}}}});
        match chat {
            Some(chat) => self
                .matrix
                .0
                .borrow_mut()
                .user_syncs
                .entry(chat.user.clone())
                .or_default()
                .push(batch),
            None => self.queue(batch),
        }
        self.sync();
    }

    /// An event the homeserver hands out as event `id` of `room`, with its
    /// content; a deleted one has none.
    pub fn stored(&self, room: &str, id: &str, sender: &str, content: &Value) {
        self.matrix.0.borrow_mut().events.insert(
            (room.into(), id.into()),
            json!({"type": "m.room.message", "sender": sender, "event_id": id,
                   "room_id": room, "content": content.clone()}),
        );
    }

    /// The prompts herdr got, without the bot's marker.
    pub fn prompts(&self) -> Vec<String> {
        self.herdr
            .did("prompt")
            .into_iter()
            .map(|c| c[3].clone())
            .collect()
    }

    /// A turn from an agent's own chat, under way.
    pub fn contact_turn(&mut self) -> (herdr_matrix::state::Chat, usize) {
        self.set("wA:p1", "idle");
        let chat = self.spawn("wA:p1", "repo-wA");
        self.poll();
        let before = self.main().len();
        self.tell_in(&chat, "Hello");
        self.set("wA:p1", "working");
        self.poll();
        self.said("wA:p1", &[("u1", "Looking.")], None);
        self.poll();
        (chat, before)
    }
}

/// The agent in `wA:p1`, idle after an old answer.
pub fn ready(t: &mut T) {
    t.set("wA:p1", "idle");
    t.said("wA:p1", &[("u1", "old answer")], None);
    t.poll();
}

/// The agent in `wA:p1` says `messages` after the old answer, works, and
/// ends.
pub fn answers(t: &mut T, messages: &[(&str, &str)]) {
    let mut all = vec![("u1", "old answer")];
    all.extend_from_slice(messages);
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &all, None);
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
}

/// An agent whose answer is posted: the event of that answer.
pub fn answered(t: &mut T, pane: &str, answer: &str) -> String {
    t.said(pane, &[("u1", answer)], None);
    t.working_then("idle", pane);
    t.matrix.last_id()
}

/// The content of each message the bot sent.
pub fn contents(t: &T) -> Vec<Value> {
    t.matrix
        .calls()
        .into_iter()
        .filter(|c| c.0 == "PUT" && c.1.contains("/send/m.room.message/"))
        .filter_map(|c| c.2)
        .collect()
}

pub fn last_msgtype(t: &T) -> String {
    t.matrix
        .sent_key("msgtype", None)
        .last()
        .cloned()
        .unwrap_or_default()
}

/// The voice messages the bot sent, in one room or in all.
pub fn voices(t: &T, room: Option<&str>) -> Vec<Value> {
    t.files_sent(room)
        .into_iter()
        .filter(|b| b.get("org.matrix.msc3245.voice").is_some())
        .collect()
}

pub fn workspaces_made(t: &T) -> Vec<Vec<String>> {
    t.herdr
        .calls()
        .into_iter()
        .filter(|c| c[0] == "workspace" && c[1] == "create")
        .collect()
}
