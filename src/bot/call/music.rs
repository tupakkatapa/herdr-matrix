//! Audio files that the agents play in a call, `herdr-matrix play`: the
//! music under the voice.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use super::{ECHO_AFTER, Joined, place, words};
use crate::bot::{Bot, Here, MusicMade, To};
use crate::helper::{Command, Event, Music, Tone};
use crate::inbox::Upload;
use crate::state::Chat;
use crate::voice::{self, MUSIC_MAX};

/// The music of a call: its wav in the call's directory, the name of the
/// file it is of, the pane of the agent that plays it, whether it is
/// paused, whether it is paused because that agent waits on a choice, and
/// since when it plays.
pub(super) struct Song {
    file: PathBuf,
    name: String,
    pane: String,
    paused: bool,
    held: bool,
    since: f64,
}

/// True when the owner's microphone in the call `joined` may hear its
/// music at `at`: it plays, or went quiet up to `ECHO_AFTER` before.
pub(super) fn music_heard(joined: &Joined, at: f64) -> bool {
    joined.music.as_ref().is_some_and(|song| !song.paused) || at <= joined.music_until
}

/// Since when `song` plays; none while it is paused.
pub(super) fn playing_since(song: &Song) -> Option<f64> {
    (!song.paused).then_some(song.since)
}

/// A file that ffmpeg makes music of: its job, the call it is for, by
/// room and directory, the pane of the agent, the name of the file, what the notice calls it,
/// and the private copy that ffmpeg reads.
pub(super) struct Making {
    job: u64,
    room: String,
    dir: PathBuf,
    pane: String,
    name: String,
    label: String,
    copy: PathBuf,
}

/// What the chat says of a file that ffmpeg could not make music of; the
/// journal has why
const NOT_AUDIO: &str = "not an audio file that can be played";

/// What the chat says of words that may be the music, which do not answer
/// a choice
pub(super) const OVER_MUSIC: &str =
    "Not sent: I heard it over the music. Say it again when the call is quiet.";

