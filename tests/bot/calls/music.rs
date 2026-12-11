//! Audio files that the agents play in a call.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;
use std::rc::Rc;

use super::{
    Rtc, SERVICE, asks, calls_on, dir, element, fixture, hear, hear_long, heard, in_call, member,
    texts, voice,
};
use crate::fakes::{T, answers, c, fruit, last_msgtype, ready};
use herdr_matrix::Error;
use herdr_matrix::bot::{AgentSettings, MusicMade, Sandbox};
use herdr_matrix::inbox::{Upload, queue_upload};
use herdr_matrix::worker::Jobs;
use serde_json::json;

/// What the music thread got and made.
#[derive(Default)]
struct Making {
    /// The copy of each job, and what it held
    got: Vec<(PathBuf, Vec<u8>)>,
    done: Vec<(u64, MusicMade)>,
    /// While true, nothing it made is out yet
    hold: bool,
    /// While true, a job waits for the next look before it runs
    queued: bool,
    /// The jobs that wait, with their copies
    waiting: Vec<(u64, PathBuf)>,
    /// The jobs the bot dropped
    dropped: Vec<u64>,
    /// The length of what it makes, in ms; none for a file with no audio
    ms: Option<u64>,
}

/// The music thread as ffmpeg goes: it reads the copy, removes it, and
/// writes a wav beside it.
struct FakeMusic(Rc<RefCell<Making>>);

impl Making {
    fn run(&mut self, id: u64, copy: PathBuf) {
        let making = self;
        let data = fs::read(&copy).expect("a copy");
        fs::remove_file(&copy).expect("removed");
        let made = match making.ms {
            Some(ms) => {
                let wav = PathBuf::from(format!("{}.wav", copy.display()));
                fs::write(&wav, b"RIFF").expect("write");
                Ok((wav, ms))
            }
            None => Err(Error::Tool(format!(
                "ffmpeg: {}: Invalid data found when processing input",
                copy.display()
            ))),
        };
        making.got.push((copy, data));
        making.done.push((id, made));
    }
}

impl Jobs<PathBuf, MusicMade> for FakeMusic {
    fn start(&mut self, id: u64, copy: PathBuf) {
        let mut making = self.0.borrow_mut();
        if making.queued {
            making.waiting.push((id, copy));
        } else {
            making.run(id, copy);
        }
    }

    /// A job that waits does not run; one that ran gives its result
    fn drop_jobs(&mut self, ids: &[u64]) {
        let mut making = self.0.borrow_mut();
        making.dropped.extend(ids);
        making.waiting.retain(|(id, _)| !ids.contains(id));
    }

    fn done(&mut self) -> Vec<(u64, MusicMade)> {
        let mut making = self.0.borrow_mut();
        for (id, copy) in std::mem::take(&mut making.waiting) {
            making.run(id, copy);
        }
        if making.hold {
            return Vec::new();
        }
        std::mem::take(&mut making.done)
    }
}

/// The bot makes music of a file in `ms`, or finds no audio in it.
fn music_on(t: &mut T, ms: Option<u64>) -> Rc<RefCell<Making>> {
    let making = Rc::new(RefCell::new(Making {
        ms,
        ..Making::default()
    }));
    t.bot.deps_mut().music = Some(Box::new(FakeMusic(Rc::clone(&making))));
    making
}

/// The agent in `pane` runs `herdr-matrix play <name> [caption]`, into
/// the queue `queue`.
fn play_into(t: &T, queue: &std::path::Path, pane: &str, name: &str, caption: Option<&str>) {
    let source = t.dir.path().join(name);
    fs::write(&source, b"ID3 music").expect("write");
    let upload = Upload {
        pane: pane.into(),
        name: name.into(),
        caption: caption.map(str::to_owned),
        at: t.now(),
        play: true,
    };
    let mut file = fs::File::open(&source).expect("open");
    queue_upload(queue, &upload, &mut file).expect("queued");
}

fn play(t: &mut T, pane: &str, name: &str, caption: Option<&str>) {
    play_into(t, &t.uploads(), pane, name, caption);
    t.bot.local().expect("local");
}

