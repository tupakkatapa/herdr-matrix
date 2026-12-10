//! The local record of the turns through the bot: what the owner said or
//! wrote, the prompts from the machine, and the answers to them, a JSON
//! line each, in a file for each month. It is never sent, and the journal
//! never shows its text.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::inbound::failure;
use super::{Bot, To};
use crate::gate::civil;
use crate::matrix::{Api as _, As, Inbound, What};
use crate::state::Chat;
use crate::voice::{Heard, no_words};
use crate::{Error, Result, files};

/// Where the bot records the turns, and how many days it keeps a line;
/// none keeps each line until the owner deletes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub dir: PathBuf,
    pub keep_days: Option<u32>,
}

/// `now`, seconds since the epoch, as an RFC 3339 time in UTC, to the
/// second.
fn stamp(now: f64) -> String {
    let secs = Duration::try_from_secs_f64(now)
        .unwrap_or_default()
        .as_secs();
    let (year, month, day) = civil(i64::try_from(secs / 86_400).unwrap_or_default());
    let of_day = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// Seconds after a voice message was sent by which the bot heard it, at
/// most: the time whisper has, and the queue before it
const HEARD_WITHIN: f64 = 300.0;

/// The longest pause, in ms, that the record leaves out
const PAUSE_RECORDED: u64 = 500;

/// An I/O failure on `path`, which it names.
fn on(path: &Path) -> impl Fn(std::io::Error) -> Error {
    move |err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("{}: {err}", path.display()),
        ))
    }
}

/// Appends `line` to the file of the month `at` is in, in `dir`, a private
/// directory. The file is a regular file of mode 0600, opened without
/// following a symlink.
fn append(dir: &Path, at: &str, line: &Value) -> Result<()> {
    locked(dir, || append_line(dir, at, line))
}

/// Runs `f` while this process holds the lock of the record in `dir`: the
/// bot and a backfill append to it, and a prune rewrites its files.
fn locked<T>(dir: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    files::private_dir(dir)?;
    let path = dir.join("lock");
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(on(&path))?;
    file.lock().map_err(on(&path))?;
    f()
}

/// `append`, with the lock of the record held.
fn append_line(dir: &Path, at: &str, line: &Value) -> Result<()> {
    let path = dir.join(format!("{}.jsonl", &at[..7]));
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
        .map_err(on(&path))?;
    if !file.metadata().map_err(on(&path))?.is_file() {
        return Err(Error::Refused(format!(
            "{}: not a regular file",
            path.display()
        )));
    }
    append_whole(&mut file, format!("{line}\n").as_bytes(), |file, bytes| {
        file.write_all(bytes)
    })
    .map_err(on(&path))
}

/// Writes `bytes` at the end of `file` by `write`. A write that fails, as
/// on a full disk, leaves `file` at its old length: no part of a line
/// stays to join the next one.
fn append_whole(
    file: &mut fs::File,
    bytes: &[u8],
    write: impl FnOnce(&mut fs::File, &[u8]) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let len = file.metadata()?.len();
    write(file, bytes).inspect_err(|_| {
        let _ = file.set_len(len);
    })
}

/// The lines of each month file in `dir` that the bot can read.
fn lines(dir: &Path) -> Result<Vec<Value>> {
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(on(dir))?,
    };
    let mut lines = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let mut text = String::new();
        files::open_inside(dir, &path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .map_err(on(&path))?;
        lines.extend(text.lines().filter_map(|l| serde_json::from_str(l).ok()));
    }
    Ok(lines)
}

/// The events of the voice messages that `lines` hold.
fn messages(lines: &[Value]) -> BTreeSet<String> {
    lines
        .iter()
        .filter_map(|l| l["message"].as_str().map(str::to_owned))
        .collect()
}

