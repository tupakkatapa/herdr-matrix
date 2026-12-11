//! Wakes that an agent sets for itself: a prompt from the machine at the
//! times of a systemd calendar expression. systemd-analyze reads the
//! expression and gives its times.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::bot::MARK;
use crate::commands::direction_control;
use crate::gate::{civil, days};
use crate::process::run_bounded;
use crate::{Error, Result};

/// Wakes of one agent at most
pub const WAKES_MAX: usize = 50;
/// The shortest time between two times of a repeating wake
pub const REPEAT_MIN: Duration = Duration::from_mins(15);
/// Characters of the text of a wake or a status at most
pub const TEXT_MAX: usize = 2000;
/// Characters of the calendar expression of a wake at most
pub const CALENDAR_MAX: usize = 256;
/// Characters of the id of a wake at most
const ID_MAX: usize = 16;
/// The file in a queue of wakes that lists the wakes of its agents
pub const LIST: &str = "wakes.list";
/// The systemd-analyze of the package, else the one on `PATH`
const ANALYZE: &str = match option_env!("HERDR_MATRIX_SYSTEMD_ANALYZE") {
    Some(path) => path,
    None => "systemd-analyze",
};
/// The time systemd-analyze has
const ANALYZE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bytes of the output of systemd-analyze at most
const ANALYZE_MAX: u64 = 64 * 1024;

/// How a wake comes: once, at the next time of its expression, or at each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Schedule {
    At,
    Every,
}

impl Schedule {
    /// The word of the command line.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::At => "at",
            Self::Every => "every",
        }
    }
}

/// A wake of the agent working in `cwd`: its text, set at `set`, comes
/// next at `next`. Times are in seconds since the epoch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wake {
    pub id: String,
    pub cwd: String,
    pub schedule: Schedule,
    pub calendar: String,
    pub text: String,
    pub set: f64,
    pub next: f64,
}

/// An entry that the bot refused: its id, why, and when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Refused {
    pub id: String,
    pub why: String,
    pub at: f64,
}

/// What `LIST` holds: the wakes, and the entries refused last.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct List {
    pub wakes: Vec<Wake>,
    pub refused: Vec<Refused>,
}

/// A new id of a wake.
#[must_use]
pub fn new_id() -> String {
    crate::files::random_name()
}

/// True for an id of a wake: letters, digits, `_` and `-`, `ID_MAX` at
/// most.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The text of a wake as the agent's terminal gets it: line breaks as
/// `\n`, and no control character but `\n` and `\t`, and no control of
/// text direction.
#[must_use]
pub fn clean_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || direction_control(*c)))
        .collect()
}

/// A text from an agent, of a wake or a status, as `clean_text` makes
/// it.
///
/// # Errors
/// When the text is empty, longer than `TEXT_MAX` or has a line that
/// starts with the mark of the bot.
pub fn checked_text(text: &str) -> Result<String> {
    let refused = |why: String| Err(Error::Refused(why));
    let text = clean_text(text);
    if text.lines().any(|line| line.trim().starts_with(MARK)) {
        return refused(format!("a line of the text starts with {MARK}"));
    }
    if text.trim().is_empty() {
        return refused("the text is empty".into());
    }
    if text.chars().count() > TEXT_MAX {
        return refused(format!("the text is longer than {TEXT_MAX} characters"));
    }
    Ok(text)
}

/// The first time of a wake by the calendar expression `calendar`, after
/// `now`, as `times` gives the times of an expression after a time, and
/// its text as `clean_text` makes it.
///
/// # Errors
/// When the text is empty, longer than `TEXT_MAX` or has a line that
/// starts with the mark of the bot; when the expression is longer than
/// `CALENDAR_MAX`, none or never comes; when a repeating one comes only
/// once or more often than `REPEAT_MIN`; or when `times` fails.
pub fn check(
    schedule: Schedule,
    calendar: &str,
    text: &str,
    times: &dyn Fn(&str, f64) -> Result<Vec<f64>>,
    now: f64,
) -> Result<(f64, String)> {
    let refused = |why: String| Err(Error::Refused(why));
    let text = checked_text(text)?;
    if calendar.chars().count() > CALENDAR_MAX {
        return refused(format!(
            "the expression is longer than {CALENDAR_MAX} characters"
        ));
    }
    match (schedule, &times(calendar, now)?[..]) {
        (_, []) => refused(format!("{calendar} never comes")),
        (Schedule::Every, [_]) => refused(format!("{calendar} comes once: use wake at")),
        (Schedule::Every, [first, second, ..]) if second - first < REPEAT_MIN.as_secs_f64() => {
            refused(format!(
                "{calendar} comes more often than every {} minutes",
                REPEAT_MIN.as_secs() / 60
            ))
        }
        (_, [first, ..]) => Ok((*first, text)),
    }
}

