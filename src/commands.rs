//! What the owner may write: commands, keys and reactions, typed or spoken.

use std::sync::LazyLock;

use regex::Regex;

pub const KEYS: [&str; 19] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "y", "n", "esc", "enter", "tab", "space", "up",
    "down", "left", "right",
];
/// How many of `KEYS` are numbers: `1`-`9`
pub const NUMBER_KEYS: usize = 9;
/// Where the keys with a name start in `KEYS`: after the numbers, `y` and `n`
const NAMED_KEYS: usize = NUMBER_KEYS + 2;

pub const KEY_HINT: &str = "1-9, y, n, enter, esc, tab, space, up, down, left or right";

/// What a reaction is: a thumbs-up picks the first option.
pub const THUMBS_UP: &str = "\u{1F44D}";

/// What is set up of what some commands and help texts need.
#[derive(Clone, Copy, Debug, Default)]
pub struct Setup {
    pub transcribe: bool,
    pub speak: bool,
    pub calls: Calls,
}

/// Whether the bot joins calls, and with a keyword model for keyword mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Calls {
    #[default]
    Off,
    On,
    Keyword,
}

impl Setup {
    /// True when keyword mode is set up.
    #[must_use]
    pub fn keywords(self) -> bool {
        self.calls == Calls::Keyword
    }

    /// The help on voice messages and calls, each where it is set up.
    fn voice(self) -> String {
        let mut said = String::new();
        if self.transcribe {
            said.push_str(
                " A voice message counts as written. I show its text when it \
                 became a key or a command, or always after !transcript on.",
            );
        }
        if self.calls != Calls::Off {
            said.push_str(" Call this chat to talk to the agent by voice.");
        }
        said
    }
}

/// The help of the main chat, after its commands.
#[must_use]
pub fn help(setup: Setup) -> String {
    format!(
        "This chat is attached to one agent at a time: what you write goes to it, \
         and what it says comes back as it works. A picture or file you send \
         goes to it too.{}\n\n\
         When the agent asks a question, answer with the number of an option or \
         write your own answer. When it waits on another choice, answer with one \
         key: {KEY_HINT}. A tap on a number under the choice picks that option; \
         a {THUMBS_UP} picks the first.\n\n\
         After !away, every agent that stops or asks posts here under its \
         name, until !here. Reply to such a message to answer that agent without \
         switching. A command acts on the agent of the message you reply to, \
         else on the attached one.\n\n\
         An edit, a deletion or a reaction of yours on a message reaches its agent.",
        setup.voice()
    )
}

/// The help of an agent's own chat, after its name.
#[must_use]
pub fn own_help(name: &str, setup: Setup) -> String {
    format!(
        "This chat is {name}'s own: what you write here goes to it alone, and \
         what it says comes back here as it works. Pictures, files and answers \
         work as in the main chat.{} !leave closes this chat; the agent keeps \
         running.",
        setup.voice()
    )
}

/// What a command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Agents,
    Attach,
    New,
    Chat,
    Leave,
    Last,
    Screen,
    Stop,
    Exit,
    Away,
    Here,
    Speak,
    Transcript,
    Listen,
    Help,
}

impl Cmd {
    /// True when it acts on the agent of the chat.
    #[must_use]
    pub fn acts(self) -> bool {
        matches!(self, Self::Last | Self::Screen | Self::Stop | Self::Exit)
    }

    /// True when what it needs is set up.
    #[must_use]
    pub fn set_up(self, setup: Setup) -> bool {
        match self {
            Self::Speak => setup.speak,
            Self::Transcript => setup.transcribe,
            Self::Listen => setup.keywords(),
            _ => true,
        }
    }
}

/// The chat a command is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Main,
    /// An agent's own chat
    Own,
}

/// A command: what may follow it when spoken, None when it cannot be
/// spoken, and its help in the main chat and in an agent's own chat; None
/// where it does not work.
pub struct Command {
    pub cmd: Cmd,
    pub name: &'static str,
    pub spoken: Option<&'static str>,
    pub main: Option<&'static str>,
    pub own: Option<&'static str>,
}

impl Command {
    /// Its help where it is written; None where it does not work.
    #[must_use]
    pub fn help(&self, place: Place) -> Option<&'static str> {
        match place {
            Place::Main => self.main,
            Place::Own => self.own,
        }
    }
}

const fn both(cmd: Cmd, name: &'static str, spoken: &'static str, help: &'static str) -> Command {
    Command {
        cmd,
        name,
        spoken: Some(spoken),
        main: Some(help),
        own: Some(help),
    }
}

