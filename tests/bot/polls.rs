//! The polls of the agents: a single choice in the agent's chat that the
//! owner's first vote answers and ends.

use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use crate::fakes::{BOT, T};
use herdr_matrix::bot::{AgentSettings, Sandbox};
use herdr_matrix::inbox::{PollEntry, queue_poll};
use herdr_matrix::matrix::quote;
use serde_json::{Value, json};

const START: &str = "org.matrix.msc3381.poll.start";
const END: &str = "org.matrix.msc3381.poll.end";

/// Queues in `dir` what `herdr-matrix poll` queues in `pane`.
fn queue(t: &T, dir: &Path, pane: &str, question: &str, options: &[&str]) {
    let entry = PollEntry {
        pane: pane.into(),
        question: question.into(),
        options: options.iter().map(|o| (*o).to_owned()).collect(),
        at: t.now(),
    };
    queue_poll(dir, &entry).expect("queued");
}

/// The agent in `wA:p1` asks which of two, and the bot takes it.
fn ask(t: &mut T) {
    queue(t, &t.polls(), "wA:p1", "Which one?", &["Red", "Blue"]);
    t.bot.local().expect("local");
}

/// The events of the type `kind` the bot sent in `room`, each as who sent
/// it and its content.
fn sent(t: &T, room: &str, kind: &str) -> Vec<(String, Value)> {
    let path = format!("/rooms/{}/send/{kind}/", quote(room));
    t.matrix
        .calls()
        .into_iter()
        .filter(|c| c.0 == "PUT" && c.1.starts_with(&path))
        .map(|c| {
            let who = c.3.iter().find(|(k, _)| k == "user_id");
            let who = who.map_or(BOT.to_owned(), |(_, v)| v.clone());
            (who, c.2.expect("a body"))
        })
        .collect()
}

fn idle(t: &mut T) {
    t.set("wA:p1", "idle");
    t.poll();
}

fn poll_event(t: &T) -> String {
    t.bot.state().polls[0].event.clone()
}

/// A vote of `sender` in the poll `poll` for the answer `id`, in the
/// unstable form that Element X sends.
fn vote(id: &str, poll: &str, answer: &str, sender: &str) -> Value {
    json!({"type": "org.matrix.msc3381.poll.response", "event_id": id, "sender": sender,
        "content": {"m.relates_to": {"rel_type": "m.reference", "event_id": poll},
            "org.matrix.msc3381.poll.response": {"answers": [answer]}}})
}

fn owner_vote(id: &str, poll: &str, answer: &str) -> Value {
    vote(id, poll, answer, crate::fakes::OWNER)
}

#[test]
fn poll_posts_both_forms_and_a_text_with_numbered_options() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let posted = sent(&t, &t.room, START);
    assert_eq!(posted.len(), 1);
    let (who, content) = &posted[0];
    assert_eq!(who, BOT);
    let text = "repo-wA: Which one?\n1. Red\n2. Blue";
    assert_eq!(
        content,
        &json!({
            START: {
                "kind": "org.matrix.msc3381.poll.disclosed",
                "max_selections": 1,
                "question": {"org.matrix.msc1767.text": "repo-wA: Which one?"},
                "answers": [
                    {"id": "1", "org.matrix.msc1767.text": "Red"},
                    {"id": "2", "org.matrix.msc1767.text": "Blue"},
                ],
            },
            "m.poll": {
                "kind": "m.disclosed",
                "max_selections": 1,
                "question": {"m.text": [{"body": "repo-wA: Which one?"}]},
                "answers": [
                    {"m.id": "1", "m.text": [{"body": "Red"}]},
                    {"m.id": "2", "m.text": [{"body": "Blue"}]},
                ],
            },
            "org.matrix.msc1767.text": text,
            "m.text": [{"mimetype": "text/plain", "body": text}],
            "body": text,
        })
    );
    let post = &t.bot.state().polls[0];
    assert_eq!(post.event, t.matrix.last_id());
    assert_eq!(post.question, "Which one?");
    assert_eq!(post.options, ["Red", "Blue"]);
    assert_eq!(post.owner, "wA:p1");
    assert!(t.log_lines().iter().any(|l| l == "wA:p1 poll posted"));
    assert_eq!(fs::read_dir(t.polls()).expect("list").count(), 0);
}