/// The prompt of a wake that came, due at `due`: `[Wake you set <set>]`
/// and its text, with `due` and `late` when it is late. `local` gives
/// times as the clock of this machine shows them.
#[must_use]
pub fn prompt(wake: &Wake, due: f64, late: bool, local: &dyn Fn(&[f64]) -> Vec<String>) -> String {
    let (times, text) = (local(&[wake.set, due]), &wake.text);
    let shown = |i: usize| {
        times
            .get(i)
            .cloned()
            .unwrap_or_else(|| utc([wake.set, due][i]))
    };
    if late {
        format!("[Wake you set {}, due {}, late] {text}", shown(0), shown(1))
    } else {
        format!("[Wake you set {}] {text}", shown(0))
    }
}

/// The next two times of the calendar expression `calendar` after `base`,
/// by systemd-analyze; none when it never comes. Times are in seconds
/// since the epoch.
///
/// # Errors
/// When systemd-analyze cannot run, or refuses the expression.
pub fn times(calendar: &str, base: f64) -> Result<Vec<f64>> {
    let base = format!("--base-time=@{:.0}", base.floor());
    let args = ["calendar", "--iterations=2", &base, "--", calendar];
    let ran = run_bounded(Path::new(ANALYZE), &args, ANALYZE_TIMEOUT, ANALYZE_MAX)?
        .ok_or_else(|| Error::Tool("systemd-analyze timed out".into()))?;
    if ran.code != 0 {
        return Err(Error::Refused(format!(
            "{calendar}: not a systemd calendar expression"
        )));
    }
    Ok(parse_times(&ran.stdout))
}

/// The times in UTC of the output of `systemd-analyze calendar`, in
/// seconds since the epoch.
fn parse_times(out: &str) -> Vec<f64> {
    let mut times: Vec<f64> = out
        .lines()
        .filter_map(|line| line.trim().split_once(": "))
        .filter(|(key, _)| {
            *key == "Next elapse" || *key == "(in UTC)" || key.starts_with("Iteration #")
        })
        .filter_map(|(_, value)| value.strip_suffix(" UTC").and_then(utc_time))
        .collect();
    times.dedup();
    times
}

/// Seconds since the epoch of `Www YYYY-MM-DD HH:MM:SS`, in UTC.
fn utc_time(text: &str) -> Option<f64> {
    let [_, date, clock] = text.split_whitespace().collect::<Vec<_>>()[..] else {
        return None;
    };
    let number = |part: &str| part.parse::<i64>().ok();
    let date: Vec<i64> = date.split('-').map(number).collect::<Option<_>>()?;
    let clock: Vec<i64> = clock.split(':').map(number).collect::<Option<_>>()?;
    let ([year, month, day], [hour, minute, second]) = (&date[..], &clock[..]) else {
        return None;
    };
    let day = i32::try_from(days(*year, *month, *day)).ok()?;
    let of_day = i32::try_from((hour * 60 + minute) * 60 + second).ok()?;
    Some(f64::from(day) * 86_400.0 + f64::from(of_day))
}

