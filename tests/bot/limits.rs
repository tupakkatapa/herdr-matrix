//! Sizes, ages, failures and the journal.

use crate::fakes::{OWNER, T, c, fruit, last_msgtype, ms, msg, react};
use herdr_matrix::bot::To;
use herdr_matrix::bot::{PENDING_TTL, SENT_MAX};
use herdr_matrix::render::EVENT_MAX;
use herdr_matrix::render::{chunks, size};
use serde_json::{Value, json};

fn assert_fits(t: &T) {
    for (body, html) in t
        .matrix
        .sent()
        .iter()
        .zip(t.matrix.sent_key("formatted_body", None))
    {
        assert!(body.len() + html.len() <= EVENT_MAX);
    }
}

#[test]
fn events_stay_under_the_size_limit() {
    let mut t = T::new();
    t.say(&"ä".repeat(24000), To::default());
    t.say(&"\"".repeat(20000), To::default());
    t.say(&"x".repeat(70000), To::default());
    assert_fits(&t);
    assert_eq!(
        t.new_msgs().concat(),
        "ä".repeat(24000) + &"\"".repeat(20000) + &"x".repeat(70000)
    );
}

#[test]
fn long_screen_is_split() {
    let mut t = T::new();
    let screen = (0..8000)
        .map(|i| format!("<line {i}>"))
        .collect::<Vec<_>>()
        .join("\n");
    t.say(
        "head",
        To {
            pre: Some(&screen),
            ..To::default()
        },
    );
    assert_fits(&t);
    assert!(t.new_msgs().len() > 1);
    assert!(t.new_msgs()[0].starts_with("head\n\n<line 0>"));
    assert_eq!(t.new_msgs().join("\n").matches("<line ").count(), 8000);
}

#[test]
fn long_code_block_fits_in_events() {
    let code = format!("```sh\n{}```", "echo hello world\n".repeat(4000));
    assert!(chunks(&code).iter().all(|p| size(p) <= EVENT_MAX));
}

#[test]
fn screen_is_capped() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.tell("!screen 5000");
    assert_eq!(t.herdr.did("read").last().expect("a read")[6], "200");
}

#[test]
fn sent_is_bounded() {
    let mut t = T::new();
    for i in 0..SENT_MAX + 5 {
        t.say(
            &format!("m{i}"),
            To {
                pane: Some("wA:p1"),
                ..To::default()
            },
        );
    }
    assert_eq!(t.bot.state().sent.len(), SENT_MAX);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(t.state_path()).expect("read")).expect("JSON");
    assert_eq!(saved["sent"].as_object().expect("sent").len(), SENT_MAX);
}

#[test]
fn old_messages_are_skipped() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let mut batch = msg(
        &t.room,
        "delete that branch",
        OWNER,
        ms(t.now() - 601.0),
        &json!({}),
    );
    let room = t.room.clone();
    let events = batch["rooms"]["join"][&room]["timeline"]["events"]
        .as_array_mut()
        .expect("events");
    let mut zero = events[0].clone();
    zero["origin_server_ts"] = json!(0);
    let mut fresh = events[0].clone();
    fresh["content"] = json!({"msgtype": "m.text", "body": "fresh"});
    fresh["origin_server_ts"] = json!(ms(t.now() - 599.0));
    events.push(zero);
    events.push(fresh);
    t.queue(batch);
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "fresh"])]
    );
    assert_eq!(t.new_msgs().len(), 1);
    assert!(t.new_msgs()[0].contains("Skipped 2 messages"));
}

#[test]
fn old_reaction_is_skipped() {
    let mut t = T::new();
    t.working_then("blocked", "wA:p1");
    let choice = t.matrix.last_id();
    t.advance(601.0);
    t.queue(react(
        &t.room,
        &choice,
        "\u{1F44D}",
        OWNER,
        ms(t.now() - 601.0),
    ));
    t.sync();
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn failed_reply_does_not_drop_the_batch() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let mut batch = msg(&t.room, "first", OWNER, 1_000_000, &json!({}));
    let room = t.room.clone();
    let events = batch["rooms"]["join"][&room]["timeline"]["events"]
        .as_array_mut()
        .expect("events");
    let mut second = events[0].clone();
    second["content"] = json!({"msgtype": "m.text", "body": "second"});
    events.push(second);
    t.queue(batch);
    t.herdr.0.borrow_mut().fail = 1;
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "second"])]
    );
    assert!(t.new_msgs().join("\n").contains("Could not"));
}