#[test]
fn owner_vote_goes_to_the_agent_and_ends_the_poll() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.event_in(None, owner_vote("$v1", &poll, "2"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Blue"]);
    assert_eq!(
        t.herdr.raw_prompts(),
        ["[Matrix]\nPoll \"Which one?\": Blue"]
    );
    assert!(t.bot.state().polls.is_empty());
    let text = "The poll is closed. Answer: Blue";
    assert_eq!(
        sent(&t, &t.room, END),
        [(
            BOT.to_owned(),
            json!({"m.relates_to": {"rel_type": "m.reference", "event_id": poll},
                END: {}, "org.matrix.msc1767.text": text,
                "m.text": [{"body": text}], "body": text})
        )]
    );
}

#[test]
fn stable_vote_counts_too() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.event_in(
        None,
        json!({"type": "m.poll.response", "event_id": "$v1",
            "content": {"m.relates_to": {"rel_type": "m.reference", "event_id": poll},
                "m.selections": ["1"]}}),
    );
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Red"]);
}

#[test]
fn vote_of_anyone_else_is_ignored() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.event_in(None, vote("$v1", &poll, "1", "@mallory:example.org"));
    assert!(t.prompts().is_empty());
    assert_eq!(t.bot.state().polls.len(), 1);
    assert!(sent(&t, &t.room, END).is_empty());
}

#[test]
fn vote_after_the_end_is_ignored() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    t.event_in(None, owner_vote("$v2", &poll, "2"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Red"]);
    assert_eq!(sent(&t, &t.room, END).len(), 1);
}

#[test]
fn vote_with_no_option_of_the_poll_does_nothing() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    for answer in ["0", "3", "x"] {
        t.event_in(None, owner_vote(&format!("$v{answer}"), &poll, answer));
    }
    t.event_in(None, owner_vote("$v9", "$other", "1"));
    assert!(t.prompts().is_empty());
    assert_eq!(t.bot.state().polls.len(), 1);
}

#[test]
fn poll_survives_a_restart() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.bot = t.make();
    idle(&mut t);
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Red"]);
}

#[test]
fn poll_in_an_own_chat_is_of_its_user_and_names_no_agent() {
    let mut t = T::new();
    idle(&mut t);
    let chat = t.spawn("wA:p1", "repo-wA");
    ask(&mut t);
    let posted = sent(&t, &chat.room, START);
    assert_eq!(posted[0].0, chat.user);
    assert_eq!(posted[0].1["body"], "Which one?\n1. Red\n2. Blue");
    let poll = poll_event(&t);
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert!(t.prompts().is_empty());
    t.event_in(Some(&chat), owner_vote("$v2", &poll, "1"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Red"]);
    assert_eq!(sent(&t, &chat.room, END)[0].0, chat.user);
}

#[test]
fn vote_for_an_agent_that_is_gone_keeps_the_poll_and_says_so() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.herdr.remove("wA:p1");
    t.poll();
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert!(t.prompts().is_empty());
    assert_eq!(
        t.last_msg(),
        "repo-wA is not running; your vote was not sent. Vote again when it runs."
    );
    assert!(sent(&t, &t.room, END).is_empty());
    assert_eq!(t.bot.state().polls[0].voted, None);
}

/// Agents idle in their panes, each in its folder.
fn agents(t: &mut T, panes: &[(&str, &str)]) {
    for (pane, cwd) in panes {
        t.herdr
            .0
            .borrow_mut()
            .cwd
            .insert((*pane).into(), (*cwd).into());
        t.set(pane, "idle");
    }
    t.poll();
}

#[test]
fn vote_goes_to_the_agent_in_the_pane_of_the_poll_in_a_shared_folder() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a"), ("wB:p1", "/w/a")]);
    queue(&t, &t.polls(), "wB:p1", "Which one?", &["Red", "Blue"]);
    t.bot.local().expect("local");
    assert_eq!(t.bot.state().polls[0].pane, "wB:p1");
    let poll = poll_event(&t);
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    let prompted: Vec<String> = t
        .herdr
        .did("prompt")
        .into_iter()
        .map(|c| c[2].clone())
        .collect();
    assert_eq!(prompted, ["wB:p1"]);
}

