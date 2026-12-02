//! Texts as quotes and as words to look for, a batch with its edits folded
//! in, and the failures that may pass.

use crate::Error;
use crate::commands::direction_control;
use crate::matrix::{Inbound, What};

/// Lines and characters of a quote at most
const QUOTE_LINES: usize = 5;
const QUOTE_CHARS: usize = 500;

/// A text as words to look for: without control characters, direction
/// controls and the markers of a quote, in lower case, with each run of
/// whitespace as one space.
pub(super) fn plain_words(text: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| c.is_whitespace() || !(c.is_control() || direction_control(*c)))
        .collect();
    text.lines()
        .map(|line| line.strip_prefix('>').unwrap_or(line))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The start of a text as a quote: `QUOTE_LINES` lines and `QUOTE_CHARS`
/// characters at most, with `…` when cut, each line after `> `. Each kind
/// of line break splits a line and a tab is a space; other control
/// characters and the controls of text direction are left out, so that a
/// quote stays a quote in the agent's terminal.
pub(super) fn quoted(text: &str) -> String {
    let clean: String = text
        .replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
            '\t' => ' ',
            c => c,
        })
        .filter(|c| *c == '\n' || !(c.is_control() || direction_control(*c)))
        .collect();
    let lines: Vec<&str> = clean.trim().lines().collect();
    let mut out = lines[..lines.len().min(QUOTE_LINES)].join("\n");
    let mut cut = lines.len() > QUOTE_LINES;
    if out.chars().count() > QUOTE_CHARS {
        out = out.chars().take(QUOTE_CHARS).collect();
        cut = true;
    }
    if cut {
        out.push('\u{2026}');
    }
    if out.is_empty() {
        return out;
    }
    out.split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Folds an edit of a text in the same batch into that text, so that the
/// agent gets the text once, as edited. A command and an edit into one stay
/// apart.
pub(super) fn fold_edits(batch: &mut Vec<Inbound>) {
    let mut i = 0;
    while i < batch.len() {
        let folded = match &batch[i].what {
            What::Edit { target, text } if !text.starts_with('!') => batch[..i]
                .iter()
                .position(|ev| {
                    ev.id.as_deref() == Some(target)
                        && matches!(&ev.what, What::Text(old) if !old.starts_with('!'))
                })
                .map(|j| (j, text.clone())),
            _ => None,
        };
        match folded {
            Some((j, text)) => {
                batch[j].what = What::Text(text);
                batch.remove(i);
            }
            None => i += 1,
        }
    }
}

/// True for a failure that may pass: no answer, or a 5xx answer.
pub(in crate::bot) fn transient(err: &Error) -> bool {
    matches!(err, Error::Transport(_) | Error::Http { status: 500.., .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_splits_at_each_line_break() {
        for sep in [
            "\n", "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            assert_eq!(quoted(&format!("a{sep}b")), "> a\n> b", "{sep:?}");
        }
    }

    #[test]
    fn quote_drops_control_characters() {
        assert_eq!(quoted("x\u{1b}[201~y\u{7}\tz"), "> x[201~y z");
        assert_eq!(quoted("a\u{202a}\u{202e}b\u{2066}\u{2069}c"), "> abc");
    }

    #[test]
    fn quote_is_cut_to_five_lines() {
        assert_eq!(quoted("1\n2\n3\n4\n5"), "> 1\n> 2\n> 3\n> 4\n> 5");
        assert_eq!(
            quoted("1\n2\n3\n4\n5\n6"),
            "> 1\n> 2\n> 3\n> 4\n> 5\u{2026}"
        );
        assert_eq!(
            quoted(&"a".repeat(501)),
            format!("> {}\u{2026}", "a".repeat(500))
        );
    }

    #[test]
    fn quote_skips_blank_lines_at_the_start() {
        assert_eq!(quoted("\n\n  \nhi"), "> hi");
        assert_eq!(quoted(""), "");
        assert_eq!(quoted("\u{1b}\n"), "");
    }
}