/// The agent of the call in the main chat plays `song.mp3` of 3 s; its
/// wav in the call's directory.
pub(super) fn playing(t: &mut T, rtc: &Rc<RefCell<Rtc>>) -> PathBuf {
    music_on(t, Some(3000));
    play(t, "wA:p1", "song.mp3", None);
    t.sync();
    let wav = dir(rtc).join("music-1.wav");
    assert_eq!(rtc.borrow().sent, [json!({"music": wav})]);
    rtc.borrow_mut().sent.clear();
    t.start = t.matrix.sent().len();
    t.clear_log();
    wav
}

const NOT_IN_A_CALL: &str = "Could not play song.mp3: not in a call";

#[test]
fn file_plays_in_the_call_as_music_with_one_quiet_notice() {
    let (mut t, rtc) = in_call();
    let making = music_on(&mut t, Some(195_000));
    play(&mut t, "wA:p1", "song.mp3", None);
    {
        let making = making.borrow();
        let [(copy, data)] = &making.got[..] else {
            panic!("{:?}", making.got);
        };
        assert!(copy.starts_with(t.files().join("play")), "{copy:?}");
        assert_eq!(data, b"ID3 music");
    }
    assert_eq!(fs::read_dir(t.uploads()).expect("the queue").count(), 0);
    t.sync();
    let wav = dir(&rtc).join("music-1.wav");
    assert!(wav.is_file());
    assert_eq!(rtc.borrow().sent, [json!({"music": wav})]);
    assert_eq!(
        t.new_msgs(),
        ["\u{25B6}\u{FE0F} song.mp3 (3:15) in the call"]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(
        t.log_lines()
            .contains(&format!("{} call music 195000", t.room)),
        "{:?}",
        t.log_lines()
    );
    assert!(t.prompts().is_empty());
}

#[test]
fn music_of_10_minutes_says_it_is_the_start_of_a_longer_file() {
    let (mut t, _rtc) = in_call();
    music_on(&mut t, Some(600_000));
    play(&mut t, "wA:p1", "song.mp3", Some("The song"));
    t.sync();
    assert_eq!(
        t.new_msgs(),
        ["\u{25B6}\u{FE0F} The song (the first 10:00) in the call"]
    );
}

#[test]
fn file_outside_a_call_is_refused_and_not_converted() {
    let mut t = T::new();
    calls_on(&mut t, SERVICE);
    ready(&mut t);
    let making = music_on(&mut t, Some(3000));
    play(&mut t, "wA:p1", "song.mp3", None);
    assert_eq!(t.new_msgs(), [NOT_IN_A_CALL]);
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(making.borrow().got.is_empty());
    assert_eq!(fs::read_dir(t.uploads()).expect("the queue").count(), 0);
}

#[test]
fn file_of_an_agent_that_the_call_does_not_talk_to_is_refused() {
    let (mut t, rtc) = in_call();
    t.set("wB:p1", "idle");
    t.poll();
    let making = music_on(&mut t, Some(3000));
    play(&mut t, "wB:p1", "song.mp3", None);
    t.sync();
    assert_eq!(t.new_msgs(), [NOT_IN_A_CALL]);
    assert!(making.borrow().got.is_empty());
    assert!(rtc.borrow().sent.is_empty());
}

#[test]
fn file_plays_in_the_call_of_the_agents_own_chat() {
    let mut t = T::new();
    t.set("wA:p1", "idle");
    let chat = t.spawn("wA:p1", "repo-wA");
    let rtc = calls_on(&mut t, SERVICE);
    t.event_in(Some(&chat), member("PHONE", &element()));
    t.start = t.matrix.sent().len();
    music_on(&mut t, Some(3000));
    play(&mut t, "wA:p1", "song.mp3", None);
    t.sync();
    let wav = dir(&rtc).join("music-1.wav");
    assert_eq!(rtc.borrow().sent, [json!({"music": wav})]);
    let bodies = t.matrix.sent_key("body", Some(&chat.room));
    assert_eq!(
        bodies.last().map(String::as_str),
        Some("\u{25B6}\u{FE0F} song.mp3 (0:03) in the call")
    );
}

/// The confined agent `nora` works in `/w/a`, as `wA:p1` does; its queue.
fn confine(t: &mut T) -> PathBuf {
    t.herdr
        .0
        .borrow_mut()
        .cwd
        .insert("wA:p1".into(), "/w/a".into());
    let sandbox = Sandbox {
        id: "nora".into(),
        state: t.dir.path().join("state/nora/claude"),
        uploads: t.uploads().join("nora"),
        files: t.files().join("agents/nora"),
        reactions: None,
        events: None,
        wakes: None,
        status: None,
        poll: None,
    };
    for dir in [&sandbox.state, &sandbox.uploads] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .expect("mkdir");
    }
    let queue = sandbox.uploads.clone();
    t.bot.deps_mut().agents = vec![AgentSettings {
        cwd: "/w/a/".into(),
        sandbox: Some(sandbox),
        ..AgentSettings::default()
    }];
    queue
}