/// Appends to the record in `dir` the lines `new` in the order of their
/// times, but one whose voice message the bot recorded meanwhile; how many.
fn write_new(dir: &Path, mut new: Vec<Value>) -> Result<usize> {
    if new.is_empty() {
        return Ok(0);
    }
    new.sort_by(|a, b| a["at"].as_str().cmp(&b["at"].as_str()));
    locked(dir, || {
        let known = messages(&lines(dir)?);
        let mut written = 0;
        for line in new
            .iter()
            .filter(|l| l["message"].as_str().is_none_or(|m| !known.contains(m)))
        {
            append_line(dir, line["at"].as_str().unwrap_or_default(), line)?;
            written += 1;
        }
        Ok(written)
    })
}

/// Adds to `line` the words of `said`, with their times, and its pauses
/// longer than [`PAUSE_RECORDED`], when whisper gave the times.
fn add_words(line: &mut Value, said: &Heard) {
    if said.words.iter().any(|w| w.start.is_some()) {
        let pauses: Vec<_> = said
            .pauses
            .iter()
            .filter(|p| p.ms > PAUSE_RECORDED)
            .collect();
        line["words"] = json!(said.words);
        line["pauses"] = json!(pauses);
    }
}

/// What a backfill of the record did: the lines it wrote, and the voice
/// messages it could not hear and the rooms it could not read to the end,
/// each with why.
#[derive(Debug, Default)]
pub struct Backfilled {
    pub written: usize,
    pub failed: Vec<(String, Error)>,
}

/// Removes from each month file in `dir` the lines older than `cutoff`, an
/// RFC 3339 time in UTC, and a file that holds no line after that. A line
/// without a time that the bot can read stays.
fn prune(dir: &Path, cutoff: &str) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(on(dir))?,
    };
    locked(dir, || prune_files(dir, entries, cutoff))
}

/// `prune` of the `entries` of `dir`, with the lock of the record held.
fn prune_files(dir: &Path, entries: fs::ReadDir, cutoff: &str) -> Result<()> {
    for entry in entries.flatten() {
        let path = entry.path();
        // What a prune that stopped before its rename left
        if entry.file_name().as_encoded_bytes().starts_with(b".")
            && entry.file_type().is_ok_and(|t| !t.is_dir())
        {
            files::remove(&path).map_err(on(&path))?;
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let mut text = String::new();
        files::open_inside(dir, &path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .map_err(on(&path))?;
        let lines: Vec<&str> = text.lines().collect();
        let kept: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| v["at"].as_str().map(|at| at >= cutoff))
                    .unwrap_or(true)
            })
            .collect();
        if kept.is_empty() {
            files::remove(&path).map_err(on(&path))?;
        } else if kept.len() < lines.len() {
            let new = dir.join(format!(".{}", files::random_name()));
            let written = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)
                .and_then(|mut file| {
                    file.write_all(format!("{}\n", kept.join("\n")).as_bytes())?;
                    file.sync_all()
                })
                .and_then(|()| fs::rename(&new, &path));
            if written.is_err() {
                let _ = fs::remove_file(&new);
            }
            written.map_err(on(&path))?;
        }
    }
    Ok(())
}

impl Bot {
    /// Records that the owner said or wrote `heard` by `medium`, `call`,
    /// `voice` or `text`, or that the machine prompted it, `machine`, to the
    /// agent in `pane`, in `chat`; the id of the turn it starts. None without
    /// a record. The words of `said`, with their times, go in the line, and
    /// its pauses longer than [`PAUSE_RECORDED`]; the Matrix event of a
    /// voice message, `message`, too.
    pub(super) fn record_heard(
        &mut self,
        medium: &str,
        heard: &str,
        said: Option<&Heard>,
        pane: Option<&str>,
        chat: Option<&Chat>,
        message: Option<&str>,
    ) -> Option<String> {
        self.deps.record.as_ref()?;
        let turn = files::random_name();
        let mut line = self.record_line(&turn, medium, pane, "heard", heard);
        self.add_became(&mut line, heard);
        if let Some(said) = said {
            add_words(&mut line, said);
        }
        if let Some(message) = message {
            line["message"] = json!(message);
        }
        self.write_record(&line, chat);
        Some(turn)
    }