/// `ms` as minutes and seconds, `m:ss`.
fn minutes(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

impl Bot {
    /// Plays a file that the agent in `upload.pane` queued, its copy
    /// `data`, in the call of its own chat, else of the main chat while it
    /// is attached there: ffmpeg makes music of a copy off the loop. With
    /// no such call, or when the copy fails, its chat says why.
    pub(in crate::bot) fn play_upload(&mut self, upload: &Upload, data: &Path) {
        let pane = upload.pane.as_str();
        let chat = self.state.own_chats.get(pane).cloned();
        let failed = |why: &dyn fmt::Display| format!("Could not play {}: {why}", upload.name);
        let Some(room) = self.play_room(pane) else {
            self.log(&format!("{pane} play: not in a call"));
            self.notice(&failed(&"not in a call"), To::chat(chat.as_ref()).quiet());
            return;
        };
        let Some(dir) = self.rtc.joined.get(&room).map(|j| j.dir.clone()) else {
            return;
        };
        let copy = match voice::private_copy(data, &self.deps.files.join("play")) {
            Ok(copy) => copy,
            Err(err) => {
                self.log(&format!("error: {pane} play: {err}"));
                self.notice(&failed(&err), To::chat(chat.as_ref()).quiet());
                return;
            }
        };
        // One file is made at a time for a call: the newer one wins
        let (older, making): (Vec<Making>, Vec<Making>) = std::mem::take(&mut self.rtc.making)
            .into_iter()
            .partition(|m| m.room == room);
        self.rtc.making = making;
        // A job that did not start leaves its copy; one that runs already
        // finds it gone, or removes it itself
        for dropped in &older {
            self.remove_music(&dropped.copy);
        }
        let older: Vec<u64> = older.iter().map(|m| m.job).collect();
        self.rtc.jobs += 1;
        let job = self.rtc.jobs;
        let Some(make) = self.deps.music.as_mut() else {
            self.remove_music(&copy);
            return;
        };
        make.drop_jobs(&older);
        make.start(job, copy.clone());
        self.rtc.making.push(Making {
            job,
            dir,
            room,
            pane: pane.to_owned(),
            name: upload.name.clone(),
            label: upload
                .caption
                .clone()
                .unwrap_or_else(|| upload.name.clone()),
            copy,
        });
    }

    /// The room of the call that the agent in `pane` plays in: of its own
    /// chat, else of the main chat while it is attached there. None
    /// without a thread that makes music.
    fn play_room(&self, pane: &str) -> Option<String> {
        self.deps.music.as_ref()?;
        let own = self.state.own_chats.get(pane);
        if let Some(room) = own.and_then(|chat| self.call_room(Some(chat))) {
            return Some(room);
        }
        let attached = self
            .attached(&self.listed)
            .is_some_and(|a| a.pane_id == pane);
        attached.then(|| self.call_room(None)).flatten()
    }

    /// Acts on the music that ffmpeg made since the last look.
    pub(super) fn take_music(&mut self) {
        let Some(make) = self.deps.music.as_mut() else {
            return;
        };
        for (job, made) in make.done() {
            let Some(i) = self.rtc.making.iter().position(|m| m.job == job) else {
                if let Ok((wav, _)) = made {
                    self.remove_music(&wav);
                }
                continue;
            };
            let making = self.rtc.making.remove(i);
            self.music_made(making, made);
        }
    }

    /// ffmpeg made `made` of the file of `making`: the helper of its call
    /// plays it, in place of the music before, and the chat of the call
    /// says so quietly. When the call ended, the music goes; when the helper
    /// takes no input, the chat says it could not play it.
    fn music_made(&mut self, making: Making, made: MusicMade) {
        let Making {
            room,
            dir,
            pane: player,
            name,
            label,
            copy,
            ..
        } = making;
        let Some(joined) = self.rtc.joined.get(&room).filter(|j| j.dir == dir) else {
            if let Ok((wav, _)) = made {
                self.remove_music(&wav);
            }
            return;
        };
        let (pane, written) = (joined.pane.clone(), joined.written);
        let at = place(pane.as_deref(), &room);
        let chat = self.call_chat(pane.as_deref());
        let file = dir.join(format!("music-{}.wav", written + 1));
        let (wav, ms) = match made {
            Ok(made) => made,
            Err(err) => {
                // The journal never names the file
                let why = err.to_string().replace(&*copy.to_string_lossy(), "<file>");
                self.log(&format!("error: {at} call music: {why}"));
                self.music_notice(
                    &format!("Could not play {name}: {NOT_AUDIO}"),
                    chat.as_ref(),
                );
                return;
            }
        };
        // A rename never writes through a symlink that the helper left
        if let Err(err) = fs::rename(&wav, &file) {
            self.remove_music(&wav);
            self.log(&format!("error: {at} call music: {err}"));
            let said = format!("Could not play {name}: the call could not play it");
            self.music_notice(&said, chat.as_ref());
            return;
        }
        if let Some(joined) = self.rtc.joined.get_mut(&room) {
            joined.written += 1;
        }
        // A helper that takes no input plays nothing, the music before too
        if !self.tell_helper(&room, &Command::Music(Music::Play(file.clone()))) {
            self.remove_music(&file);
            self.music_gone(&room, false);
            self.log(&format!("{at} call music failed"));
            let said = format!("Could not play {name}: the call could not play it");
            self.music_notice(&said, chat.as_ref());
            return;
        }
        let now = self.now();
        let Some(joined) = self.rtc.joined.get_mut(&room) else {
            return;
        };
        joined.music_of = Some(player.clone());
        let song = Song {
            file: file.clone(),
            name,
            pane: player,
            paused: false,
            held: false,
            since: now,
        };
        if let Some(since) = joined.music.as_ref().and_then(playing_since) {
            joined
                .played
                .push((since, now + ECHO_AFTER.as_secs_f64(), true));
        }
        if let Some(old) = joined.music.replace(song) {
            self.remove_music(&old.file);
        }
        self.log(&format!("{at} call music {ms}"));
        let length = if ms >= u64::try_from(MUSIC_MAX.as_millis()).unwrap_or(u64::MAX) {
            format!("the first {}", minutes(ms))
        } else {
            minutes(ms)
        };
        self.music_notice(
            &format!("\u{25B6}\u{FE0F} {label} ({length}) in the call"),
            chat.as_ref(),
        );
    }

    /// The helper of the call in `room` played the music to its end, or
    /// could not play it or stopped it, as `event` says: the wav goes, and
    /// a failure is said in the chat. A wav that is not the music is left.
    pub(super) fn music_over(&mut self, room: &str, event: &Event) {
        let (path, failed) = match event {
            Event::MusicEnded { path } => (path, None),
            Event::MusicFailed { path, reason } => (path, Some(reason.as_deref())),
            _ => return,
        };
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let Some(song) = joined.music.as_ref().filter(|song| &song.file == path) else {
            return;
        };
        let name = song.name.clone();
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        let chat = self.call_chat(pane.as_deref());
        self.music_gone(room, false);
        if let Some(reason) = failed {
            self.log(&format!("{at} call music failed"));
            let why = match reason {
                Some("stranger") => "someone else is in the call",
                _ => "the call could not play it",
            };
            self.music_notice(&format!("Could not play {name}: {why}"), chat.as_ref());
        } else {
            self.log(&format!("{at} call music ended"));
        }
    }

    /// The helper of the call in `room` stopped: its music is gone, and the
    /// chat says so quietly.
    pub(super) fn music_lost(&mut self, room: &str) {
        let Some(joined) = self.rtc.joined.get(room).filter(|j| j.music.is_some()) else {
            return;
        };
        let chat = self.call_chat(joined.pane.clone().as_deref());
        self.music_gone(room, false);
        self.music_notice(
            "The music stopped: my audio connection started again.",
            chat.as_ref(),
        );
    }

    /// The music of the call in `room` is gone: `by_owner` when he stopped
    /// it.
    pub(super) fn music_gone(&mut self, room: &str, by_owner: bool) {
        let now = self.now();
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(song) = joined.music.take() else {
            return;
        };
        if !song.paused {
            joined.music_until = now + ECHO_AFTER.as_secs_f64();
            joined
                .played
                .push((song.since, joined.music_until, !by_owner));
        }
        self.remove_music(&song.file);
    }

    /// Pauses the music of the call in `room` for the owner, or with
    /// `held`, while its agent waits on a choice; with `paused` false, plays
    /// it on. `now` is when.
    fn pause_music(&mut self, room: &str, paused: bool, held: bool, now: f64) {
        let Some(joined) = self.rtc.joined.get_mut(room) else {
            return;
        };
        let Some(song) = joined.music.as_mut() else {
            return;
        };
        if paused && !song.paused {
            joined.music_until = now + ECHO_AFTER.as_secs_f64();
            joined.played.push((song.since, joined.music_until, held));
        } else if !paused && song.paused {
            song.since = now;
        }
        (song.paused, song.held) = (paused, held);
        let music = if paused { Music::Pause } else { Music::Resume };
        self.tell_helper(room, &Command::Music(music));
    }

    /// The helper of the call in `room` paused the music that played, `at`.
    pub(super) fn music_quieted(&mut self, room: &str, at: f64) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        if joined.music.as_ref().is_none_or(|song| song.paused) {
            return;
        }
        let place = place(joined.pane.as_deref(), room);
        self.pause_music(room, true, false, at);
        self.log(&format!("{place} call music paused"));
    }

    /// Stops the music of each call that talks to another agent than the
    /// one that plays it, or to none. Pauses the music of each call whose
    /// agent waits on a choice, so that it cannot answer it, and plays on
    /// what such a pause held once the choice ended.
    pub(in crate::bot) fn music_follows_the_call(&mut self) {
        let rooms: Vec<String> = self.rtc.joined.keys().cloned().collect();
        for room in rooms {
            let asks = self.call_asks(&room);
            let agent = self.call_agent(&room);
            let Some(joined) = self.rtc.joined.get(&room) else {
                continue;
            };
            let Some(song) = joined.music.as_ref() else {
                continue;
            };
            let at = place(joined.pane.as_deref(), &room);
            if agent.as_deref() != Some(song.pane.as_str()) {
                let chat = self.call_chat(joined.pane.clone().as_deref());
                self.music_gone(&room, false);
                self.tell_helper(&room, &Command::Music(Music::Stop));
                self.log(&format!(
                    "{at} call music stopped: the agent of the call changed"
                ));
                self.music_notice(
                    "The music stopped: the call talks to another agent.",
                    chat.as_ref(),
                );
            } else if asks && !song.paused {
                let now = self.now();
                self.pause_music(&room, true, true, now);
                self.log(&format!("{at} call music paused for a choice"));
            } else if !asks && song.held {
                let now = self.now();
                self.pause_music(&room, false, false, now);
                self.log(&format!("{at} call music resumed after a choice"));
            }
        }
    }

    /// Acts on `text`, what the owner said in the call in `room`, while
    /// there is music. "stop" stops the music, and goes on to the agent: it
    /// is always the stop of the agent. "stop the music" or "music off"
    /// stops it, "pause the music" pauses it, and "resume the music" or
    /// "play the music" plays it on, after the tone of a line of the bot.
    /// True when it went to the music alone.
    pub(super) fn music_word(&mut self, room: &str, text: &str) -> bool {
        let Some(joined) = self.rtc.joined.get(room) else {
            return false;
        };
        if joined.music.is_none() {
            return false;
        }
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        if self.typed(text).0 == "!stop" {
            self.music_gone(room, true);
            self.tell_helper(room, &Command::Music(Music::Stop));
            self.log(&format!("{at} call music stopped"));
            return false;
        }
        let words = words(text);
        let phrase: Vec<&str> = words.iter().map(String::as_str).collect();
        let (music, did, logged) = match phrase.as_slice() {
            ["stop", "the", "music"] | ["music", "off"] => {
                (Music::Stop, "stop the music", "stopped")
            }
            ["pause", "the", "music"] => (Music::Pause, "pause the music", "paused"),
            ["resume" | "play", "the", "music"] => (Music::Resume, "resume the music", "resumed"),
            _ => return false,
        };
        let chat = self.call_chat(pane.as_deref());
        let held = self
            .rtc
            .joined
            .get(room)
            .and_then(|j| j.music.as_ref())
            .is_some_and(|song| song.held);
        if music == Music::Resume && held {
            self.log(&format!("{at} call music waits for a choice"));
            self.music_notice("The music waits for your answer.", chat.as_ref());
            return true;
        }
        self.tell_helper(room, &Command::Cue(Tone::Notice));
        let now = self.now();
        match music {
            Music::Stop => {
                self.music_gone(room, true);
                self.tell_helper(room, &Command::Music(music));
            }
            _ => self.pause_music(room, music == Music::Pause, false, now),
        }
        self.log(&format!("{at} call music {logged}"));
        let here = std::mem::replace(&mut self.here, Here::Main);
        if let Err(err) = self.echo_did(text, did, chat.as_ref()) {
            self.log(&format!("error: notice: {err}"));
        }
        self.here = here;
        true
    }

    /// Drops `text`, what the owner said in the call in `room` while its
    /// music may have been heard, when it is a key or a command, when the
    /// agent of the call waits on a choice, or when the call talks to
    /// another agent than the one that played the music: music can sound
    /// like them. The chat shows it, and why it was not sent.
    pub(super) fn over_music(&mut self, room: &str, text: &str) {
        let Some(joined) = self.rtc.joined.get(room) else {
            return;
        };
        let pane = joined.pane.clone();
        let at = place(pane.as_deref(), room);
        let chat = self.call_chat(pane.as_deref());
        self.log(&format!("{at} call heard over the music"));
        let here = std::mem::replace(&mut self.here, Here::Main);
        let shown = self
            .echo(text, None, chat.as_ref(), true)
            .and_then(|_| self.say(OVER_MUSIC, To::chat(chat.as_ref()).quiet()));
        if let Err(err) = shown {
            self.log(&format!("error: notice: {err}"));
        }
        self.here = here;
    }

    /// Says `text` quietly in `chat`, the chat of a call.
    fn music_notice(&mut self, text: &str, chat: Option<&Chat>) {
        let here = std::mem::replace(&mut self.here, Here::Main);
        self.notice(text, To::chat(chat).quiet());
        self.here = here;
    }

    /// Removes `wav`, music of a call; a failure is logged.
    fn remove_music(&self, wav: &Path) {
        if let Err(err) = crate::files::remove(wav) {
            self.log(&format!("error: {}: {err}", wav.display()));
        }
    }
}