#[test]
fn instant_sync_does_not_spin_herdr() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.herdr.0.borrow_mut().calls.clear();
    for _ in 0..10 {
        t.bot.tick().expect("tick");
    }
    assert_eq!(t.herdr.did("list").len(), 1);
    t.advance(3.0);
    t.bot.tick().expect("tick");
    assert_eq!(t.herdr.did("list").len(), 2);
}

#[test]
fn unexpected_error_is_named_and_logged() {
    let mut t = T::new();
    t.herdr.0.borrow_mut().list_out = Some(json!({"result": {}}).to_string());
    t.clear_log();
    t.tell("!agents");
    assert_eq!(
        t.new_msgs(),
        ["Could not run !agents: unexpected data: no agents. \
          This is a bug; the journal has the details."]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(t.log_lines(), ["error: unexpected data: no agents"]);
}

#[test]
fn journal_records_every_command() {
    let mut t = T::new();
    t.clear_log();
    t.set("wA:p1", "idle");
    for word in [
        "!help", "!list", "!away", "!here", "!leave", "!last", "!nope",
    ] {
        t.tell(word);
    }
    assert_eq!(
        t.log_lines(),
        ["!help", "!list", "!away", "!here", "!leave", "wA:p1 !last"]
    );
}

#[test]
fn journal_never_holds_what_the_owner_wrote() {
    let mut t = T::new();
    t.clear_log();
    t.prompted("secret plan");
    t.tell("!screen 3");
    t.said("wA:p1", &[], Some(fruit()));
    t.set("wA:p1", "blocked");
    t.poll();
    t.tell("secret answer");
    let id = t.matrix.last_id();
    t.react(&id, "\u{1F44D}");
    t.set("wA:p1", "idle");
    t.speak("secret voice");
    let lines = t.log_lines();
    assert_eq!(
        lines,
        [
            "wA:p1 prompt 11",
            "wA:p1 !screen",
            "wA:p1 answer 13",
            "wA:p1 voice 12"
        ]
    );
    assert!(!lines.iter().any(|l| l.contains("secret")));
}

#[test]
fn journal_records_a_reaction() {
    let mut t = T::new();
    t.clear_log();
    let id = t.permission("wA:p1");
    t.react(&id, "\u{1F44D}");
    assert_eq!(t.log_lines(), ["wA:p1 reaction 1"]);
}

#[test]
fn failed_post_keeps_the_message() {
    let mut t = T::new();
    t.prompted("Hello");
    t.set("wA:p1", "working");
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "one")], None);
    t.poll();
    t.said(
        "wA:p1",
        &[("u1", "old answer"), ("u2", "one"), ("u3", "two")],
        None,
    );
    t.matrix.0.borrow_mut().fail_send = 1;
    t.poll();
    assert!(t.log_lines().iter().any(|l| l.contains("send failed")));
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["one", "two"]);
}