    /// Adds to `line` the key or command that `heard` became, if any.
    fn add_became(&self, line: &mut Value, heard: &str) {
        let (became, a_key_or_command) = self.typed(heard);
        if a_key_or_command {
            line["became"] = json!(became);
        }
    }

    /// Hears again the voice messages of the owner in the main chat and in
    /// the own chats, and records each as a `heard` line at the time he
    /// sent it, with its event as `message`. It skips a message whose
    /// event the record holds, one sent after the first line without a
    /// `message`, as the record holds the voice messages from then on, a
    /// line without a `message` of the same text heard by `HEARD_WITHIN`
    /// after it, and one older than the days the record keeps. It
    /// writes the lines in the order of their times, sends nothing, and
    /// changes no state.
    ///
    /// # Errors
    /// Without a record or a transcriber; when the record cannot be read or
    /// written.
    pub fn backfill(&mut self) -> Result<Backfilled> {
        let Some(record) = self.deps.record.clone() else {
            return Err(Error::Setting("no record: set record.enable".into()));
        };
        if self.deps.transcribe.is_none() {
            return Err(Error::Setting(
                "no transcriber: set transcribe.enable".into(),
            ));
        }
        let old = lines(&record.dir)?;
        let known = messages(&old);
        let unkeyed: Vec<&Value> = old.iter().filter(|l| l.get("message").is_none()).collect();
        let since = unkeyed.iter().filter_map(|l| l["at"].as_str()).min();
        let kept_from = record
            .keep_days
            .map(|days| stamp(self.now() - f64::from(days) * 86_400.0));
        let mut rooms: Vec<(String, Option<Chat>)> = Vec::new();
        if let Some(control) = self.state.control.clone() {
            rooms.push((control, None));
        }
        rooms.extend(
            self.state
                .own_chats
                .values()
                .map(|chat| (chat.room.clone(), Some(chat.clone()))),
        );
        let owner = self.deps.owner.clone();
        let mut done = Backfilled::default();
        for (room, chat) in rooms {
            let by = chat.as_ref().map_or(As::Bot, |c| As::User(&c.user));
            let mut new = Vec::new();
            let mut from = None;
            loop {
                let (page, end) = match self.matrix.messages(&room, by, from.as_deref(), None) {
                    Ok(read) => read,
                    Err(err) => {
                        done.failed.push((room.clone(), err));
                        break;
                    }
                };
                for ev in &page {
                    let Some(Inbound {
                        id: Some(id),
                        ts,
                        what: What::Voice(media),
                        ..
                    }) = Inbound::parse(ev, &owner)
                    else {
                        continue;
                    };
                    let at = stamp(ts);
                    if known.contains(id.as_str())
                        || since.is_some_and(|since| at.as_str() >= since)
                        || kept_from.as_ref().is_some_and(|from| at < *from)
                    {
                        continue;
                    }
                    let heard_by = stamp(ts + HEARD_WITHIN);
                    let heard = match self.hear(&media) {
                        Ok(heard) if no_words(&heard.text) => continue,
                        // The line the bot wrote when it heard the message
                        Ok(heard)
                            if unkeyed.iter().any(|l| {
                                l["medium"] == "voice"
                                    && l["text"] == heard.text.as_str()
                                    && l["at"]
                                        .as_str()
                                        .is_some_and(|a| a >= at.as_str() && a <= heard_by.as_str())
                            }) =>
                        {
                            continue;
                        }
                        Ok(heard) => heard,
                        Err(err) => {
                            done.failed.push((id, err));
                            continue;
                        }
                    };
                    let mut line = json!({"at": at, "turn": files::random_name(), "medium": "voice",
                        "agent": chat.as_ref().and_then(|c| c.name.as_ref()),
                        "cwd": chat.as_ref().and_then(|c| c.agent.as_ref()),
                        "event": "heard", "text": heard.text});
                    self.add_became(&mut line, &heard.text);
                    add_words(&mut line, &heard);
                    line["message"] = json!(id);
                    new.push(line);
                }
                // A page may be empty and still not the last
                match end {
                    Some(end) if from.as_ref() != Some(&end) => from = Some(end),
                    _ => break,
                }
            }
            done.written += write_new(&record.dir, new)?;
        }
        Ok(done)
    }