#[test]
fn file_of_a_confined_agent_plays_only_in_its_own_call() {
    let (mut t, rtc) = in_call();
    let queue = confine(&mut t);
    t.set("wB:p1", "idle");
    t.tell("!attach repo-wB");
    assert_eq!(t.bot.state().attached.as_deref(), Some("wB:p1"));
    t.start = t.matrix.sent().len();
    let making = music_on(&mut t, Some(3000));
    // The entry names the agent of the call; the queue names nora
    play_into(&t, &queue, "wB:p1", "song.mp3", None);
    t.bot.local().expect("local");
    t.sync();
    assert_eq!(t.new_msgs(), [NOT_IN_A_CALL]);
    assert!(making.borrow().got.is_empty());
    assert!(rtc.borrow().sent.is_empty());
    t.tell("!attach a");
    assert_eq!(t.bot.state().attached.as_deref(), Some("wA:p1"));
    play_into(&t, &queue, "", "song.mp3", None);
    t.bot.local().expect("local");
    t.sync();
    let wav = dir(&rtc).join("music-1.wav");
    assert_eq!(rtc.borrow().sent, [json!({"music": wav})]);
}

#[test]
fn file_without_audio_says_why() {
    let (mut t, rtc) = in_call();
    let making = music_on(&mut t, None);
    play(&mut t, "wA:p1", "notes.txt", None);
    t.sync();
    assert_eq!(
        t.new_msgs(),
        ["Could not play notes.txt: not an audio file that can be played"]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    assert!(rtc.borrow().sent.is_empty());
    let copy = making.borrow().got[0].0.display().to_string();
    let logged = format!(
        "error: {} call music: ffmpeg: <file>: Invalid data found when processing input",
        t.room
    );
    assert!(t.log_lines().contains(&logged), "{:?}", t.log_lines());
    assert!(!t.log_lines().iter().any(|line| line.contains(&copy)));
}

#[test]
fn newer_file_takes_the_place_of_one_still_made() {
    let (mut t, rtc) = in_call();
    let making = music_on(&mut t, Some(3000));
    making.borrow_mut().hold = true;
    play(&mut t, "wA:p1", "old.mp3", None);
    play(&mut t, "wA:p1", "new.mp3", None);
    assert_eq!(making.borrow().dropped.len(), 1);
    making.borrow_mut().hold = false;
    t.sync();
    let wav = dir(&rtc).join("music-1.wav");
    assert_eq!(rtc.borrow().sent, [json!({"music": wav})]);
    assert_eq!(
        t.new_msgs(),
        ["\u{25B6}\u{FE0F} new.mp3 (0:03) in the call"]
    );
    let old = making.borrow().got[0].0.display().to_string();
    assert!(!PathBuf::from(format!("{old}.wav")).exists());
}

#[test]
fn music_made_after_the_call_ended_is_dropped() {
    let (mut t, rtc) = in_call();
    let making = music_on(&mut t, Some(3000));
    making.borrow_mut().hold = true;
    play(&mut t, "wA:p1", "song.mp3", None);
    let call = dir(&rtc);
    t.event_in(None, member("PHONE", &json!({})));
    making.borrow_mut().hold = false;
    t.sync();
    assert!(
        !rtc.borrow()
            .sent
            .iter()
            .any(|line| line.get("music").is_some())
    );
    let made = making.borrow().got[0].0.clone();
    assert!(!PathBuf::from(format!("{}.wav", made.display())).exists());
    assert!(!call.exists());
}

#[test]
fn spoken_stop_stops_the_agent_and_the_music() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    let wav = playing(&mut t, &rtc);
    t.set("wA:p1", "working");
    t.poll();
    heard(&mut t, &rtc, 1, "Stop.");
    assert!(rtc.borrow().sent.contains(&json!({"music": "stop"})));
    assert!(!wav.exists());
    assert_eq!(texts(&said.borrow()), ["Stopped."]);
    assert!(
        t.log_lines()
            .contains(&format!("{} call music stopped", t.room)),
        "{:?}",
        t.log_lines()
    );
}