#[test]
fn failed_last_post_keeps_the_answer() {
    let mut t = T::new();
    t.prompted("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "final")], None);
    t.set("wA:p1", "idle");
    t.matrix.0.borrow_mut().fail_send = 1;
    t.poll();
    assert!(t.log_lines().iter().any(|l| l.contains("send failed")));
    t.poll();
    assert_eq!(t.new_msgs(), ["final"]);
}

#[test]
fn failed_post_of_a_choice_keeps_the_turn() {
    let mut t = T::new();
    t.prompted("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.set("wA:p1", "blocked");
    t.matrix.0.borrow_mut().fail_send = 1;
    t.poll();
    assert!(t.log_lines().iter().any(|l| l.contains("send failed")));
    t.poll();
    assert_eq!(t.new_msgs().len(), 1);
    assert!(t.new_msgs()[0].contains("Waits on a choice"));
}

#[test]
fn failed_post_does_not_lose_the_away_sweep() {
    let mut t = T::new();
    t.set("wA:p1", "working");
    t.set("wB:p1", "working");
    t.poll();
    t.set("wA:p1", "blocked");
    t.set("wB:p1", "blocked");
    t.poll();
    t.go_away();
    t.matrix.0.borrow_mut().fail_send = 1;
    t.poll();
    assert!(t.log_lines().iter().any(|l| l.contains("send failed")));
    t.poll();
    assert_eq!(t.new_msgs().len(), 2);
}

/// A turn of wA:p1 whose newest message the bot holds back.
fn holding(t: &mut T) {
    t.prompted("Hello");
    t.set("wA:p1", "working");
    t.poll();
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "Looking.")], None);
    t.poll();
    assert!(t.new_msgs().is_empty());
}

#[test]
fn pane_missing_for_one_poll_keeps_its_message_held() {
    let mut t = T::new();
    holding(&mut t);
    t.herdr.remove("wA:p1");
    t.poll();
    t.set("wA:p1", "idle");
    t.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["Looking."]);
    assert_eq!(t.matrix.sent_key("msgtype", None)[t.start..], ["m.text"]);
}

#[test]
fn held_message_of_a_gone_pane_is_posted_after_a_failed_send() {
    let mut t = T::new();
    holding(&mut t);
    t.matrix.0.borrow_mut().fail_send = 1;
    t.gone("wA:p1");
    t.gone("wA:p1");
    let msgs = t.new_msgs();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].ends_with("Looking."), "{msgs:?}");
}

#[test]
fn held_message_of_a_pane_gone_during_a_restart_is_posted() {
    let mut t = T::new();
    holding(&mut t);
    t.herdr.remove("wA:p1");
    t.bot = t.make();
    t.gone("wA:p1");
    let msgs = t.new_msgs();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].ends_with("Looking."), "{msgs:?}");
}

#[test]
fn turn_of_a_pane_that_is_gone_is_dropped() {
    let mut t = T::new();
    t.prompted("Hello");
    t.herdr.remove("wA:p1");
    t.poll();
    assert!(t.bot.state().pending.contains_key("wA:p1"));
    t.advance(PENDING_TTL.as_secs_f64());
    t.poll();
    assert!(!t.bot.state().pending.contains_key("wA:p1"));
    t.set("wA:p1", "working");
    t.poll();
    t.said(
        "wA:p1",
        &[("u1", "old answer"), ("u2", "someone else")],
        None,
    );
    t.set("wA:p1", "idle");
    t.poll();
    assert!(t.new_msgs().is_empty());
}

#[test]
fn failed_read_receipt_is_not_a_failure() {
    let mut t = T::new();
    t.matrix.0.borrow_mut().refuse.push("/receipt/".into());
    t.prompted("Hello");
    assert_eq!(t.herdr.did("prompt").len(), 1);
    assert!(t.new_msgs().is_empty());
}

#[test]
fn prompt_without_an_answer_expires() {
    let mut t = T::new();
    t.prompted("Hello");
    t.poll();
    t.advance(599.0);
    t.poll();
    assert!(t.bot.state().pending.contains_key("wA:p1"));
    t.advance(1.0);
    t.poll();
    assert!(!t.bot.state().pending.contains_key("wA:p1"));
    t.set("wA:p1", "working");
    t.poll();
    t.said(
        "wA:p1",
        &[("u1", "old answer"), ("u2", "at the desk")],
        None,
    );
    t.set("wA:p1", "idle");
    t.poll();
    assert!(t.new_msgs().is_empty());
    assert!(t.matrix.typing().is_empty());
}