    /// Records `text`, the answer of the agent in `pane` in the turn `turn`
    /// that started by `medium`, in `chat`.
    pub(super) fn record_answer(
        &mut self,
        turn: &str,
        medium: &str,
        pane: &str,
        text: &str,
        chat: Option<&Chat>,
    ) {
        let line = self.record_line(turn, medium, Some(pane), "answered", text);
        self.write_record(&line, chat);
    }

    /// A line of the record, now, with the name and folder of the agent in
    /// `pane` as herdr last listed it.
    fn record_line(
        &self,
        turn: &str,
        medium: &str,
        pane: Option<&str>,
        event: &str,
        text: &str,
    ) -> Value {
        let agent = pane.and_then(|p| self.listed.iter().find(|a| a.pane_id == p));
        json!({"at": stamp(self.now()), "turn": turn, "medium": medium,
            "agent": agent.map(|a| &a.name), "cwd": agent.and_then(|a| a.cwd.as_ref()),
            "event": event, "text": text})
    }

    /// Appends `line` to the record. A failure is logged, and said quietly
    /// in `chat` once a run: the turn goes on.
    fn write_record(&mut self, line: &Value, chat: Option<&Chat>) {
        let Some(record) = &self.deps.record else {
            return;
        };
        let at = line["at"].as_str().unwrap_or_default();
        let Err(err) = append(&record.dir, at, line) else {
            return;
        };
        self.log(&format!("error: record: {err}"));
        if self.told.insert("record") {
            let said = failure("record what you said", &err);
            self.notice(&said, To::chat(chat).quiet());
        }
    }

