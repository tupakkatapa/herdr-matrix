//! Times of `--since` and `--until`, and of the messages, in UTC.

use std::sync::LazyLock;

use regex::Regex;

use crate::Result;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Milliseconds since the epoch of `<n>h`, `<n>d` or `<n>w` before `now`,
/// or of a date and time in UTC.
pub(super) fn moment(text: &str, now: i64) -> Result<i64, &'static str> {
    static AGO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^([0-9]{1,6})([hdw])$").expect("a valid pattern"));
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            "^([0-9]{4})-([0-9]{2})-([0-9]{2})(?:T([0-9]{2}):([0-9]{2})(?::([0-9]{2}))?Z?)?$",
        )
        .expect("a valid pattern")
    });
    const BAD: &str = "--since or --until is not a time";
    if let Some(ago) = AGO.captures(text) {
        let unit = match &ago[2] {
            "h" => HOUR_MS,
            "d" => DAY_MS,
            _ => 7 * DAY_MS,
        };
        return Ok(now - number(ago.get(1)) * unit);
    }
    let date = DATE.captures(text).ok_or(BAD)?;
    let [year, month, day, hour, minute, second] = [1, 2, 3, 4, 5, 6].map(|i| number(date.get(i)));
    let days = days(year, month, day);
    if civil(days) != (year, month, day) || hour > 23 || minute > 59 || second > 59 {
        return Err(BAD);
    }
    Ok(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000)
}

/// The number the pattern matched, else 0.
fn number(digits: Option<regex::Match>) -> i64 {
    digits
        .and_then(|d| d.as_str().parse().ok())
        .unwrap_or_default()
}

/// Days since 1970-01-01 of a date of the proleptic Gregorian calendar.
pub(crate) fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The date of a count of days since 1970-01-01.
pub(crate) fn civil(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted - era * 146_097;
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted_month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// A time in UTC, `YYYY-MM-DDTHH:MMZ`.
pub(super) fn time(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    let (year, month, day) = civil(minutes.div_euclid(1440));
    let of_day = minutes.rem_euclid(1440);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}Z",
        of_day / 60,
        of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn times() {
        assert_eq!(moment("7d", NOW), Ok(NOW - 7 * DAY_MS));
        assert_eq!(moment("12h", NOW), Ok(NOW - 12 * HOUR_MS));
        assert_eq!(moment("2w", NOW), Ok(NOW - 14 * DAY_MS));
        assert_eq!(moment("1970-01-01", NOW), Ok(0));
        assert_eq!(
            moment("2026-11-02", NOW).expect("a date") - moment("2026-11-01", NOW).expect("a date"),
            DAY_MS
        );
        assert_eq!(moment("2026-11-16T12:30Z", NOW), Ok(1_794_832_200_000));
        assert_eq!(moment("2026-11-16T12:30:15", NOW), Ok(1_794_832_215_000));
        assert_eq!(moment("2024-02-29", NOW), Ok(1_709_164_800_000));
        for bad in [
            "2026-02-29",
            "2026-13-01",
            "2026-11-00",
            "2026-11-16T24:00",
            "2026-11-16T12:60",
            "2026-11-16 12:30",
            "7x",
            "d",
            "\u{663}d",
            "",
        ] {
            assert!(moment(bad, NOW).is_err(), "{bad}");
        }
        assert_eq!(time(0), "1970-01-01T00:00Z");
        assert_eq!(time(-60_000), "1969-12-31T23:59Z");
        assert_eq!(time(1_794_832_215_000), "2026-11-16T12:30Z");
        assert_eq!(time(1_709_164_800_000), "2024-02-29T00:00Z");
    }
}