#[test]
fn working_agent_does_not_expire() {
    let mut t = T::new();
    t.prompted("Hello");
    t.set("wA:p1", "working");
    for _ in 0..3 {
        t.advance(400.0);
        t.poll();
    }
    t.said("wA:p1", &[("u1", "old answer"), ("u2", "Finally.")], None);
    t.set("wA:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs(), ["Finally."]);
}

#[test]
fn new_agent_ends_its_turn_when_ready() {
    let mut t = T::new();
    std::fs::create_dir_all(t.dir.path().join("ws/a/beta")).expect("mkdir");
    t.tell("!new beta");
    t.poll();
    t.set("wN:p1", "unknown");
    t.poll();
    assert!(t.bot.state().pending.contains_key("wN:p1"));
    t.set("wN:p1", "idle");
    t.poll();
    assert!(!t.bot.state().pending.contains_key("wN:p1"));
    t.set("wN:p1", "working");
    t.poll();
    t.said("wN:p1", &[("u1", "at the desk")], None);
    t.set("wN:p1", "idle");
    t.poll();
    assert_eq!(t.new_msgs().len(), 2);
    assert_eq!(t.new_msgs()[1], "repo-wN is ready.");
    assert!(t.matrix.typing().is_empty());
}

#[test]
fn failed_away_notice_is_posted_later() {
    let mut t = T::new();
    t.said("wA:p1", &[("u1", "Done.")], None);
    t.set("wA:p1", "working");
    t.poll();
    t.go_away();
    t.set("wA:p1", "idle");
    t.matrix.0.borrow_mut().fail_send = 1;
    let _ = t.bot.poll();
    t.poll();
    assert_eq!(t.new_msgs(), ["Done."]);
}

#[test]
fn failed_save_fetches_the_messages_again() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    std::fs::create_dir(&tmp).expect("mkdir");
    let batch = msg(&t.room, "hi", OWNER, ms(t.now()), &json!({}));
    t.queue(batch.clone());
    assert!(t.bot.sync().is_err());
    assert_eq!(t.bot.state().since.as_deref(), Some("n"));
    assert!(t.herdr.did("prompt").is_empty());
    std::fs::remove_dir(&tmp).expect("rmdir");
    t.queue(batch);
    t.sync();
    let syncs: Vec<_> = t
        .matrix
        .calls()
        .into_iter()
        .filter(|c| c.1 == "/sync")
        .collect();
    let since = |c: &(String, String, Option<Value>, Vec<(String, String)>)| {
        c.3.iter()
            .find(|(k, _)| k == "since")
            .map(|(_, v)| v.clone())
    };
    assert_eq!(since(&syncs[syncs.len() - 1]).as_deref(), Some("n"));
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "hi"])]
    );
}

fn two_prompts(t: &T) -> Value {
    let mut batch = msg(&t.room, "first", OWNER, ms(t.now()), &json!({}));
    let room = t.room.clone();
    let events = batch["rooms"]["join"][&room]["timeline"]["events"]
        .as_array_mut()
        .expect("events");
    let mut second = events[0].clone();
    second["content"] = json!({"msgtype": "m.text", "body": "second"});
    events.push(second);
    batch
}

#[test]
fn failed_notice_does_not_drop_the_batch() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.queue(two_prompts(&t));
    t.herdr.0.borrow_mut().fail = 1;
    t.matrix.0.borrow_mut().fail_send = 1;
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "second"])]
    );
}

#[test]
fn failed_stale_notice_does_not_drop_the_batch() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let mut batch = two_prompts(&t);
    let room = t.room.clone();
    batch["rooms"]["join"][&room]["timeline"]["events"][0]["origin_server_ts"] =
        json!(ms(t.now() - 601.0));
    t.queue(batch);
    t.matrix.0.borrow_mut().fail_send = 1;
    t.sync();
    assert_eq!(
        t.herdr.did("prompt"),
        vec![c(&["agent", "prompt", "wA:p1", "second"])]
    );
}

#[test]
fn retried_message_keeps_its_transaction() {
    let mut t = T::new();
    t.matrix.0.borrow_mut().lose_reply = 1;
    assert!(t.bot.say("Hello.", To::default()).is_err());
    t.say("Hello.", To::default());
    t.say("Hello.", To::default());
    let puts: Vec<String> = t
        .matrix
        .calls()
        .into_iter()
        .filter(|c| c.1.contains("/send/"))
        .map(|c| c.1)
        .collect();
    let n = puts.len();
    assert_eq!(puts[n - 3], puts[n - 2]);
    assert_ne!(puts[n - 2], puts[n - 1]);
}