#[test]
fn spoken_stop_over_the_voice_with_music_reaches_the_agent() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "run the tests");
    answers(
        &mut t,
        &[("u2", "First, the build is green. Then the tests ran.")],
    );
    t.set("wA:p1", "working");
    t.poll();
    rtc.borrow_mut().lines.push(fixture("barge_in"));
    t.sync();
    heard(&mut t, &rtc, 2, "Stop.");
    let sent = rtc.borrow().sent.clone();
    assert!(sent.contains(&json!({"hush": true})), "{sent:?}");
    assert!(sent.contains(&json!({"music": "stop"})), "{sent:?}");
    assert_eq!(texts(&said.borrow()).last(), Some(&"Stopped."));
}

#[test]
fn music_phrases_control_the_music_after_the_tone_and_bare_words_go_to_the_agent() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    let notice = json!({"cue": "notice"});
    for (n, spoken, music) in [
        (1, "Pause the music.", "pause"),
        (2, "Play the music.", "resume"),
        (3, "resume the music", "resume"),
    ] {
        heard(&mut t, &rtc, n, spoken);
        let sent = std::mem::take(&mut rtc.borrow_mut().sent);
        assert_eq!(sent, [notice.clone(), json!({"music": music})], "{spoken}");
    }
    assert!(t.prompts().is_empty());
    assert_eq!(
        t.new_msgs(),
        [
            "\u{1F5E3}\u{FE0F} Pause the music. \u{2192} pause the music",
            "\u{1F5E3}\u{FE0F} Play the music. \u{2192} resume the music",
            "\u{1F5E3}\u{FE0F} resume the music \u{2192} resume the music",
        ]
    );
    for (n, spoken) in [(4, "Pause."), (5, "Play."), (6, "Resume.")] {
        heard(&mut t, &rtc, n, spoken);
    }
    assert_eq!(t.prompts(), ["Pause.", "Play.", "Resume."]);
    rtc.borrow_mut().sent.clear();
    heard(&mut t, &rtc, 7, "Music off.");
    assert_eq!(
        std::mem::take(&mut rtc.borrow_mut().sent),
        [notice, json!({"music": "stop"})]
    );
    assert!(!wav.exists());
    heard(&mut t, &rtc, 8, "Pause the music.");
    assert_eq!(
        t.prompts().last().map(String::as_str),
        Some("Pause the music.")
    );
}

#[test]
fn spoken_stop_after_the_music_paused_reaches_the_agent() {
    let (mut t, rtc) = in_call();
    let said = voice(&mut t);
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "Pause the music.");
    t.set("wA:p1", "working");
    t.poll();
    heard(&mut t, &rtc, 2, "Stop.");
    assert_eq!(texts(&said.borrow()), ["Stopped."]);
    assert!(rtc.borrow().sent.contains(&json!({"music": "stop"})));
}

#[test]
fn music_ended_removes_its_wav() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    let ended = json!({"event": "music_ended", "path": wav});
    rtc.borrow_mut().lines.push(ended.to_string());
    t.sync();
    assert!(!wav.exists());
    assert!(
        t.log_lines()
            .contains(&format!("{} call music ended", t.room)),
        "{:?}",
        t.log_lines()
    );
    heard(&mut t, &rtc, 1, "Pause the music.");
    assert_eq!(t.prompts(), ["Pause the music."]);
}

#[test]
fn music_the_helper_cannot_play_says_so() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    let failed = json!({"event": "music_failed", "path": wav});
    rtc.borrow_mut().lines.push(failed.to_string());
    t.sync();
    assert!(!wav.exists());
    assert_eq!(
        t.new_msgs(),
        ["Could not play song.mp3: the call could not play it"]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
}