#[test]
fn vote_of_a_pane_that_is_gone_goes_to_the_one_agent_of_its_folder_only() {
    let mut t = T::new();
    agents(&mut t, &[("wA:p1", "/w/a"), ("wB:p1", "/w/b")]);
    queue(&t, &t.polls(), "wB:p1", "Which one?", &["Red", "Blue"]);
    t.bot.local().expect("local");
    let poll = poll_event(&t);
    t.herdr.remove("wB:p1");
    agents(&mut t, &[("wB:p2", "/w/b"), ("wB:p3", "/w/b")]);
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert!(t.prompts().is_empty());
    assert_eq!(
        t.last_msg(),
        "2 agents could take your vote in the poll of repo-wB; it was not sent."
    );
    assert_eq!(t.bot.state().polls.len(), 1);
    t.herdr.remove("wB:p3");
    t.poll();
    t.event_in(None, owner_vote("$v2", &poll, "2"));
    let prompted: Vec<String> = t
        .herdr
        .did("prompt")
        .into_iter()
        .map(|c| c[2].clone())
        .collect();
    assert_eq!(prompted, ["wB:p2"]);
}

#[test]
fn poll_open_for_seven_days_is_closed() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.advance(7.0 * 86400.0 - 10.0);
    t.poll();
    assert_eq!(t.bot.state().polls.len(), 1);
    t.advance(20.0);
    t.poll();
    assert!(t.bot.state().polls.is_empty());
    let ended = sent(&t, &t.room, END);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].1["m.relates_to"]["event_id"], poll.as_str());
    assert_eq!(ended[0].1["body"], "The poll is closed.");
}

#[test]
fn poll_outside_the_limits_is_dropped() {
    let mut t = T::new();
    idle(&mut t);
    let long = "x".repeat(101);
    let longer = "q".repeat(301);
    for (question, options) in [
        ("One?", vec!["Only"]),
        ("Many?", vec!["1", "2", "3", "4", "5", "6", "7"]),
        ("Same?", vec!["Red", "red"]),
        ("Empty?", vec!["Red", " \t"]),
        ("Long?", vec!["Red", long.as_str()]),
        (longer.as_str(), vec!["Red", "Blue"]),
        ("[Matrix] mine?", vec!["Red", "Blue"]),
    ] {
        queue(&t, &t.polls(), "wA:p1", question, &options);
    }
    t.bot.local().expect("local");
    t.bot.local().expect("local");
    assert!(t.bot.state().polls.is_empty());
    let errors: Vec<String> = t
        .log_lines()
        .into_iter()
        .filter(|l| l.starts_with("error: wA:p1 poll: "))
        .collect();
    assert_eq!(errors.len(), 7, "{errors:?}");
    queue(
        &t,
        &t.polls(),
        "wA:p1",
        "Six?",
        &["1", "2", "3", "4", "5", "a\n  b"],
    );
    t.bot.local().expect("local");
    assert_eq!(t.bot.state().polls[0].options[5], "a b");
}

/// The confined agent `nora` in `/w/a`, with its own queue of polls when
/// `granted`.
fn confine(t: &mut T, granted: bool) -> PathBuf {
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    let own = t.polls().join("nora");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&own)
        .expect("mkdir");
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a/".into(),
        sandbox: Some(Sandbox {
            id: "nora".into(),
            state: t.dir.path().join("state/nora/claude"),
            uploads: t.uploads().join("nora"),
            files: t.files().join("agents/nora"),
            reactions: None,
            events: None,
            wakes: None,
            status: None,
            poll: granted.then(|| own.clone()),
        }),
        ..AgentSettings::default()
    }];
    own
}

#[test]
fn confined_agent_posts_the_poll_of_the_agent_of_its_queue() {
    let mut t = T::new();
    let own = confine(&mut t, true);
    idle(&mut t);
    t.set("wB:p1", "idle");
    t.poll();
    queue(&t, &own, "wB:p1", "Confined?", &["Yes", "No"]);
    t.bot.local().expect("local");
    let post = &t.bot.state().polls[0];
    assert_eq!(post.owner, "nora");
    assert_eq!(post.name, "repo-wA");
    queue(&t, &t.polls(), "wA:p1", "Shared?", &["Yes", "No"]);
    t.bot.local().expect("local");
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "poll for \"wA:p1\" dropped: polls are off for this agent")
    );
    assert_eq!(t.bot.state().polls.len(), 1);
    let poll = poll_event(&t);
    t.event_in(None, owner_vote("$v1", &poll, "2"));
    assert_eq!(t.prompts(), ["Poll \"Confined?\": No"]);
}

