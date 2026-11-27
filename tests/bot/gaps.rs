//! Messages that came between two syncs, more than one sync hands out.

use crate::fakes::{OWNER, T, text_ev};
use herdr_matrix::state::Chat;
use serde_json::{Value, json};

const LOST: &str = "Some of your messages did not reach me. Send them again.";

/// Texts `m0` to `m<n-1>` of the owner, a second apart.
fn texts(t: &T, n: i64) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let mut ev = text_ev(&format!("$t{i}"), &format!("m{i}"), &json!({}));
            ev["sender"] = json!(OWNER);
            ev["origin_server_ts"] = json!(t.ts() + i * 1000);
            ev
        })
        .collect()
}

fn words(from: usize, to: usize) -> Vec<String> {
    (from..to).map(|i| format!("m{i}")).collect()
}

/// A sync of the main chat, or of an own chat, that shows the last `shown`
/// of `evs` and is limited; `/messages` hands out the rest in pages of
/// `page`, newest first, the last without an `end`.
fn burst(t: &mut T, chat: Option<&Chat>, evs: &[Value], shown: usize, page: usize) {
    let (older, timeline) = evs.split_at(evs.len() - shown);
    let older: Vec<Value> = older.iter().rev().cloned().collect();
    let count = older.len().div_ceil(page);
    let pages = older.chunks(page).enumerate().map(|(i, chunk)| {
        if i + 1 == count {
            json!({"chunk": chunk})
        } else {
            json!({"chunk": chunk, "end": format!("p{}", i + 1)})
        }
    });
    t.matrix.0.borrow_mut().pages.extend(pages);
    limited(t, chat, timeline);
}

/// A limited sync that shows `timeline`.
fn limited(t: &mut T, chat: Option<&Chat>, timeline: &[Value]) {
    let room = chat.map_or_else(|| t.room.clone(), |c| c.room.clone());
    let batch = json!({"next_batch": "n6", "rooms": {"join": {room: {"timeline":
        {"events": timeline, "limited": true, "prev_batch": "p0"}}}}});
    match chat {
        Some(chat) => t
            .matrix
            .0
            .borrow_mut()
            .user_syncs
            .entry(chat.user.clone())
            .or_default()
            .push(batch),
        None => t.queue(batch),
    }
    t.sync();
}

/// The `/messages` requests: from and to.
fn reads(t: &T) -> Vec<(String, String)> {
    let at = |q: &[(String, String)], key: &str| {
        q.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    t.matrix
        .calls()
        .into_iter()
        .filter(|c| c.1.ends_with("/messages"))
        .map(|c| (at(&c.3, "from"), at(&c.3, "to")))
        .collect()
}

fn idle() -> T {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.poll();
    t
}

fn own_chat(t: &mut T) -> Chat {
    let chat = t.spawn("wA:p1", "repo-wA");
    t.poll();
    chat
}

#[test]
fn burst_in_the_main_chat_reaches_the_agent_whole() {
    let mut t = idle();
    let evs = texts(&t, 12);
    burst(&mut t, None, &evs, 3, 100);
    assert_eq!(t.prompts(), words(0, 12));
    assert_eq!(reads(&t), [("p0".to_owned(), "n".to_owned())]);
    assert!(!t.main().contains(&LOST.to_owned()), "{:?}", t.main());
}

#[test]
fn burst_in_an_own_chat_reaches_the_agent_whole() {
    let mut t = idle();
    let chat = own_chat(&mut t);
    let before = t.prompts().len();
    let evs = texts(&t, 12);
    burst(&mut t, Some(&chat), &evs, 3, 100);
    assert_eq!(t.prompts()[before..], words(0, 12));
    let read = t
        .matrix
        .calls()
        .into_iter()
        .find(|c| c.1.ends_with("/messages"))
        .expect("a read");
    assert!(
        read.3.contains(&("user_id".into(), chat.user.clone())),
        "{read:?}"
    );
    assert_eq!(reads(&t), [("p0".to_owned(), chat.since.expect("a token"))]);
}

#[test]
fn gap_of_two_pages_is_read_page_by_page() {
    let mut t = idle();
    let evs = texts(&t, 12);
    burst(&mut t, None, &evs, 2, 5);
    assert_eq!(t.prompts(), words(0, 12));
    assert_eq!(
        reads(&t),
        [
            ("p0".to_owned(), "n".to_owned()),
            ("p1".to_owned(), "n".to_owned())
        ]
    );
}

#[test]
fn gap_that_fails_is_said_once_and_the_rest_handled() {
    let mut t = idle();
    t.matrix.0.borrow_mut().refuse.push("/messages".into());
    let evs = texts(&t, 12);
    burst(&mut t, None, &evs, 3, 100);
    assert_eq!(t.prompts(), words(9, 12));
    let lost: Vec<String> = t.main().into_iter().filter(|m| m == LOST).collect();
    assert_eq!(lost.len(), 1, "{:?}", t.main());
    let kinds = t.matrix.sent_key("msgtype", Some(&t.room));
    let bodies = t.matrix.sent_key("body", Some(&t.room));
    let at = bodies.iter().rposition(|m| m == LOST).expect("said");
    assert_eq!(kinds[at], "m.text");
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l.starts_with(&format!("error: gap in {}: ", t.room))),
        "{:?}",
        t.log_lines()
    );
    assert_eq!(t.bot.state().since.as_deref(), Some("n6"));
}