pub const COMMANDS: [Command; 15] = [
    Command {
        cmd: Cmd::Agents,
        name: "agents",
        spoken: Some(""),
        main: Some("!agents - list the agents"),
        own: Some("!agents - list the agents"),
    },
    Command {
        cmd: Cmd::Attach,
        name: "attach",
        spoken: Some(r"\S*"),
        main: Some("!attach <name> - talk to that agent"),
        own: None,
    },
    Command {
        cmd: Cmd::New,
        name: "new",
        spoken: None,
        main: Some("!new [folder] - start an agent there, or list folders"),
        own: None,
    },
    Command {
        cmd: Cmd::Chat,
        name: "chat",
        spoken: None,
        main: Some("!chat <name> - give it its own chat"),
        own: None,
    },
    Command {
        cmd: Cmd::Leave,
        name: "leave",
        spoken: None,
        main: Some("!leave <name> - close its own chat; it keeps running"),
        own: Some("!leave - close this chat; the agent keeps running"),
    },
    both(Cmd::Last, "last", "", "!last - what it said last"),
    both(
        Cmd::Screen,
        "screen",
        r"\d*",
        "!screen [n] - its screen, n <= 200 lines",
    ),
    both(Cmd::Stop, "stop", "", "!stop - interrupt what it is doing"),
    Command {
        cmd: Cmd::Exit,
        name: "exit",
        spoken: None,
        main: Some("!exit - quit the agent and close its pane (asks first)"),
        own: Some("!exit - quit the agent and close its pane (asks first)"),
    },
    both(
        Cmd::Away,
        "away",
        "(?:on|off)?",
        "!away [on|off] - every agent posts here when it stops or asks",
    ),
    both(
        Cmd::Here,
        "here",
        "",
        "!here - only answers to your messages come here",
    ),
    Command {
        cmd: Cmd::Speak,
        name: "speak",
        spoken: None,
        main: Some(
            "!speak [on|off|voice] - speak each answer, none, or the answer to a voice message",
        ),
        own: Some(
            "!speak [on|off|voice] - speak each answer, none, or the answer to a voice message",
        ),
    },
    Command {
        cmd: Cmd::Transcript,
        name: "transcript",
        spoken: None,
        main: Some(
            "!transcript [on|off] - show the text of each voice message, or only of keys and commands",
        ),
        own: Some(
            "!transcript [on|off] - show the text of each voice message, or only of keys and commands",
        ),
    },
    both(
        Cmd::Listen,
        "listen",
        "(?:open|keyword)",
        "!listen [open|keyword] - in a call, hear all you say, or only after the keyword of the agent",
    ),
    both(Cmd::Help, "help", "", "!help - this text"),
];

/// The words that, alone in an utterance, set the mode of a call: to
/// keyword mode, and to open, after punctuation and capitals go.
static KEYWORD_MODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:please )?(?:listen keyword|keyword (?:mode|on|only)|(?:(?:change|set|switch)(?: it| the (?:options?|mode|settings?))? )?(?:so )?(?:that )?(?:you )?(?:need|require|use) a keyword)(?: please)?$",
    )
    .expect("a valid pattern")
});
static OPEN_MODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:please )?(?:listen open|open (?:mic|microphone)|keyword off|no keyword|you (?:do not|dont) need a keyword(?: anymore)?|listen to everything)(?: please)?$",
    )
    .expect("a valid pattern")
});
/// The words that, alone in an utterance, close the window of keyword mode
static END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:thanks|thank you) )?(?:thats all|that is all|go to sleep|stop listening)$")
        .expect("a valid pattern")
});

/// `heard` in lower case, without punctuation, one space between words.
fn cleaned(heard: &str) -> String {
    static NOISE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[^\w\s:-]").expect("a valid pattern"));
    let lower = NOISE.replace_all(heard, "").to_lowercase();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when all of `heard` asks to close the window of keyword mode.
#[must_use]
pub fn end_phrase(heard: &str) -> bool {
    END.is_match(&cleaned(heard))
}

/// Other names of commands, and the command each stands for.
const ALIASES: [(&str, &str); 4] = [
    ("list", "agents"),
    ("unchat", "leave"),
    ("afk", "away"),
    ("back", "here"),
];

/// A command by its name or alias.
#[must_use]
pub fn command(word: &str) -> Option<&'static Command> {
    let name = ALIASES
        .iter()
        .find(|(alias, _)| *alias == word)
        .map_or(word, |(_, name)| name);
    COMMANDS.iter().find(|c| c.name == name)
}