#[test]
fn confined_agent_without_the_grant_posts_none() {
    let mut t = T::new();
    confine(&mut t, false);
    idle(&mut t);
    queue(&t, &t.polls(), "wA:p1", "Shared?", &["Yes", "No"]);
    t.bot.local().expect("local");
    assert!(t.bot.state().polls.is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "poll for \"wA:p1\" dropped: polls are off for this agent")
    );
}

#[test]
fn agent_with_polls_off_posts_none() {
    let mut t = T::new();
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a".into(),
        poll: Some(false),
        ..AgentSettings::default()
    }];
    idle(&mut t);
    ask(&mut t);
    assert!(t.bot.state().polls.is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "poll for \"wA:p1\" dropped: polls are off for this agent")
    );
}

#[test]
fn vote_while_herdr_fails_keeps_the_poll_open_for_the_next_vote() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.herdr.0.borrow_mut().fail = 1;
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert!(t.prompts().is_empty());
    assert_eq!(t.bot.state().polls.len(), 1);
    assert!(sent(&t, &t.room, END).is_empty());
    t.event_in(None, owner_vote("$v2", &poll, "2"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Blue"]);
}

#[test]
fn vote_for_an_agent_that_waits_on_a_choice_ends_the_poll_once_it_reached_it() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.set("wA:p1", "blocked");
    t.poll();
    t.event_in(None, owner_vote("$v1", &poll, "2"));
    assert!(t.prompts().is_empty());
    assert_eq!(
        t.last_msg(),
        "repo-wA waits on a choice; your vote goes to it after that."
    );
    assert!(sent(&t, &t.room, END).is_empty());
    assert_eq!(t.bot.state().polls[0].voted.as_deref(), Some("Blue"));
    t.event_in(None, owner_vote("$v2", &poll, "1"));
    idle(&mut t);
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Blue"]);
    assert_eq!(
        sent(&t, &t.room, END)[0].1["body"],
        "The poll is closed. Answer: Blue"
    );
    assert!(t.bot.state().polls.is_empty());
}

#[test]
fn vote_that_herdr_fails_to_send_keeps_the_poll_open() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    let prompt = ("agent".to_owned(), "prompt".to_owned());
    t.herdr.0.borrow_mut().broken.insert(prompt.clone());
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert!(sent(&t, &t.room, END).is_empty());
    assert_eq!(t.bot.state().polls[0].voted, None);
    t.herdr.0.borrow_mut().broken.remove(&prompt);
    t.event_in(None, owner_vote("$v2", &poll, "2"));
    assert_eq!(
        t.prompts(),
        ["Poll \"Which one?\": Red", "Poll \"Which one?\": Blue"]
    );
    assert_eq!(sent(&t, &t.room, END).len(), 1);
}

const AGAIN: &str = "repo-wA did not get your vote. Vote again in the poll.";

#[test]
fn held_vote_that_goes_stale_opens_the_poll_again() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.set("wA:p1", "blocked");
    t.poll();
    t.event_in(None, owner_vote("$v1", &poll, "2"));
    t.advance(601.0);
    t.poll();
    assert_eq!(t.last_msg(), AGAIN);
    assert_eq!(t.bot.state().polls[0].voted, None);
    assert!(sent(&t, &t.room, END).is_empty());
}

#[test]
fn held_vote_lost_in_a_restart_opens_the_poll_again() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.set("wA:p1", "blocked");
    t.poll();
    t.event_in(None, owner_vote("$v1", &poll, "2"));
    t.bot = t.make();
    idle(&mut t);
    assert_eq!(t.last_msg(), AGAIN);
    assert_eq!(t.bot.state().polls[0].voted, None);
    t.event_in(None, owner_vote("$v2", &poll, "1"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Red"]);
}

#[test]
fn own_chat_that_ends_ends_its_polls_before_it_leaves() {
    let mut t = T::new();
    idle(&mut t);
    let chat = t.spawn("wA:p1", "repo-wA");
    ask(&mut t);
    let poll = poll_event(&t);
    t.tell_in(&chat, "!leave");
    let ended = sent(&t, &chat.room, END);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].0, chat.user);
    assert_eq!(ended[0].1["m.relates_to"]["event_id"], poll.as_str());
    assert!(t.bot.state().polls.is_empty());
    let calls = t.matrix.calls();
    let end = calls
        .iter()
        .position(|c| c.1.contains(&format!("/send/{END}/")));
    let left = calls.iter().position(|c| c.1.ends_with("/leave"));
    assert!(end < left, "{end:?} {left:?}");
}