fn broken(t: &T, a: &str, b: &str) {
    t.herdr.0.borrow_mut().broken.insert((a.into(), b.into()));
}

#[test]
fn failed_key_of_a_reaction_is_said() {
    let mut t = T::new();
    let id = t.permission("wA:p1");
    broken(&t, "agent", "send-keys");
    t.react(&id, "\u{1F44D}");
    assert_eq!(
        t.last_msg(),
        "Could not answer repo-wA: send-keys failed. Is herdr running?"
    );
    assert!(t.bot.state().pending.is_empty());
    assert!(t.bot.state().asked.contains_key("wA:p1"));
}

#[test]
fn encrypted_file_is_refused() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.tell_with(
        "pic.png",
        &json!({"msgtype": "m.image", "file": {"url": "mxc://x/enc"}}),
    );
    assert_eq!(
        t.new_msgs(),
        ["Could not take the file: the file is encrypted, and I cannot read encrypted chats"]
    );
    assert!(t.herdr.did("prompt").is_empty());
}

#[test]
fn unattached_command_lists_the_agents() {
    let mut t = T::new();
    t.set("wA:p1", "working");
    t.set("wB:p1", "working");
    t.tell("!stop");
    assert!(
        t.last_msg()
            .starts_with("No agent is attached. !attach one first:")
    );
    assert!(t.herdr.did("send-keys").is_empty());
}

#[test]
fn failed_exit_is_said() {
    let mut t = T::new();
    t.prompted("Hello");
    broken(&t, "pane", "close");
    t.tell("!exit");
    t.tell("!exit now");
    assert_eq!(
        t.last_msg(),
        "Could not close repo-wA: close failed. Is herdr running?"
    );
    assert!(t.bot.state().pending.contains_key("wA:p1"));
}

#[test]
fn screen_defaults_to_twenty_lines() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.tell("!screen");
    assert_eq!(t.herdr.did("read").last().expect("a read")[6], "20");
}

#[test]
fn failed_new_agent_is_said_quietly() {
    let mut t = T::new();
    std::fs::create_dir_all(t.dir.path().join("ws/a/beta")).expect("mkdir");
    broken(&t, "workspace", "create");
    t.tell("!new beta");
    assert_eq!(
        t.new_msgs(),
        ["Could not run !new: herdr: create failed. Is herdr running?"]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert_eq!(t.bot.state().attached, None);
}

#[test]
fn screen_shows_at_least_one_line() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.tell("!screen 0");
    assert_eq!(t.herdr.did("read").last().expect("a read")[6], "1");
}

#[test]
fn equal_parts_get_their_own_transactions() {
    let mut t = T::new();
    let part = "a".repeat(9000);
    t.say(&format!("{part}\n\n{part}"), To::default());
    let puts: Vec<String> = t
        .matrix
        .calls()
        .into_iter()
        .filter(|c| c.0 == "PUT" && c.1.contains("/send/"))
        .map(|c| c.1)
        .collect();
    let n = puts.len();
    assert_ne!(puts[n - 2], puts[n - 1]);
}

#[test]
fn clock_step_back_does_not_stall_the_poll() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.bot.tick().expect("tick");
    t.advance(-600.0);
    let lists = t.herdr.did("list").len();
    t.advance(3.0);
    t.bot.tick().expect("tick");
    assert_eq!(t.herdr.did("list").len(), lists + 1);
}

#[test]
fn herdr_failure_backs_off_the_poll_alone() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.herdr.0.borrow_mut().fail = 1000;
    t.clear_log();
    for _ in 0..40 {
        t.advance(0.5);
        t.bot.tick().expect("tick");
    }
    assert_eq!(
        t.log_lines(),
        ["error: poll: herdr: agent list: herdr is down"],
        "{:?}",
        t.log_lines()
    );
    let lists = t.herdr.did("list").len();
    assert!(lists < 6, "{lists} lists in 20 s");
    t.tell("!agents");
    assert!(t.last_msg().contains("Could not"));
    t.herdr.0.borrow_mut().fail = 0;
    t.advance(60.0);
    t.bot.tick().expect("tick");
    assert_eq!(
        t.log_lines().last().map(String::as_str),
        Some("poll: ok again")
    );
}