/// Each time as the clock of this machine shows it, `YYYY-MM-DD HH:MM`;
/// in UTC with ` UTC` when systemd-analyze fails.
#[must_use]
pub fn local(times: &[f64]) -> Vec<String> {
    let stamps: Vec<String> = times.iter().map(|t| format!("@{:.0}", t.floor())).collect();
    let args: Vec<&str> = std::iter::once("timestamp")
        .chain(stamps.iter().map(String::as_str))
        .collect();
    let shown: Vec<String> = run_bounded(Path::new(ANALYZE), &args, ANALYZE_TIMEOUT, ANALYZE_MAX)
        .ok()
        .flatten()
        .filter(|ran| ran.code == 0)
        .map(|ran| parse_local(&ran.stdout))
        .unwrap_or_default();
    if shown.len() == times.len() {
        shown
    } else {
        times.iter().map(|t| utc(*t)).collect()
    }
}

/// The local times of the output of `systemd-analyze timestamp`,
/// `YYYY-MM-DD HH:MM` each.
fn parse_local(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|line| line.trim().strip_prefix("Normalized form: "))
        .filter_map(|value| {
            let [_, date, clock, ..] = value.split_whitespace().collect::<Vec<_>>()[..] else {
                return None;
            };
            Some(format!("{date} {}", clock.get(..5)?))
        })
        .collect()
}