#[test]
fn agent_has_5_open_polls_at_most() {
    let mut t = T::new();
    idle(&mut t);
    for i in 1..=6 {
        queue(
            &t,
            &t.polls(),
            "wA:p1",
            &format!("Poll {i}?"),
            &["Yes", "No"],
        );
        t.advance(0.1);
        t.bot.local().expect("local");
    }
    let polls = &t.bot.state().polls;
    assert_eq!(polls.len(), 5);
    assert_eq!(polls[4].question, "Poll 5?");
    assert_eq!(sent(&t, &t.room, START).len(), 5);
    assert!(sent(&t, &t.room, END).is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l == "error: wA:p1 poll: the agent has 5 open polls")
    );
}

#[test]
fn poll_whose_post_fails_for_a_while_is_tried_again_until_it_is_stale() {
    let mut t = T::new();
    idle(&mut t);
    t.matrix.0.borrow_mut().fail_send = 1;
    ask(&mut t);
    assert!(t.bot.state().polls.is_empty());
    assert_eq!(fs::read_dir(t.polls()).expect("list").count(), 1);
    t.bot.local().expect("local");
    assert_eq!(t.bot.state().polls.len(), 1);
    t.matrix.0.borrow_mut().fail_send = 1;
    queue(&t, &t.polls(), "wA:p1", "Later?", &["Yes", "No"]);
    t.advance(601.0);
    t.bot.local().expect("local");
    assert_eq!(t.bot.state().polls.len(), 1);
    assert_eq!(fs::read_dir(t.polls()).expect("list").count(), 0);
}

#[test]
fn end_that_fails_for_a_while_is_tried_again_at_the_next_poll() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.matrix.0.borrow_mut().fail_send = 1;
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    assert!(sent(&t, &t.room, END).is_empty());
    assert_eq!(t.bot.state().polls.len(), 1);
    t.event_in(None, owner_vote("$v2", &poll, "2"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Red"]);
    t.poll();
    assert_eq!(
        sent(&t, &t.room, END)[0].1["body"],
        "The poll is closed. Answer: Red"
    );
    assert!(t.bot.state().polls.is_empty());
}

#[test]
fn end_that_keeps_failing_is_dropped_once_it_is_stale() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.matrix.0.borrow_mut().fail_send = 1000;
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    t.poll();
    assert_eq!(t.bot.state().polls.len(), 1);
    t.advance(601.0);
    t.poll();
    assert!(t.bot.state().polls.is_empty());
    assert!(
        t.log_lines()
            .iter()
            .any(|l| l.starts_with(&format!("error: end of poll {poll}: ")))
    );
}

#[test]
fn closed_poll_stays_while_the_state_cannot_be_saved() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let mut tmp = t.state_path().into_os_string();
    tmp.push(".tmp");
    fs::create_dir(&tmp).expect("mkdir");
    t.advance(7.0 * 86400.0 + 1.0);
    t.poll();
    assert_eq!(t.bot.state().polls.len(), 1);
    fs::remove_dir(&tmp).expect("rmdir");
    t.poll();
    assert!(t.bot.state().polls.is_empty());
}

#[test]
fn redacted_vote_does_nothing() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    let mut gone = owner_vote("$v1", &poll, "1");
    gone["unsigned"] = json!({"redacted_because": {"type": "m.room.redaction"}});
    t.event_in(None, gone);
    assert!(t.prompts().is_empty());
    t.event_in(None, owner_vote("$v2", &poll, "2"));
    let before = t.matrix.calls().len();
    t.event_in(None, crate::fakes::redaction_ev("$v2"));
    assert_eq!(t.prompts(), ["Poll \"Which one?\": Blue"]);
    assert!(
        !t.matrix.calls()[before..]
            .iter()
            .any(|c| c.0 == "PUT" && c.1.contains("/send/")),
        "{:?}",
        &t.matrix.calls()[before..]
    );
}

#[test]
fn vote_counts_as_what_the_owner_last_did_in_the_chat() {
    let mut t = T::new();
    idle(&mut t);
    ask(&mut t);
    let poll = poll_event(&t);
    t.advance(30.0);
    t.event_in(None, owner_vote("$v1", &poll, "1"));
    let ts = (t.now() * 1000.0).round() / 1000.0;
    assert_eq!(t.bot.state().seen.rooms[&t.room].message, Some(ts));
}