#[test]
fn new_helper_has_no_music() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    rtc.borrow_mut().lines.push(fixture("left"));
    t.sync();
    assert!(!wav.exists());
    assert_eq!(
        t.new_msgs(),
        ["The music stopped: my audio connection started again."]
    );
    assert_eq!(last_msgtype(&t), "m.notice");
    t.advance(3.0);
    t.sync();
    assert_eq!(rtc.borrow().started.len(), 2);
    heard(&mut t, &rtc, 1, "Pause the music.");
    assert_eq!(t.prompts(), ["Pause the music."]);
}

#[test]
fn music_the_helper_does_not_take_is_not_music() {
    let (mut t, rtc) = in_call();
    music_on(&mut t, Some(3000));
    rtc.borrow_mut().deaf = true;
    play(&mut t, "wA:p1", "song.mp3", None);
    t.start = t.matrix.sent().len();
    t.sync();
    assert!(!dir(&rtc).join("music-1.wav").exists());
    assert_eq!(
        t.new_msgs(),
        ["Could not play song.mp3: the call could not play it"]
    );
    rtc.borrow_mut().deaf = false;
    heard(&mut t, &rtc, 1, "Pause the music.");
    assert_eq!(t.prompts(), ["Pause the music."]);
}

#[test]
fn music_the_helper_stops_for_someone_else_says_why() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    let stopped = json!({"event": "music_failed", "path": wav, "reason": "stranger"});
    rtc.borrow_mut().lines.push(stopped.to_string());
    t.sync();
    assert!(!wav.exists());
    assert_eq!(
        t.new_msgs(),
        ["Could not play song.mp3: someone else is in the call"]
    );
    heard(&mut t, &rtc, 1, "Pause the music.");
    assert_eq!(t.prompts(), ["Pause the music."]);
}

#[test]
fn attach_heard_while_music_plays_is_refused() {
    let (mut t, rtc) = in_call();
    t.set("wB:p1", "idle");
    t.poll();
    t.tell("!attach repo-wA");
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "Attach repo-wB.");
    assert_ne!(t.bot.state().attached.as_deref(), Some("wB:p1"));
    assert!(t.new_msgs().contains(&MUSIC_REFUSED.to_owned()));
}

#[test]
fn nod_over_the_music_is_a_filler() {
    let (mut t, rtc) = in_call();
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "Okay.");
    assert!(t.prompts().is_empty());
    assert!(
        t.log_lines()
            .contains(&format!("{} call heard a filler", t.room)),
        "{:?}",
        t.log_lines()
    );
}

#[test]
fn choice_pauses_the_music_until_it_is_answered() {
    let (mut t, rtc) = in_call();
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "pick a fruit");
    asks(&mut t, Some(fruit()));
    assert_eq!(rtc.borrow().sent.last(), Some(&json!({"music": "pause"})));
    t.tell("1");
    t.set("wA:p1", "working");
    t.poll();
    t.sync();
    assert_eq!(rtc.borrow().sent.last(), Some(&json!({"music": "resume"})));
}

const MUSIC_REFUSED: &str =
    "Not sent: I heard it over the music. Say it again when the call is quiet.";

/// What was heard goes to the agent, once the owner was silent.
fn silence(t: &mut T) {
    t.advance(3.0);
    t.sync();
}

#[test]
fn stop_heard_over_the_music_with_a_choice_open_reaches_the_agent() {
    let (mut t, rtc) = in_call();
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "pick a fruit");
    asks(&mut t, Some(fruit()));
    hear(&mut t, &rtc, 2, "Stop.");
    silence(&mut t);
    let msgs = t.new_msgs();
    assert!(
        msgs.iter()
            .any(|m| m.contains("it waits on a choice. Answer esc to cancel it.")),
        "{msgs:?}"
    );
    assert!(!msgs.contains(&MUSIC_REFUSED.to_owned()), "{msgs:?}");
}