#[test]
fn herdr_failure_backs_off_the_poll_during_a_turn() {
    let mut t = T::new();
    t.prompted("Hello");
    t.herdr.0.borrow_mut().fail = 1000;
    t.herdr.0.borrow_mut().calls.clear();
    for _ in 0..40 {
        t.advance(0.5);
        t.bot.tick().expect("tick");
    }
    let lists = t.herdr.did("list").len();
    assert!(lists < 6, "{lists} lists in 20 s");
}

#[test]
fn failed_save_after_a_delivered_prompt_is_logged_alone() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    let blocked = tmp.clone();
    t.herdr.0.borrow_mut().hook = Some(Box::new(move |args| {
        if args[1] == "prompt" {
            std::fs::create_dir(&blocked).expect("mkdir");
        }
    }));
    t.tell("hi");
    std::fs::remove_dir(&tmp).expect("rmdir");
    assert_eq!(t.herdr.did("prompt").len(), 1);
    assert!(t.new_msgs().is_empty(), "{:?}", t.new_msgs());
    assert!(
        t.log_lines().iter().any(|l| l.starts_with("error: ")),
        "{:?}",
        t.log_lines()
    );
}

#[test]
fn start_is_logged() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    t.spawn("wA:p1", "repo-wA");
    t.tell("!attach repo-wA");
    t.tell("!afk");
    t.clear_log();
    t.bot = t.make();
    t.bot.log_start();
    assert_eq!(
        t.log_lines(),
        ["started: contacts 1, attached wA:p1, away on"]
    );
}

#[test]
fn failed_nick_does_not_fail_exit_or_new() {
    let mut t = T::new();
    t.bot.deps_mut().name = Some("Claude".into());
    std::fs::create_dir_all(t.dir.path().join("ws/beta")).expect("mkdir");
    t.set("wA:p1", "idle");
    t.tell("!attach repo-wA");
    t.matrix
        .0
        .borrow_mut()
        .refuse
        .push("/state/m.room.member/".into());
    t.tell("!exit");
    t.tell("!exit now");
    assert_eq!(t.last_msg(), "Quit repo-wA and closed its pane.");
    assert_eq!(t.bot.state().attached, None);
    t.tell("!new beta");
    assert!(
        t.last_msg().starts_with("Started Claude Code as beta in "),
        "{}",
        t.last_msg()
    );
    assert_eq!(t.bot.state().attached.as_deref(), Some("wN:p1"));
}

#[test]
fn delivered_messages_and_owner_reactions_are_bounded() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let evs: Vec<Value> = (0..=SENT_MAX)
        .map(|i| crate::fakes::text_ev(&format!("$m{i}"), &format!("m{i}"), &json!({})))
        .collect();
    t.events_in(None, evs);
    let state = t.bot.state();
    assert_eq!(state.delivered.len(), SENT_MAX);
    assert_eq!(state.delivered_rooms.len(), SENT_MAX);
    let answer = t
        .bot
        .say("All tests pass.", To::default().pane("wA:p1"))
        .expect("say")
        .expect("an id");
    let hearts: Vec<Value> = (0..=SENT_MAX)
        .map(|i| crate::fakes::reaction_ev(&format!("$r{i}"), &answer, "\u{2764}\u{fe0f}"))
        .collect();
    t.events_in(None, hearts);
    let prompts = t.prompts().len();
    t.event_in(None, crate::fakes::redaction_ev("$r0"));
    assert_eq!(t.prompts().len(), prompts);
    t.event_in(None, crate::fakes::redaction_ev(&format!("$r{SENT_MAX}")));
    assert_eq!(t.prompts().len(), prompts + 1);
}
