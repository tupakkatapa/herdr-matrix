//! The record filled again from the voice messages in the chats.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use crate::fakes::{OWNER, T, text_ev};
use herdr_matrix::bot::Record;
use herdr_matrix::voice::{Heard, Runs};
use serde_json::{Value, json};

/// A voice message `id` of `sender`, `secs` after the epoch.
fn voice_ev(id: &str, sender: &str, secs: i64) -> Value {
    let mut ev = text_ev(
        id,
        "Voice message.ogg",
        &json!({"msgtype": "m.audio", "url": "mxc://x/v", "org.matrix.msc3245.voice": {}}),
    );
    ev["sender"] = json!(sender);
    ev["origin_server_ts"] = json!(secs * 1000);
    ev
}

/// The lines of the month file of January 1970 in `dir`.
fn recorded(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("1970-01.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

#[test]
fn backfill_records_old_voice_messages_once_and_sends_nothing() {
    let mut t = T::new();
    let dir = t.dir.path().join("record");
    t.bot.deps_mut().record = Some(Record {
        dir: dir.clone(),
        keep_days: None,
    });
    fs::create_dir_all(&dir).expect("a record");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("a private record");
    let live = json!({"at": "1970-01-01T00:30:00Z", "turn": "t", "medium": "voice",
        "agent": null, "cwd": null, "event": "heard", "text": "live"});
    fs::write(dir.join("1970-01.jsonl"), format!("{live}\n")).expect("a line");
    *t.transcript.borrow_mut() = "run the tests".into();
    let mut text = text_ev("$text", "hello", &json!({}));
    text["sender"] = json!(OWNER);
    let page = |evs: Vec<Value>, end: Option<&str>| match end {
        Some(end) => json!({"chunk": evs, "end": end}),
        None => json!({"chunk": evs}),
    };
    let pages = || {
        [
            page(
                vec![voice_ev("$new", OWNER, 2400), text.clone()],
                Some("p1"),
            ),
            page(
                vec![
                    voice_ev("$other", "@bob:example.org", 900),
                    voice_ev("$late", OWNER, 1200),
                    voice_ev("$early", OWNER, 600),
                ],
                None,
            ),
        ]
    };
    t.matrix.0.borrow_mut().pages.extend(pages());
    let sent = t.matrix.sent().len();
    let done = t.bot.backfill().expect("a backfill");
    assert_eq!((done.written, done.failed.len()), (2, 0));
    let lines = recorded(&dir);
    assert_eq!(lines[0], live);
    let backfilled = |at: &str, id: &str| {
        json!({"at": at, "turn": lines[1]["turn"], "medium": "voice", "agent": null,
            "cwd": null, "event": "heard", "text": "run the tests", "message": id})
    };
    assert_eq!(lines[1], backfilled("1970-01-01T00:10:00Z", "$early"));
    let turn = lines[2]["turn"].clone();
    assert_ne!(turn, lines[1]["turn"]);
    let mut late = backfilled("1970-01-01T00:20:00Z", "$late");
    late["turn"] = turn;
    assert_eq!(lines[2], late);
    t.matrix.0.borrow_mut().pages.extend(pages());
    assert_eq!(t.bot.backfill().expect("a backfill").written, 0);
    assert_eq!(recorded(&dir).len(), 3);
    assert_eq!(t.matrix.sent().len(), sent);
}

#[test]
fn voice_message_records_its_event() {
    let mut t = T::new();
    let dir = t.dir.path().join("record");
    t.bot.deps_mut().record = Some(Record {
        dir: dir.clone(),
        keep_days: None,
    });
    t.prompted("Hello");
    t.speak("run the tests");
    let lines = recorded(&dir);
    let voice = lines.last().expect("a line");
    assert_eq!(voice["medium"], "voice");
    assert!(
        voice["message"]
            .as_str()
            .is_some_and(|id| id.starts_with('$'))
    );
}

#[test]
fn backfill_skips_what_the_record_no_longer_keeps_and_the_first_live_message() {
    let mut t = T::new();
    let dir = t.dir.path().join("record");
    t.bot.deps_mut().record = Some(Record {
        dir: dir.clone(),
        keep_days: Some(1),
    });
    fs::create_dir_all(&dir).expect("a record");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("a private record");
    t.advance(3.0 * 86_400.0);
    let live = json!({"at": "1970-01-03T12:00:04Z", "turn": "t", "medium": "voice",
        "agent": null, "cwd": null, "event": "heard", "text": "run the tests"});
    fs::write(dir.join("1970-01.jsonl"), format!("{live}\n")).expect("a line");
    *t.transcript.borrow_mut() = "run the tests".into();
    t.matrix.0.borrow_mut().pages.push(json!({"chunk": [
        voice_ev("$live", OWNER, 2 * 86_400 + 12 * 3600),
        voice_ev("$kept", OWNER, 2 * 86_400 + 3600),
        voice_ev("$pruned", OWNER, 600),
    ]}));
    let done = t.bot.backfill().expect("a backfill");
    assert_eq!(done.written, 1);
    let lines = recorded(&dir);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["message"], "$kept");
}

/// A record in the private directory `record` of `t`.
fn with_record(t: &mut T) -> std::path::PathBuf {
    let dir = t.dir.path().join("record");
    t.bot.deps_mut().record = Some(Record {
        dir: dir.clone(),
        keep_days: None,
    });
    fs::create_dir_all(&dir).expect("a record");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("a private record");
    dir
}

#[test]
fn backfill_writes_no_line_for_a_message_the_live_bot_recorded_meanwhile() {
    let mut t = T::new();
    let dir = with_record(&mut t);
    let record = dir.join("1970-01.jsonl");
    t.hear_by(Box::new(move |_, _| {
        let live = json!({"at": "1970-01-01T00:10:01Z", "turn": "t", "medium": "voice",
            "agent": null, "cwd": null, "event": "heard", "text": "run the tests",
            "message": "$early"});
        fs::write(&record, format!("{live}\n")).expect("a line");
        Ok((
            Heard {
                text: "run the tests".into(),
                ..Heard::default()
            },
            Runs::default(),
        ))
    }));
    t.matrix
        .0
        .borrow_mut()
        .pages
        .push(json!({"chunk": [voice_ev("$early", OWNER, 600)]}));
    let done = t.bot.backfill().expect("a backfill");
    assert_eq!(done.written, 0);
    assert_eq!(recorded(&dir).len(), 1);
}

#[test]
fn backfill_reads_on_after_an_empty_page() {
    let mut t = T::new();
    let dir = with_record(&mut t);
    *t.transcript.borrow_mut() = "run the tests".into();
    t.matrix.0.borrow_mut().pages.extend([
        json!({"chunk": [], "end": "p1"}),
        json!({"chunk": [voice_ev("$early", OWNER, 600)]}),
    ]);
    let done = t.bot.backfill().expect("a backfill");
    assert_eq!(done.written, 1);
    assert_eq!(recorded(&dir)[0]["message"], "$early");
}