#[test]
fn command_heard_over_the_music_is_refused_once_the_music_ended() {
    let (mut t, rtc) = in_call();
    t.set("wB:p1", "idle");
    t.poll();
    t.tell("!attach repo-wA");
    let wav = playing(&mut t, &rtc);
    hear(&mut t, &rtc, 1, "Attach repo-wB.");
    let ended = json!({"event": "music_ended", "path": wav});
    rtc.borrow_mut().lines.push(ended.to_string());
    t.sync();
    silence(&mut t);
    assert_eq!(t.bot.state().attached.as_deref(), Some("wA:p1"));
    assert!(t.new_msgs().contains(&MUSIC_REFUSED.to_owned()));
}

#[test]
fn command_or_key_over_the_music_is_refused_and_words_go_to_its_agent() {
    let (mut t, rtc) = in_call();
    playing(&mut t, &rtc);
    for (n, spoken) in [(1, "Here."), (2, "Two.")] {
        hear(&mut t, &rtc, n, spoken);
        silence(&mut t);
        let msgs = t.new_msgs();
        assert!(
            msgs.contains(&MUSIC_REFUSED.to_owned()),
            "{spoken}: {msgs:?}"
        );
        assert!(
            !msgs.iter().any(|m| m.contains("Away")),
            "{spoken}: {msgs:?}"
        );
    }
    assert!(t.herdr.did("send-keys").is_empty());
    hear(&mut t, &rtc, 3, "run the tests");
    silence(&mut t);
    assert_eq!(t.prompts(), ["run the tests"]);
}

/// The owner hangs up; what whisper still hears goes once heard.
fn hang_up(t: &mut T) {
    t.event_in(None, member("PHONE", &json!({})));
    t.advance(3.0);
    t.bot.call_step();
}

#[test]
fn command_or_key_over_the_music_is_refused_at_the_hang_up_and_words_go_to_its_agent() {
    // Kept, or still heard by whisper at the hang-up
    for late in [false, true] {
        let (mut t, rtc) = in_call();
        t.set("wB:p1", "idle");
        t.poll();
        t.tell("!attach repo-wA");
        playing(&mut t, &rtc);
        if late {
            t.hearing_takes(2.0);
        }
        hear(&mut t, &rtc, 1, "Attach repo-wB.");
        hang_up(&mut t);
        assert_eq!(t.bot.state().attached.as_deref(), Some("wA:p1"), "{late}");
        let msgs = t.new_msgs();
        assert!(msgs.contains(&MUSIC_REFUSED.to_owned()), "{late}: {msgs:?}");

        let (mut t, rtc) = in_call();
        playing(&mut t, &rtc);
        heard(&mut t, &rtc, 1, "pick a fruit");
        asks(&mut t, Some(fruit()));
        if late {
            t.hearing_takes(2.0);
        }
        hear(&mut t, &rtc, 2, "Two.");
        hang_up(&mut t);
        assert!(t.herdr.did("send-keys").is_empty(), "{late}");
        let msgs = t.new_msgs();
        assert!(msgs.contains(&MUSIC_REFUSED.to_owned()), "{late}: {msgs:?}");

        let (mut t, rtc) = in_call();
        playing(&mut t, &rtc);
        if late {
            t.hearing_takes(2.0);
        }
        hear(&mut t, &rtc, 1, "run the tests");
        hang_up(&mut t);
        assert_eq!(t.prompts(), ["run the tests"], "{late}");
    }
}

#[test]
fn file_dropped_before_it_is_made_leaves_no_copy() {
    let (mut t, rtc) = in_call();
    let making = music_on(&mut t, Some(3000));
    making.borrow_mut().queued = true;
    play(&mut t, "wA:p1", "old.mp3", None);
    play(&mut t, "wA:p1", "new.mp3", None);
    let copies = |t: &T| fs::read_dir(t.files().join("play")).expect("play").count();
    assert_eq!(copies(&t), 1);
    assert_eq!(making.borrow().waiting.len(), 1);
    t.sync();
    assert_eq!(
        rtc.borrow().sent,
        [json!({"music": dir(&rtc).join("music-1.wav")})]
    );
    assert_eq!(copies(&t), 0);
}