#[test]
fn gap_of_more_pages_than_read_is_said_in_its_chat() {
    let mut t = idle();
    let chat = own_chat(&mut t);
    let before = t.prompts().len();
    let evs = texts(&t, 14);
    burst(&mut t, Some(&chat), &evs, 3, 1);
    assert_eq!(reads(&t).len(), 10);
    assert_eq!(t.prompts()[before..], words(1, 14));
    let lost: Vec<String> = t.in_chat(&chat).into_iter().filter(|m| m == LOST).collect();
    assert_eq!(lost.len(), 1, "{:?}", t.in_chat(&chat));
    assert!(!t.main().contains(&LOST.to_owned()), "{:?}", t.main());
}

#[test]
fn sync_that_is_not_limited_reads_no_gap() {
    let mut t = idle();
    let evs = texts(&t, 1);
    let room = t.room.clone();
    t.queue(
        json!({"next_batch": "n6", "rooms": {"join": {room: {"timeline":
        {"events": evs, "limited": false, "prev_batch": "p0"}}}}}),
    );
    t.sync();
    assert_eq!(t.prompts(), ["m0"]);
    assert!(reads(&t).is_empty(), "{:?}", reads(&t));
}

#[test]
fn event_both_in_the_gap_and_the_timeline_is_handled_once() {
    let mut t = idle();
    let evs = texts(&t, 3);
    let page: Vec<Value> = evs.iter().rev().cloned().collect();
    t.matrix.0.borrow_mut().pages.push(json!({"chunk": page}));
    limited(&mut t, None, &evs[1..]);
    assert_eq!(t.prompts(), words(0, 3));
}

#[test]
fn gap_stops_at_what_the_bot_already_handled() {
    let mut t = idle();
    let mut seen = text_ev("$seen", "seen", &json!({}));
    seen["origin_server_ts"] = json!(t.ts());
    let mut before = text_ev("$before", "before", &json!({}));
    before["sender"] = json!(OWNER);
    before["origin_server_ts"] = json!(t.ts() - 1000);
    t.event_in(None, seen.clone());
    t.advance(1.0);
    let evs = texts(&t, 3);
    seen["sender"] = json!(OWNER);
    let page = json!({"chunk": [evs[1], evs[0], seen, before], "end": "p1"});
    t.matrix.0.borrow_mut().pages.push(page);
    limited(&mut t, None, &evs[2..]);
    assert_eq!(t.prompts(), ["seen", "m0", "m1", "m2"]);
    assert_eq!(reads(&t).len(), 1);
}

#[test]
fn gap_of_a_batch_that_failed_to_save_comes_again_whole() {
    let mut t = idle();
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    std::fs::create_dir(&tmp).expect("mkdir");
    let evs = texts(&t, 12);
    t.queue(
        json!({"next_batch": "n6", "rooms": {"join": {t.room.clone(): {"timeline":
        {"events": evs[9..], "limited": true, "prev_batch": "p0"}}}}}),
    );
    t.matrix
        .0
        .borrow_mut()
        .pages
        .push(json!({"chunk": evs[..9].iter().rev().collect::<Vec<_>>()}));
    assert!(t.bot.sync().is_err());
    assert!(t.prompts().is_empty(), "{:?}", t.prompts());
    std::fs::remove_dir(&tmp).expect("rmdir");
    burst(&mut t, None, &evs, 3, 100);
    assert_eq!(t.prompts(), words(0, 12));
}

#[test]
fn empty_page_that_has_an_end_is_read_past() {
    let mut t = idle();
    let evs = texts(&t, 12);
    let older: Vec<Value> = evs[..9].iter().rev().cloned().collect();
    t.matrix
        .0
        .borrow_mut()
        .pages
        .extend([json!({"chunk": [], "end": "p1"}), json!({"chunk": older})]);
    limited(&mut t, None, &evs[9..]);
    assert_eq!(t.prompts(), words(0, 12));
    assert_eq!(reads(&t).len(), 2);
    assert!(!t.main().contains(&LOST.to_owned()), "{:?}", t.main());
}

#[test]
fn late_event_of_the_owner_in_a_gap_is_not_taken_as_handled() {
    let mut t = idle();
    let mut seen = text_ev("$seen", "seen", &json!({}));
    seen["origin_server_ts"] = json!(t.ts());
    t.event_in(None, seen.clone());
    t.advance(2.0);
    let mut late = text_ev("$late", "late", &json!({}));
    late["sender"] = json!(OWNER);
    late["origin_server_ts"] = json!(t.ts() - 3000);
    seen["sender"] = json!(OWNER);
    let evs = texts(&t, 2);
    let page = json!({"chunk": [late, seen], "end": "p1"});
    t.matrix.0.borrow_mut().pages.push(page);
    limited(&mut t, None, &evs);
    assert_eq!(t.prompts(), ["seen", "late", "m0", "m1"]);
    assert_eq!(reads(&t).len(), 1);
}

#[test]
fn gap_of_a_chat_the_bot_left_is_not_said() {
    let mut t = idle();
    t.matrix.0.borrow_mut().refuse.push("/messages".into());
    let room = t.room.clone();
    let stranger = json!({"type": "m.room.member", "sender": "@x:evil", "state_key": "@x:evil",
        "content": {"membership": "join"}, "origin_server_ts": t.ts()});
    t.queue(
        json!({"next_batch": "n6", "rooms": {"join": {room: {"timeline":
        {"events": [stranger], "limited": true, "prev_batch": "p0"}}}}}),
    );
    t.sync();
    assert!(t.bot.state().control.is_none());
    assert!(!t.matrix.sent().contains(&LOST.to_owned()));
    assert!(
        !t.log_lines().iter().any(|l| l.starts_with("error: notice")),
        "{:?}",
        t.log_lines()
    );
}