/// What to use in `place` instead of `word`, a name that is not a command
/// but reads like one.
#[must_use]
pub fn instead(word: &str, place: Place) -> Option<&'static str> {
    Some(match (word, place) {
        ("close" | "kill", Place::Main) => {
            "!exit ends the agent, !leave <name> closes its own chat."
        }
        ("close" | "kill", Place::Own) => "!leave closes this chat, !exit ends the agent.",
        ("auto", _) => "!here turns away off.",
        ("dm" | "spawn", Place::Main) => "!chat gives an agent its own chat.",
        ("dm" | "spawn", Place::Own) => "!chat in the main chat gives an agent its own chat.",
        _ => return None,
    })
}

/// The command that works in `place`, is set up, and `word` is a slip of:
/// the nearest within two edits, and at most half its letters.
#[must_use]
pub fn suggest(word: &str, place: Place, setup: Setup) -> Option<&'static str> {
    let most = (word.chars().count() / 2).min(2);
    COMMANDS
        .iter()
        .filter(|c| c.help(place).is_some() && c.cmd.set_up(setup))
        .map(|c| (edits(word, c.name), c.name))
        .filter(|(n, _)| *n <= most)
        .min_by_key(|(n, _)| *n)
        .map(|(_, name)| name)
}

/// The Levenshtein distance between two words.
#[must_use]
pub fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (diagonal + usize::from(x != *y))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// The commands of a chat that are set up.
#[must_use]
pub fn helps(place: Place, setup: Setup) -> String {
    COMMANDS
        .iter()
        .filter(|c| c.cmd.set_up(setup))
        .filter_map(|c| c.help(place))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Characters of a reaction key at most
pub const KEY_MAX: usize = 32;

/// True for a character that turns the direction of the text around it:
/// an embedding, override or isolate.
#[must_use]
pub fn direction_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// True for a reaction key that is an emoji, not text: at most `KEY_MAX`
/// characters, no control character, no direction control, no whitespace,
/// no letter of any script, and at least one character beyond ASCII.
#[must_use]
pub fn emoji(key: &str) -> bool {
    key.chars().count() <= KEY_MAX
        && !key.is_ascii()
        && !key.chars().any(|c| {
            c.is_control() || direction_control(c) || c.is_whitespace() || c.is_alphabetic()
        })
}

/// The reaction that stands for the number `n`, 1 to 9: its keycap.
#[must_use]
pub fn keycap(n: usize) -> String {
    format!("{n}\u{fe0f}\u{20e3}")
}

/// The number a keycap reaction stands for, with or without U+FE0F.
#[must_use]
pub fn number(key: &str) -> Option<&'static str> {
    let digit = key.strip_suffix('\u{20e3}')?;
    let digit = digit.strip_suffix('\u{fe0f}').unwrap_or(digit);
    KEYS[..NUMBER_KEYS].iter().find(|k| **k == digit).copied()
}

/// The key a reaction stands for: a keycap its number, a thumbs-up of any
/// skin tone the first option.
#[must_use]
pub fn reaction(key: &str) -> Option<&'static str> {
    let bare: String = key
        .chars()
        .filter(|c| *c != '\u{fe0f}' && !('\u{1F3FB}'..='\u{1F3FF}').contains(c))
        .collect();
    (bare == THUMBS_UP).then_some("1").or_else(|| number(key))
}

fn spoken_key(word: &str) -> Option<&'static str> {
    Some(match word {
        "yes" | "yeah" => "y",
        "no" => "n",
        "one" => "1",
        "two" => "2",
        "three" => "3",
        "four" => "4",
        "five" => "5",
        "six" => "6",
        "seven" => "7",
        "eight" => "8",
        "nine" => "9",
        "enter" => "enter",
        "escape" | "cancel" => "esc",
        _ => return None,
    })
}

/// The key a typed answer to a choice on screen names: a key, or a word
/// for one, spaces and trailing punctuation aside.
#[must_use]
pub fn typed_key(text: &str) -> Option<&'static str> {
    let word = text
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_punctuation())
        .trim_end()
        .to_lowercase();
    KEYS.iter()
        .find(|k| **k == word)
        .copied()
        .or_else(|| spoken_key(&word))
}

/// True for a key with a name, such as `esc`: not a number, `y` or `n`.
#[must_use]
pub fn named(key: &str) -> bool {
    KEYS[NAMED_KEYS..].contains(&key)
}

