//! Text as the chat shows it.

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;

use crate::kind::Question;

/// Bytes. A long text goes out in parts of about `CHUNK` bytes of body and
/// HTML together, each at most `EVENT_MAX`; an event may hold 65536 in all
pub const CHUNK: usize = 16000;
pub const EVENT_MAX: usize = 30000;
/// Room a cut leaves for the fence it closes
const FENCE_ROOM: usize = 16;
/// The line under a question of the agent, which takes a written answer too
const TAP_HINT: &str = "Tap a number, or write your answer.";

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// Text escaped for HTML, quotes too.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
    out
}

static HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^#{1,6} +(.+)$"));
static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[([^\]\n]+)\]\((https?://[^)\s<]+)\)"));
static CODE: LazyLock<Regex> = LazyLock::new(|| re(r"`([^`\n]+)`"));
static BOLD: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*(.+?)\*\*"));
static BOLD_ITALIC: LazyLock<Regex> =
    LazyLock::new(|| re(r"\*\*\*([^*\s](?:[^*\n]*?[^*\s])?)\*\*\*"));
static STAR_ITALIC: LazyLock<Regex> = LazyLock::new(|| re(r"\*([^*\s](?:[^*\n]*?[^*\s])?)\*"));
/// `_` inside a word, as in `snake_case`, is no mark
static UNDER_ITALIC: LazyLock<Regex> =
    LazyLock::new(|| re(r"(^|[^\w])_([^_\s](?:[^_\n]*?[^_\s])?)_($|[^\w])"));
/// A code span in prose while the rest is changed, by its number
static SPAN: LazyLock<Regex> = LazyLock::new(|| re(r"\x00(\d+)\x00"));
/// An address in prose or in a link; punctuation after it is no part of it
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| re(r#"https?://[^\s<>")]*[^\s<>")*_.,;:!?]"#));
/// An address in prose while its marks are changed, by its number
static ADDRESS_SPAN: LazyLock<Regex> = LazyLock::new(|| re(r"\x01(\d+)\x01"));

/// The host of a URL, its port too, without who logs in.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..end].rsplit('@').next().unwrap_or_default()
}

/// Prose with its code spans set aside, `change` made, and the spans put
/// back as `wrap` gives them.
fn around_code(
    prose: &str,
    change: impl FnOnce(&str) -> String,
    wrap: impl Fn(&str) -> String,
) -> String {
    let mut spans = Vec::new();
    let marked = CODE.replace_all(prose, |c: &regex::Captures| {
        spans.push(wrap(&c[1]));
        format!("\x00{}\x00", spans.len() - 1)
    });
    let changed = change(&marked);
    SPAN.replace_all(&changed, |c: &regex::Captures| {
        c[1].parse::<usize>()
            .ok()
            .and_then(|i| spans.get(i).cloned())
            .unwrap_or_default()
    })
    .into_owned()
}

/// The code of a message that is one code block and nothing else,
/// without its fence and the language after it.
fn lone_code(text: &str) -> Option<&str> {
    let inner = text.trim().strip_prefix("```")?.strip_suffix("```")?;
    if inner.contains("```") {
        return None;
    }
    let code = inner.split_once('\n').map_or(inner, |(_, code)| code);
    Some(code.strip_suffix('\n').unwrap_or(code)).filter(|code| !code.is_empty())
}

/// Bold and italic marks of `prose` replaced: `***x***`, `**x**`, then
/// `*x*` and `_x_`, each by its template of the text between. The marks
/// in an address stay.
fn emphasis(prose: &str, bold_italic: &str, bold: &str, italic: &str) -> String {
    let mut addresses = Vec::new();
    let prose = ADDRESS.replace_all(prose, |c: &regex::Captures| {
        addresses.push(c[0].to_owned());
        format!("\x01{}\x01", addresses.len() - 1)
    });
    let prose = BOLD_ITALIC.replace_all(&prose, bold_italic);
    let prose = BOLD.replace_all(&prose, bold);
    let prose = STAR_ITALIC.replace_all(&prose, italic);
    let under = italic.replace("${1}", "${2}");
    let prose = UNDER_ITALIC.replace_all(&prose, format!("${{1}}{under}${{3}}").as_str());
    ADDRESS_SPAN
        .replace_all(&prose, |c: &regex::Captures| {
            c[1].parse::<usize>()
                .ok()
                .and_then(|i| addresses.get(i).cloned())
                .unwrap_or_default()
        })
        .into_owned()
}

/// A message as plain text, for clients that show no HTML: no bold,
/// heading or link marks; code is left as written. A message that is one
/// code block is its code alone: a client copies the plain text.
#[must_use]
pub fn plain(text: &str) -> String {
    if let Some(code) = lone_code(text) {
        return code.to_owned();
    }
    let mut out = String::new();
    for (i, part) in text.split("```").enumerate() {
        if i > 0 {
            out.push_str("```");
        }
        if i % 2 == 1 {
            out.push_str(part);
            continue;
        }
        let prose = around_code(
            part,
            |prose| {
                let prose = HEADING.replace_all(prose, "${1}");
                let prose = LINK.replace_all(&prose, |c: &regex::Captures| {
                    if c[1] == c[2] {
                        c[2].to_owned()
                    } else {
                        format!("{} ({})", &c[1], &c[2])
                    }
                });
                emphasis(&prose, "${1}", "${1}", "${1}")
            },
            |code| format!("`{code}`"),
        );
        out.push_str(&prose);
    }
    out
}

/// The little Markdown an agent's answer needs, as Matrix HTML. A link
/// whose text is not its address is followed by its host.
#[must_use]
pub fn md(text: &str) -> String {
    static BULLET: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^( *)[-*] "));
    let mut out = String::new();
    for (i, part) in text.split("```").enumerate() {
        if i % 2 == 1 {
            let code = part.split_once('\n').map_or(part, |(_, body)| body);
            let _ = write!(out, "<pre><code>{}</code></pre>", escape(code));
        } else {
            let prose = escape(part.trim_matches('\n'));
            let prose = HEADING.replace_all(&prose, "<b>${1}</b>");
            let prose = BULLET.replace_all(&prose, |c: &regex::Captures| {
                format!("{}\u{2022} ", "&nbsp;".repeat(c[1].len()))
            });
            let prose = around_code(
                &prose,
                |prose| {
                    let prose = LINK.replace_all(prose, |c: &regex::Captures| {
                        let (label, url) = (&c[1], &c[2]);
                        if label == url {
                            format!("<a href=\"{url}\">{label}</a>")
                        } else {
                            format!("<a href=\"{url}\">{label}</a> ({})", host(url))
                        }
                    });
                    emphasis(
                        &prose,
                        "<b><em>${1}</em></b>",
                        "<b>${1}</b>",
                        "<em>${1}</em>",
                    )
                },
                |code| format!("<code>{code}</code>"),
            );
            out.push_str(&prose.replace('\n', "<br>"));
        }
    }
    out
}

/// What the owner said, as Matrix HTML: in italics, with each word that
/// whisper is unsure of, `[word?]`, upright in bold.
#[must_use]
pub fn transcript(heard: &str) -> String {
    static UNSURE: LazyLock<Regex> = LazyLock::new(|| re(r"\[[^\[\]\s]+\?\]"));
    let mut out = String::new();
    let italic = |out: &mut String, text: &str| {
        if !text.is_empty() {
            let _ = write!(out, "<em>{}</em>", escape(text));
        }
    };
    let mut at = 0;
    for mark in UNSURE.find_iter(heard) {
        italic(&mut out, &heard[at..mark.start()]);
        let _ = write!(out, "<b>{}</b>", escape(mark.as_str()));
        at = mark.end();
    }
    italic(&mut out, &heard[at..]);
    out
}

/// Characters of a voice message at most, before the line that says the
/// rest is in the chat
pub const SPEECH_MAX: usize = 1500;
pub const SPEECH_REST: &str = "The rest is in the chat.";
/// What a voice message says in place of each run of code blocks
const CODE_LEFT_OUT: &str = "Code left out.";

/// A message as a voice says it, and whether the voice leaves out some of
/// what the message holds.
#[derive(Debug, PartialEq)]
pub struct Speech {
    pub said: String,
    /// True when the message holds code, an address or a rest after the cut
    pub left_out: bool,
}

/// A message as a voice message says it, a line for each line of prose:
/// code blocks left out, with a short note in place of each run of them; no
/// marks of code, emphasis, headings, lists or quotes; links as their label,
/// bare addresses left out, and a line that points to the chat for them; a
/// colon before a space as a full stop. A long one
/// is cut at the end of a sentence or line. Empty when there is nothing to
/// say.
#[must_use]
pub fn speech(text: &str) -> Speech {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*(?:#{1,6}|[-*+]|\d+[.)]|>)(?:[ \t]+|$)"));
    static URL: LazyLock<Regex> = LazyLock::new(|| re(r"<?https?://[^\s>]+>?"));
    static UNDERSCORE: LazyLock<Regex> = LazyLock::new(|| re(r"(^|\s)_+|_+(\s|[.,;:!?]|$)"));
    let mut lines: Vec<String> = Vec::new();
    let mut left_out = false;
    let mut addresses = 0;
    for (i, part) in text.split("```").enumerate() {
        if i % 2 == 1 {
            left_out = true;
            if lines.last().is_none_or(|line| line != CODE_LEFT_OUT) {
                lines.push(CODE_LEFT_OUT.into());
            }
            continue;
        }
        addresses += URL.find_iter(part).count();
        let prose = LINK.replace_all(part, "${1}");
        let prose = URL.replace_all(&prose, "");
        let prose = prose.replace(['`', '*'], "");
        for line in prose.lines() {
            let line = MARK.replace(line, "");
            let line = UNDERSCORE.replace_all(&line, "${1}${2}");
            let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if line.chars().any(char::is_alphanumeric) {
                lines.push(line);
            }
        }
    }
    left_out |= addresses > 0;
    if lines.iter().all(|line| line == CODE_LEFT_OUT) {
        return Speech {
            said: String::new(),
            left_out,
        };
    }
    match addresses {
        0 => {}
        1 => lines.push("The link is in the chat.".into()),
        _ => lines.push("The links are in the chat.".into()),
    }
    let said = colons_as_stops(&lines.join("\n"));
    if said.chars().count() <= SPEECH_MAX {
        return Speech { said, left_out };
    }
    let head: String = said.chars().take(SPEECH_MAX).collect();
    let next = said[head.len()..].chars().next();
    let sentence = head
        .char_indices()
        .zip(head.chars().skip(1).map(Some).chain([next]))
        .filter(|((_, c), after)| {
            *c == '\n' || (".!?".contains(*c) && after.is_none_or(char::is_whitespace))
        })
        .map(|((i, c), _)| i + c.len_utf8())
        .last();
    let end = sentence
        .or_else(|| head.rfind(char::is_whitespace))
        .unwrap_or(head.len());
    Speech {
        said: format!("{}\n{SPEECH_REST}", head[..end].trim_end()),
        left_out: true,
    }
}

/// `said` with each colon before whitespace a full stop, and the letter
/// after it a capital: Phonon misspeaks the words right after a colon.
fn colons_as_stops(said: &str) -> String {
    let mut out = String::with_capacity(said.len());
    let mut chars = said.chars().peekable();
    let mut capital = false;
    while let Some(c) = chars.next() {
        if c == ':' && chars.peek().is_some_and(|next| next.is_whitespace()) {
            out.push('.');
            capital = true;
        } else if capital && !c.is_whitespace() {
            out.extend(c.to_uppercase());
            capital = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Bytes of a message as body and HTML.
#[must_use]
pub fn size(text: &str) -> usize {
    text.len() + md(text).len()
}

/// Bytes of a screen posted as a `<pre>` block, body and HTML.
#[must_use]
pub fn screen_size(text: &str) -> usize {
    text.len() + escape(text).len() + "\n\n<pre></pre>".len()
}

/// A text in pieces of at most `EVENT_MAX` bytes under `cost`, cut at a
/// line end when one is near.
#[must_use]
pub fn cut(text: &str, cost: fn(&str) -> usize) -> Vec<String> {
    pieces(text, cost, false)
}

/// `cut`; with `fence`, a cut inside a code fence closes and reopens it.
fn pieces(text: &str, cost: fn(&str) -> usize, fence: bool) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut text = text.to_owned();
    while cost(&text) > EVENT_MAX {
        let chars: Vec<char> = text.chars().collect();
        let mut n = chars.len();
        while cost(&chars[..n].iter().collect::<String>()) > EVENT_MAX - FENCE_ROOM {
            n /= 2;
        }
        if let Some(line) = chars[..n].iter().rposition(|&c| c == '\n')
            && line > n / 2
        {
            n = line + 1;
        }
        let mut head: String = chars[..n].iter().collect();
        let mut rest: String = chars[n..].iter().collect();
        if fence && !head.matches("```").count().is_multiple_of(2) {
            head.push_str("\n```");
            rest = format!("```\n{rest}");
        }
        pieces.push(head);
        text = rest;
    }
    pieces.push(text);
    pieces
}

/// A long text in pieces of at most `EVENT_MAX` bytes, split at paragraph
/// breaks, inside a code fence only when it does not fit.
#[must_use]
pub fn chunks(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    for para in text.split("\n\n") {
        let longer = if current.is_empty() {
            para.to_owned()
        } else {
            format!("{current}\n\n{para}")
        };
        if size(&longer) > CHUNK
            && !current.is_empty()
            && current.matches("```").count().is_multiple_of(2)
        {
            parts.push(std::mem::replace(&mut current, para.to_owned()));
        } else {
            current = longer;
        }
    }
    parts.push(current);
    parts
        .iter()
        .flat_map(|part| pieces(part, size, true))
        .collect()
}

/// Questions of the agent with their options numbered.
#[must_use]
pub fn render(questions: &[Question]) -> String {
    let mut out = Vec::new();
    for q in questions {
        let mut lines = vec![format!("**{}**", q.question)];
        for (i, option) in q.options.iter().enumerate() {
            match option.description.as_deref().filter(|d| !d.is_empty()) {
                Some(about) => lines.push(format!("{}. {} - {about}", i + 1, option.label)),
                None => lines.push(format!("{}. {}", i + 1, option.label)),
            }
        }
        out.push(lines.join("\n"));
    }
    if questions.len() > 1 || questions.first().is_some_and(|q| q.multi_select) {
        out.push(
            "Several answers are needed. Send one key at a time: up or down to move, \
             space to tick, enter to confirm. !screen shows where you are."
                .into(),
        );
    } else {
        out.push(TAP_HINT.into());
    }
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_answer_is_split() {
        let text = ["a", "b", "c"].map(|p| p.repeat(5000)).join("\n\n");
        assert_eq!(
            chunks(&text),
            ["a", "b", "c"].map(|p| p.repeat(5000)).to_vec()
        );
        let fenced = format!("```\n{}\n\n{}\n```", "x".repeat(5000), "y".repeat(5000));
        assert_eq!(chunks(&fenced), vec![fenced.clone()]);
        assert_eq!(chunks(""), vec![String::new()]);
    }

    #[test]
    fn transcript_is_italic_with_unsure_words_upright() {
        assert_eq!(transcript("run it"), "<em>run it</em>");
        assert_eq!(
            transcript("[Vladow?], [is?] it <b>*x*</b>?"),
            "<b>[Vladow?]</b><em>, </em><b>[is?]</b><em> it &lt;b&gt;*x*&lt;/b&gt;?</em>"
        );
        assert_eq!(transcript("[a b?] [?]"), "<em>[a b?] [?]</em>");
        assert_eq!(transcript(""), "");
    }

    #[test]
    fn markdown() {
        assert_eq!(
            md("**a** `b<c`\nd\n```sh\nx > y\n```\ne"),
            "<b>a</b> <code>b&lt;c</code><br>d<pre><code>x &gt; y\n</code></pre>e"
        );
    }

    #[test]
    fn markdown_headings_bullets_and_links() {
        assert_eq!(
            md("## Plan\n- one\n* two\n**bold**\n\
                [docs](https://e.org/?a=1&b=\"2\")\n\
                [x](javascript:alert(1))"),
            "<b>Plan</b><br>• one<br>• two<br><b>bold</b><br>\
             <a href=\"https://e.org/?a=1&amp;b=&quot;2&quot;\">docs</a> (e.org)<br>\
             [x](javascript:alert(1))"
        );
    }

    #[test]
    fn link_text_is_followed_by_its_host() {
        for shown in [
            "https://good.example",
            "www.good.example",
            "good.example/a",
            "HTTPS://good.example",
            "github.com",
            " good.example/a",
        ] {
            assert_eq!(
                md(&format!("[{shown}](https://evil.example)")),
                format!("<a href=\"https://evil.example\">{shown}</a> (evil.example)")
            );
        }
        assert_eq!(
            md("[`good.example/a`](https://evil.example)"),
            "<a href=\"https://evil.example\"><code>good.example/a</code></a> (evil.example)"
        );
        assert_eq!(
            md("[**good.example/a**](https://evil.example)"),
            "<a href=\"https://evil.example\"><b>good.example/a</b></a> (evil.example)"
        );
        assert_eq!(
            md("[https://x.example](https://x.example) [the docs](https://x.example)"),
            "<a href=\"https://x.example\">https://x.example</a> \
             <a href=\"https://x.example\">the docs</a> (x.example)"
        );
        assert_eq!(
            md("[a](https://me@evil.example:8443/x) [b](http://evil.example?q#h)"),
            "<a href=\"https://me@evil.example:8443/x\">a</a> (evil.example:8443) \
             <a href=\"http://evil.example?q#h\">b</a> (evil.example)"
        );
    }

    #[test]
    fn plain_text_has_no_marks() {
        assert_eq!(
            plain(
                "## Plan\n**repo** is done: [docs](https://e.org/a) \
                 [https://e.org](https://e.org) [good.example/a](https://evil.example)\n\
                 `a**b**c` and **x**\n```\n**kept**\n```\n- one"
            ),
            "Plan\nrepo is done: docs (https://e.org/a) https://e.org good.example/a (https://evil.example)\n\
             `a**b**c` and x\n```\n**kept**\n```\n- one"
        );
    }

    #[test]
    fn plain_bold_spans_a_code_span() {
        assert_eq!(plain("**a `b` c** `**d**`"), "a `b` c `**d**`");
    }

    #[test]
    fn markdown_italics() {
        assert_eq!(
            md("*one* and _two_, ***three*** and *a b*"),
            "<em>one</em> and <em>two</em>, <b><em>three</em></b> and <em>a b</em>"
        );
        assert_eq!(
            md("snake_case_name, 2 * 3 * 4, a * b, `*x*` and _x_y"),
            "snake_case_name, 2 * 3 * 4, a * b, <code>*x*</code> and _x_y"
        );
        assert_eq!(md("* item *one*"), "• item <em>one</em>");
        assert_eq!(
            plain("*one* _two_ ***three*** snake_case_name"),
            "one two three snake_case_name"
        );
    }

    #[test]
    fn address_keeps_its_marks() {
        assert_eq!(
            md("[x](https://e.org/_a_/) **[y](https://e.org/*b*/)** https://e.org/_c_"),
            "<a href=\"https://e.org/_a_/\">x</a> (e.org) \
             <b><a href=\"https://e.org/*b*/\">y</a> (e.org)</b> https://e.org/_c_"
        );
        assert_eq!(
            plain("[x](https://e.org/_a_/) _https://e.org_ **https://e.org/a**"),
            "x (https://e.org/_a_/) https://e.org https://e.org/a"
        );
    }

    #[test]
    fn code_span_keeps_its_markup() {
        assert_eq!(md("`a**b**c`"), "<code>a**b**c</code>");
        assert_eq!(
            md("`[x](https://e.org)` **a `b` c**"),
            "<code>[x](https://e.org)</code> <b>a <code>b</code> c</b>"
        );
    }

    #[test]
    fn empty_fence_shows_no_language() {
        assert_eq!(md("```rust\n```"), "<pre><code></code></pre>");
        assert_eq!(md("```x```"), "<pre><code>x</code></pre>");
    }

    #[test]
    fn lone_code_block_is_its_code_as_plain_text() {
        let code = "echo \\$HOME *a* _b_ \\\\\n  git -C /x push";
        for text in [
            format!("```sh\n{code}\n```"),
            format!("\n```\n{code}\n```\n"),
        ] {
            assert_eq!(plain(&text), code, "{text}");
            assert_eq!(
                md(&text),
                format!("<pre><code>{}\n</code></pre>", escape(code))
            );
        }
        assert_eq!(plain("```x```"), "x");
        for text in [
            "Run:\n```\nls\n```",
            "```\nls\n```\nThen wait.",
            "```\na\n```\n```\nb\n```",
            "```rust\n```",
            "```\nopen",
        ] {
            assert_eq!(plain(text), text, "{text}");
        }
    }

    #[test]
    fn nested_list_keeps_its_depth() {
        assert_eq!(md("- a\n  - b"), "• a<br>&nbsp;&nbsp;• b");
    }

    #[test]
    fn long_code_block_is_closed_and_reopened() {
        let code = format!("```sh\n{}```", "echo hello world\n".repeat(4000));
        let parts = chunks(&code);
        assert!(parts.len() > 1);
        for part in &parts {
            assert_eq!(part.matches("```").count() % 2, 0);
            assert!(size(part) <= EVENT_MAX);
        }
        assert_eq!(parts.concat().matches("echo hello world").count(), 4000);
    }

    #[test]
    fn random_texts_split_into_events_that_fit() {
        let atoms = [
            "word ",
            "ä",
            &"€".repeat(30),
            "<",
            "&",
            "\"",
            "\n",
            "\n\n",
            "```",
            "```sh\n",
            "`x`",
            "**b**",
            "- item\n",
            &"x".repeat(400),
        ];
        let mut seed: u64 = 7;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).expect("below n")
        };
        let bare = |s: &str| {
            s.chars()
                .filter(|c| !"`\n ".contains(*c))
                .collect::<String>()
        };
        for _ in 0..40 {
            let len = 1 + next(899);
            let text: String = (0..len).map(|_| atoms[next(atoms.len())]).collect();
            let pieces = chunks(&text);
            for piece in &pieces {
                assert!(size(piece) <= EVENT_MAX);
                if text.matches("```").count().is_multiple_of(2) {
                    assert!(piece.matches("```").count().is_multiple_of(2));
                }
            }
            assert_eq!(bare(&pieces.concat()), bare(&text));
        }
    }

    #[test]
    fn speech_leaves_out_code_and_marks() {
        let text = "# Result\n\nThe **fix** is in `src/app.rs`:\n\n```rust\nfn main() {}\n```\n\n```\nmore\n```\n\n- one _thing_\n- two\n1. three\n> quoted\n\nSee [the docs](https://example.org/docs) or https://example.org/raw.";
        assert_eq!(
            speech(text).said,
            "Result\nThe fix is in src/app.rs.\nCode left out.\none thing\ntwo\nthree\nquoted\nSee the docs or\nThe links are in the chat."
        );
        assert_eq!(
            speech("a ```x``` b ```y``` c").said,
            "a\nCode left out.\nb\nCode left out.\nc"
        );
        assert_eq!(speech("Use snake_case here.").said, "Use snake_case here.");
    }

    #[test]
    fn speech_that_drops_a_link_says_it_is_in_the_chat() {
        for (text, said) in [
            (
                "See [the docs](https://example.org/docs).",
                "See the docs.\nThe link is in the chat.",
            ),
            (
                "See <https://example.org/raw>.",
                "See .\nThe link is in the chat.",
            ),
            ("All tests pass.", "All tests pass."),
        ] {
            assert_eq!(speech(text).said, said, "{text:?}");
        }
        assert_eq!(SPEECH_REST, "The rest is in the chat.");
    }

    #[test]
    fn speech_says_a_colon_before_a_space_as_a_full_stop() {
        assert_eq!(
            speech("My mistake: the bag isn't in.\nNote:\nÄiti: 10:30, a::b, x:y").said,
            "My mistake. The bag isn't in.\nNote.\nÄiti. 10:30, a::b, x:y"
        );
    }

    #[test]
    fn speech_of_nothing_speakable_is_empty() {
        for text in [
            "",
            "```\ncode\n```",
            "https://example.org\n---",
            "> \n\n***",
        ] {
            assert_eq!(speech(text).said, "", "{text:?}");
        }
    }

    #[test]
    fn long_speech_ends_at_a_sentence() {
        let sentence = "This sentence has exactly fifty characters in it. ";
        let text = sentence.repeat(40);
        let said = speech(&text).said;
        let rest = format!("\n{SPEECH_REST}");
        let head = said.strip_suffix(&rest).expect("the rest is pointed to");
        assert!(head.ends_with("in it."), "{head:?}");
        assert!(head.chars().count() <= SPEECH_MAX);
        assert!(head.chars().count() > SPEECH_MAX - sentence.len());
        let words = "word ".repeat(400);
        let said = speech(&words).said;
        assert!(said.ends_with(&format!("word{rest}")), "{said:?}");
        assert_eq!(
            speech(&sentence.repeat(30)).said,
            sentence.repeat(30).trim_end()
        );
    }

    #[test]
    fn speech_says_what_it_leaves_out() {
        let sentence = "This sentence has exactly fifty characters in it. ";
        for (text, left_out) in [
            ("All tests pass. The `fix` is **in**.", false),
            ("Done.\n\n```\nls\n```", true),
            ("```\nls\n```", true),
            ("See [the docs](https://example.org/docs).", true),
            ("See https://example.org/raw.", true),
            ("See <https://example.org/raw>.", true),
            (&sentence.repeat(40), true),
            (&sentence.repeat(30), false),
        ] {
            assert_eq!(speech(text).left_out, left_out, "{text:?}");
        }
    }
}