    /// Removes the lines of the record older than its days, if it has
    /// some. A failure is logged.
    pub(super) fn prune_record(&mut self, now: f64) {
        let Some(Record {
            dir,
            keep_days: Some(days),
        }) = self.deps.record.clone()
        else {
            return;
        };
        let cutoff = stamp(now - f64::from(days) * 86_400.0);
        if let Err(err) = prune(&dir, &cutoff) {
            self.log(&format!("error: record: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn stamp_is_rfc_3339_in_utc() {
        assert_eq!(stamp(0.0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(1_794_832_215.9), "2026-11-16T12:30:15Z");
        assert_eq!(stamp(1_709_164_799.0), "2024-02-28T23:59:59Z");
    }

    #[test]
    fn append_makes_a_private_file_for_each_month() {
        let dir = TempDir::new();
        let spoken = dir.path().join("state").join("spoken");
        for (at, text) in [
            ("2026-11-30T23:59:59Z", "a"),
            ("2026-12-01T00:00:00Z", "b"),
            ("2026-12-02T10:00:00Z", "c"),
        ] {
            append(&spoken, at, &json!({"at": at, "text": text})).expect("appended");
        }
        let mode = |p: &Path| fs::metadata(p).expect("there").permissions().mode() & 0o777;
        assert_eq!(mode(&spoken), 0o700);
        let december = spoken.join("2026-12.jsonl");
        assert_eq!(mode(&december), 0o600);
        assert_eq!(
            fs::read_to_string(&december).expect("read"),
            "{\"at\":\"2026-12-01T00:00:00Z\",\"text\":\"b\"}\n{\"at\":\"2026-12-02T10:00:00Z\",\"text\":\"c\"}\n"
        );
        assert!(spoken.join("2026-11.jsonl").is_file());
    }

    #[test]
    fn append_does_not_follow_a_symlink() {
        let dir = TempDir::new();
        let spoken = dir.path().join("spoken");
        files::private_dir(&spoken).expect("made");
        let target = dir.path().join("target");
        fs::write(&target, "kept").expect("written");
        std::os::unix::fs::symlink(&target, spoken.join("2026-12.jsonl")).expect("linked");
        let line = json!({"at": "2026-12-02T10:00:00Z"});
        assert!(append(&spoken, "2026-12-02T10:00:00Z", &line).is_err());
        assert_eq!(fs::read_to_string(&target).expect("read"), "kept");
    }

    #[test]
    fn failed_append_leaves_no_part_of_its_line() {
        let dir = TempDir::new();
        let path = dir.path().join("2026-12.jsonl");
        fs::write(&path, "{}\n").expect("written");
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opened");
        let full = append_whole(&mut file, b"{\"a\":1}\n", |file, bytes| {
            file.write_all(&bytes[..3])?;
            Err(std::io::ErrorKind::StorageFull.into())
        });
        assert!(full.is_err());
        append_whole(&mut file, b"{\"b\":2}\n", |file, bytes| {
            file.write_all(bytes)
        })
        .expect("appended");
        assert_eq!(fs::read_to_string(&path).expect("read"), "{}\n{\"b\":2}\n");
    }

    #[test]
    fn append_waits_while_a_prune_holds_the_record() {
        let dir = TempDir::new();
        let spoken = dir.path().join("spoken");
        let at = "2026-12-01T00:00:00Z";
        let appending = locked(&spoken, || {
            let spoken = spoken.clone();
            let appending = std::thread::spawn(move || append(&spoken, at, &json!({"at": at})));
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(!appending.is_finished());
            Ok(appending)
        })
        .expect("locked");
        appending.join().expect("joined").expect("appended");
        assert!(spoken.join("2026-12.jsonl").is_file());
    }

    #[test]
    fn prune_removes_stale_temporary_files() {
        let dir = TempDir::new();
        let spoken = dir.path().join("spoken");
        let at = "2026-12-01T00:00:00Z";
        append(&spoken, at, &json!({"at": at})).expect("appended");
        fs::write(spoken.join(".abcdefgh"), "half").expect("written");
        prune(&spoken, "2026-11-25T00:00:00Z").expect("pruned");
        assert!(!spoken.join(".abcdefgh").exists());
        assert!(spoken.join("2026-12.jsonl").is_file());
    }

    #[test]
    fn prune_removes_old_lines_and_empty_months() {
        let dir = TempDir::new();
        let spoken = dir.path().join("spoken");
        for at in [
            "2026-10-31T23:00:00Z",
            "2026-11-20T09:00:00Z",
            "2026-11-25T09:00:00Z",
            "2026-12-01T00:00:00Z",
        ] {
            append(&spoken, at, &json!({"at": at})).expect("appended");
        }
        fs::OpenOptions::new()
            .append(true)
            .open(spoken.join("2026-11.jsonl"))
            .and_then(|mut file| file.write_all(b"not json\n"))
            .expect("written");
        prune(&spoken, "2026-11-25T00:00:00Z").expect("pruned");
        assert!(!spoken.join("2026-10.jsonl").exists());
        assert_eq!(
            fs::read_to_string(spoken.join("2026-11.jsonl")).expect("read"),
            "{\"at\":\"2026-11-25T09:00:00Z\"}\nnot json\n"
        );
        let mode = fs::metadata(spoken.join("2026-11.jsonl"))
            .expect("there")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            fs::read_to_string(spoken.join("2026-12.jsonl")).expect("read"),
            "{\"at\":\"2026-12-01T00:00:00Z\"}\n"
        );
        let names: BTreeSet<String> = fs::read_dir(&spoken)
            .expect("listed")
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names,
            ["2026-11.jsonl", "2026-12.jsonl", "lock"]
                .map(String::from)
                .into()
        );
        prune(&dir.path().join("missing"), "2026-11-25T00:00:00Z").expect("nothing to prune");
    }
}