/// A transcript as the owner would have typed it: a short utterance that
/// names a key, after "number" or "option" too, or a command that can be
/// spoken with what it takes, becomes that key or command; anything else
/// stays as heard.
#[must_use]
pub fn spoken(heard: &str) -> String {
    let cleaned = cleaned(heard);
    if KEYWORD_MODE.is_match(&cleaned) {
        return "!listen keyword".into();
    }
    if OPEN_MODE.is_match(&cleaned) {
        return "!listen open".into();
    }
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if let [word] | ["number" | "option", word] = words[..] {
        if let Some(key) = spoken_key(word) {
            return key.into();
        }
        if KEYS.contains(&word) {
            return word.into();
        }
    }
    if let Some((first, rest)) = words.split_first()
        && let Some(entry) = command(first)
        && let Some(takes) = entry.spoken
        && words.len() <= 3
        && Regex::new(&format!("^(?:{takes})$")).is_ok_and(|re| re.is_match(&rest.join(" ")))
    {
        let mut out = vec![format!("!{first}")];
        out.extend(rest.iter().map(|w| (*w).to_owned()));
        return out.join(" ");
    }
    heard.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_hint_names_every_key() {
        for key in KEYS.iter().filter(|k| k.parse::<u8>().is_err()) {
            assert!(KEY_HINT.contains(key), "{key}");
        }
        assert!(KEY_HINT.starts_with("1-9"));
        assert!(help(Setup::default()).contains(KEY_HINT));
    }

    #[test]
    fn help_says_that_edits_and_reactions_reach_the_agent() {
        assert!(help(Setup::default()).ends_with(
            "\n\nAn edit, a deletion or a reaction of yours on a message reaches its agent."
        ));
    }

    #[test]
    fn help_tells_only_of_what_is_set_up() {
        let none = Setup::default();
        let all = Setup {
            transcribe: true,
            speak: true,
            calls: Calls::Keyword,
        };
        let calls = Setup {
            calls: Calls::On,
            ..none
        };
        for place in [Place::Main, Place::Own] {
            assert!(!helps(place, calls).contains("!listen"));
            assert!(helps(place, all).contains("\n!listen [open|keyword] - "));
            assert!(!helps(place, none).contains("!speak"));
            assert!(!helps(place, none).contains("!transcript"));
            assert!(helps(place, all).contains("\n!speak [on|off|voice] - "));
            assert!(helps(place, all).contains("\n!transcript [on|off] - "));
        }
        for text in [help(none), own_help("a", none)] {
            assert!(!text.contains("voice"), "{text}");
        }
        let voice = " A voice message counts as written. I show its text when it \
                     became a key or a command, or always after !transcript on. \
                     Call this chat to talk to the agent by voice.";
        assert!(help(all).contains(&format!("goes to it too.{voice}\n\n")));
        assert!(own_help("a", all).contains(&format!("main chat.{voice} !leave")));
    }

    #[test]
    fn spoken_attach_takes_one_word_and_new_is_not_spoken() {
        assert_eq!(spoken("New tests, please."), "New tests, please.");
        assert_eq!(spoken("Attach the parser one."), "Attach the parser one.");
        assert_eq!(spoken("New beta."), "New beta.");
        assert_eq!(spoken("Attach repo."), "!attach repo");
        assert_eq!(spoken("New."), "New.");
        assert_eq!(spoken("Attach."), "!attach");
        assert_eq!(spoken("Auto."), "Auto.");
        assert_eq!(spoken("Back."), "!back");
        assert_eq!(spoken("Away off."), "!away off");
        assert_eq!(spoken("Away, please."), "Away, please.");
    }

    #[test]
    fn spoken_mode_change_is_only_a_whole_utterance() {
        for form in [
            "Listen keyword.",
            "Keyword mode.",
            "Keyword mode, please.",
            "Keyword on.",
            "Keyword only!",
            "Please change the settings so that you need a keyword.",
            "Switch the mode so you require a keyword.",
            "Set it so that you use a keyword",
            "You need a keyword.",
            "Need a keyword.",
        ] {
            assert_eq!(spoken(form), "!listen keyword", "{form}");
        }
        for form in [
            "Listen open.",
            "Open mic.",
            "Open microphone.",
            "Open microphone, please.",
            "Keyword off.",
            "No keyword.",
            "You do not need a keyword.",
            "You don't need a keyword anymore.",
            "Listen to everything.",
        ] {
            assert_eq!(spoken(form), "!listen open", "{form}");
        }
        for near in [
            "Explain how the keyword works.",
            "Keyword mode is broken in the parser.",
            "Open the microphone settings file.",
            "Does it need a keyword file?",
            "Listen to the logs and fix it.",
        ] {
            assert_eq!(spoken(near), near);
        }
    }

    #[test]
    fn end_phrase_is_only_a_whole_utterance() {
        for phrase in [
            "That's all.",
            "Thanks, that's all.",
            "Thank you, that is all!",
            "Go to sleep.",
            "Stop listening.",
        ] {
            assert!(end_phrase(phrase), "{phrase}");
        }
        for near in ["That's all for the tests, run them.", "Stop the server."] {
            assert!(!end_phrase(near), "{near}");
        }
    }

    #[test]
    fn spoken_number_or_option_is_its_key() {
        assert_eq!(spoken("Number two."), "2");
        assert_eq!(spoken("Option 1"), "1");
        assert_eq!(spoken("Number two, please."), "Number two, please.");
        assert_eq!(spoken("Option."), "Option.");
    }

    #[test]
    fn typed_answer_names_a_key() {
        for (typed, key) in [
            ("2.", Some("2")),
            ("y ", Some("y")),
            ("Yes!", Some("y")),
            (" No.", Some("n")),
            ("Esc", Some("esc")),
            ("two", Some("2")),
            ("yes please", None),
            ("...", None),
        ] {
            assert_eq!(typed_key(typed), key, "{typed}");
        }
    }

    #[test]
    fn emoji_is_not_text() {
        for key in [
            "\u{1F440}",
            "\u{2705}",
            "\u{2764}\u{fe0f}",
            "1\u{fe0f}\u{20e3}",
            "\u{1F1EB}\u{1F1EE}",
            "\u{1F468}\u{200d}\u{1F469}\u{200d}\u{1F467}",
            "\u{1F44D}\u{1F3FD}",
        ] {
            assert!(emoji(key), "{key}");
        }
        for key in [
            "",
            "LGTM",
            "+1",
            "\u{1F440}x",
            "\u{1F440} ",
            "\u{1F440}\u{a0}",
            "\u{1b}\u{1F440}",
            "\u{1F440}\n",
            &"\u{1F440}".repeat(33),
            "\u{434}\u{430}",
            "\u{597d}\u{7684}",
            "\u{e9}",
            "\u{202e}\u{1F440}",
            "\u{2066}\u{1F440}",
        ] {
            assert!(!emoji(key), "{key:?}");
        }
        assert!(emoji(&"\u{1F440}".repeat(32)));
    }

    #[test]
    fn thumbs_up_of_any_skin_tone_picks() {
        for tone in '\u{1F3FB}'..='\u{1F3FF}' {
            assert_eq!(reaction(&format!("{THUMBS_UP}{tone}")), Some("1"));
        }
        assert_eq!(reaction("\u{1F44D}\u{fe0f}"), Some("1"));
        assert_eq!(reaction("\u{1F44E}\u{1F3FD}"), None);
        assert_eq!(reaction("\u{1F3FD}"), None);
    }

    #[test]
    fn keycap_picks_its_number() {
        for n in 1..=9 {
            assert_eq!(reaction(&keycap(n)), Some(KEYS[n - 1]));
            assert_eq!(reaction(&format!("{n}\u{20e3}")), Some(KEYS[n - 1]));
        }
        for key in [
            "0\u{fe0f}\u{20e3}",
            "0\u{20e3}",
            "y\u{20e3}",
            "#\u{fe0f}\u{20e3}",
            "2",
            "2\u{fe0f}",
            "\u{20e3}",
            "22\u{20e3}",
            "2\u{fe0f}\u{fe0f}\u{20e3}",
        ] {
            assert_eq!(reaction(key), None, "{key:?}");
        }
    }

    #[test]
    fn slip_of_a_command_is_named() {
        let none = Setup::default();
        assert_eq!(suggest("atach", Place::Main, none), Some("attach"));
        assert_eq!(suggest("stpo", Place::Main, none), Some("stop"));
        assert_eq!(suggest("bakc", Place::Main, none), None);
        assert_eq!(suggest("x", Place::Main, none), None);
        assert_eq!(suggest("banana", Place::Main, none), None);
        assert_eq!(suggest("atach", Place::Own, none), None);
        assert_eq!(suggest("speek", Place::Main, none), None);
        let speak = Setup {
            speak: true,
            ..none
        };
        assert_eq!(suggest("speek", Place::Main, speak), Some("speak"));
        assert_eq!(edits("kitten", "sitting"), 3);
    }
}