#[test]
fn start_removes_the_copies_of_an_earlier_run() {
    let mut t = T::new();
    let copy = t.files().join("play").join("1-x-song.mp3");
    fs::create_dir_all(copy.parent().expect("a dir")).expect("mkdir");
    fs::write(&copy, b"ID3").expect("write");
    t.bot = t.make();
    t.bot.tick().expect("tick");
    assert!(!t.files().join("play").exists());
    assert!(t.files().exists());
}

#[test]
fn music_that_a_choice_holds_waits_for_the_answer() {
    let (mut t, rtc) = in_call();
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "pick a fruit");
    asks(&mut t, Some(fruit()));
    t.advance(2.0);
    t.start = t.matrix.sent().len();
    rtc.borrow_mut().sent.clear();
    heard(&mut t, &rtc, 2, "Resume the music.");
    assert!(rtc.borrow().sent.is_empty(), "{:?}", rtc.borrow().sent);
    assert_eq!(t.new_msgs(), ["The music waits for your answer."]);
    assert_eq!(last_msgtype(&t), "m.notice");
    t.tell("1");
    t.set("wA:p1", "working");
    t.poll();
    t.sync();
    assert_eq!(rtc.borrow().sent, [json!({"music": "resume"})]);
}

#[test]
fn utterance_that_started_over_the_music_counts_as_heard_over_it() {
    let (mut t, rtc) = in_call();
    playing(&mut t, &rtc);
    heard(&mut t, &rtc, 1, "pick a fruit");
    asks(&mut t, Some(fruit()));
    // It ends 1.5 s after the pause, and started 1.5 s before it
    t.advance(2.2);
    hear_long(&mut t, &rtc, 2, "Two.", 3000);
    silence(&mut t);
    assert!(t.herdr.did("send-keys").is_empty());
    assert!(t.new_msgs().contains(&MUSIC_REFUSED.to_owned()));
}

const OTHER_AGENT: &str = "The music stopped: the call talks to another agent.";

#[test]
fn music_stops_when_the_call_talks_to_another_agent() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    t.set("wB:p1", "idle");
    t.poll();
    t.tell("!attach repo-wB");
    assert_eq!(t.bot.state().attached.as_deref(), Some("wB:p1"));
    assert!(rtc.borrow().sent.contains(&json!({"music": "stop"})));
    assert!(!wav.exists());
    assert!(t.new_msgs().contains(&OTHER_AGENT.to_owned()));
    // Words heard over the song of the agent before go to no agent
    hear(&mut t, &rtc, 1, "run the tests");
    t.advance(3.0);
    t.sync();
    assert!(t.prompts().is_empty());
    assert!(t.new_msgs().contains(&MUSIC_REFUSED.to_owned()));
    hear(&mut t, &rtc, 2, "run the tests");
    t.advance(3.0);
    t.sync();
    assert_eq!(t.prompts(), ["run the tests"]);
}

#[test]
fn music_stops_when_its_agent_is_gone() {
    let (mut t, rtc) = in_call();
    let wav = playing(&mut t, &rtc);
    t.herdr.remove("wA:p1");
    t.poll();
    t.sync();
    assert!(rtc.borrow().sent.contains(&json!({"music": "stop"})));
    assert!(!wav.exists());
    assert_eq!(t.new_msgs(), [OTHER_AGENT]);
}

#[test]
fn key_heard_over_the_music_does_not_answer_a_choice() {
    for spoken in ["Yes.", "Two."] {
        let (mut t, rtc) = in_call();
        playing(&mut t, &rtc);
        heard(&mut t, &rtc, 1, "pick a fruit");
        asks(&mut t, Some(fruit()));
        // It ended before the pause reached the owner
        hear(&mut t, &rtc, 2, spoken);
        t.advance(3.0);
        t.sync();
        assert!(t.herdr.did("send-keys").is_empty(), "{spoken}");
        assert_eq!(t.prompts(), ["pick a fruit"], "{spoken}");
        assert!(
            t.new_msgs().contains(&MUSIC_REFUSED.to_owned()),
            "{spoken}: {:?}",
            t.new_msgs()
        );
        hear(&mut t, &rtc, 3, "Two.");
        assert_eq!(
            t.herdr.did("send-keys"),
            [c(&["agent", "send-keys", "wA:p1", "2"])],
            "{spoken}"
        );
    }
}