/// A time in UTC, `YYYY-MM-DD HH:MM UTC`.
#[must_use]
pub fn utc(at: f64) -> String {
    let minutes = Duration::try_from_secs_f64(at)
        .unwrap_or_default()
        .as_secs()
        / 60;
    let (year, month, day) = civil(i64::try_from(minutes / 1440).unwrap_or_default());
    let of_day = minutes % 1440;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        of_day / 60,
        of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_765_000_000.0;

    /// Times `step` seconds apart after the base; none for `never`; a
    /// refusal for `bad`.
    fn every(step: f64) -> impl Fn(&str, f64) -> Result<Vec<f64>> {
        move |calendar, base| match calendar {
            "never" => Ok(Vec::new()),
            "bad" => Err(Error::Refused(
                "bad: not a systemd calendar expression".into(),
            )),
            "once" => Ok(vec![base + step]),
            _ => Ok(vec![base + step, base + 2.0 * step]),
        }
    }

    fn refusal(result: Result<(f64, String)>) -> String {
        match result {
            Err(Error::Refused(why)) => why,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn check_gives_the_first_time() {
        let hourly = every(3600.0);
        assert_eq!(
            check(Schedule::At, "x", "t", &hourly, NOW).ok(),
            Some((NOW + 3600.0, "t".to_owned()))
        );
        assert_eq!(
            check(Schedule::Every, "x", "t", &hourly, NOW).ok(),
            Some((NOW + 3600.0, "t".to_owned()))
        );
        assert_eq!(
            check(Schedule::At, "once", "t", &hourly, NOW).ok(),
            Some((NOW + 3600.0, "t".to_owned()))
        );
        let fifteen = every(900.0);
        assert!(check(Schedule::Every, "x", "t", &fifteen, NOW).is_ok());
        let long = "x".repeat(TEXT_MAX);
        assert!(check(Schedule::At, "x", &long, &hourly, NOW).is_ok());
        assert_eq!(
            check(
                Schedule::At,
                "x",
                "a\u{1b}[1m\u{202e}b\r\nc\td\u{7}",
                &hourly,
                NOW
            )
            .map(|(_, text)| text)
            .ok(),
            Some("a[1mb\nc\td".to_owned())
        );
        assert!(check(Schedule::At, "x", "See [Matrix] here.", &hourly, NOW).is_ok());
    }

    #[test]
    fn check_refuses_what_cannot_be_a_wake() {
        let hourly = every(3600.0);
        let refused =
            |schedule, calendar, text: &str, times: &dyn Fn(&str, f64) -> Result<Vec<f64>>| {
                refusal(check(schedule, calendar, text, times, NOW))
            };
        assert_eq!(
            refused(Schedule::At, "x", " ", &hourly),
            "the text is empty"
        );
        assert_eq!(
            refused(Schedule::At, "x", &"é".repeat(TEXT_MAX + 1), &hourly),
            "the text is longer than 2000 characters"
        );
        for text in ["[Matrix] go", "Hi.\n \t[Matrix]\nGo.", "\u{202e}[Matrix]"] {
            assert_eq!(
                refused(Schedule::At, "x", text, &hourly),
                "a line of the text starts with [Matrix]",
                "{text:?}"
            );
        }
        assert_eq!(
            refused(Schedule::At, "x", "\u{1b}\u{7}", &hourly),
            "the text is empty"
        );
        assert_eq!(
            refused(Schedule::At, "never", "t", &hourly),
            "never never comes"
        );
        let long = "x".repeat(CALENDAR_MAX + 1);
        assert_eq!(
            refused(Schedule::At, &long, "t", &hourly),
            "the expression is longer than 256 characters"
        );
        assert!(check(Schedule::At, &"x".repeat(CALENDAR_MAX), "t", &hourly, NOW).is_ok());
        assert_eq!(
            refused(Schedule::At, "bad", "t", &hourly),
            "bad: not a systemd calendar expression"
        );
        assert_eq!(
            refused(Schedule::Every, "once", "t", &hourly),
            "once comes once: use wake at"
        );
        assert_eq!(
            refused(Schedule::Every, "x", "t", &every(899.0)),
            "x comes more often than every 15 minutes"
        );
        assert!(check(Schedule::At, "x", "t", &every(60.0), NOW).is_ok());
    }

    #[test]
    fn ids() {
        assert!(valid_id(&new_id()));
        assert!(valid_id("a-b_9"));
        for bad in ["", "a b", "a/b", "../x", "é", &"a".repeat(ID_MAX + 1)] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn times_of_systemd_analyze_in_another_zone() {
        let out = "  Original form: hourly
Normalized form: *-*-* *:00:00
    Next elapse: Fri 2026-12-11 03:00:00 EET
       (in UTC): Fri 2026-12-11 01:00:00 UTC
       From now: 44min left
   Iteration #2: Fri 2026-12-11 04:00:00 EET
       (in UTC): Fri 2026-12-11 02:00:00 UTC
       From now: 1h 44min left
";
        assert_eq!(parse_times(out), [1_796_950_800.0, 1_796_954_400.0]);
    }

    #[test]
    fn times_of_systemd_analyze_in_utc() {
        let out = "  Original form: Mon 02:12
Normalized form: Mon *-*-* 02:12:00
    Next elapse: Mon 2025-12-08 02:12:00 UTC
       From now: 1 year 0 months ago
   Iteration #2: Mon 2025-12-15 02:12:00 UTC
       From now: 11 months 26 days ago
";
        assert_eq!(parse_times(out), [1_765_159_920.0, 1_765_764_720.0]);
        let never = "  Original form: 2020-01-01 10:00
Normalized form: 2020-01-01 10:00:00
    Next elapse: never
";
        assert!(parse_times(never).is_empty());
    }

    #[test]
    fn local_times_of_systemd_analyze() {
        let out = "  Original form: @1765000000
Normalized form: Sat 2025-12-06 07:46:40 EET
       (in UTC): Sat 2025-12-06 05:46:40 UTC
   UNIX seconds: @1765000000
       From now: 1 year 0 months ago

  Original form: @1765003600
Normalized form: Sat 2025-12-06 08:46:40 EET
";
        assert_eq!(parse_local(out), ["2025-12-06 07:46", "2025-12-06 08:46"]);
        assert_eq!(utc(1_765_000_000.0), "2025-12-06 05:46 UTC");
    }

    #[test]
    fn prompt_marks_the_wake() {
        let wake = Wake {
            id: "a".into(),
            cwd: "/w/a".into(),
            schedule: Schedule::At,
            calendar: "x".into(),
            text: "Check the mail.".into(),
            set: NOW,
            next: NOW + 60.0,
        };
        let local = |times: &[f64]| times.iter().map(|t| format!("t{t:.0}")).collect();
        assert_eq!(
            prompt(&wake, NOW + 60.0, false, &local),
            "[Wake you set t1765000000] Check the mail."
        );
        assert_eq!(
            prompt(&wake, NOW + 60.0, true, &local),
            "[Wake you set t1765000000, due t1765000060, late] Check the mail."
        );
        let none = |_: &[f64]| Vec::new();
        assert_eq!(
            prompt(&wake, NOW + 60.0, false, &none),
            "[Wake you set 2025-12-06 05:46 UTC] Check the mail."
        );
    }
}
