// SPDX-License-Identifier: GPL-3.0-only
//! Numbers and times as the web app shows them (src/lib/format.ts).

use chrono::{Datelike, Timelike};

/// `x` with `places` decimals, as the language writes them (`4,4` in German).
pub fn decimal(x: f64, places: usize) -> String {
    threers::ui::i18n::format_decimal(&crate::i18n::language(), x, places)
}

/// A count, its thousands apart as the language writes them (`7,008`).
pub fn grouped(n: u64) -> String {
    let mark = match crate::i18n::language().as_str() {
        "de" | "es" => '.',
        "fr" | "uk" => '\u{202f}',
        _ => ',',
    };
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(mark);
        }
        out.push(c);
    }
    out
}

/// `fmtGB`: `4.4 GB`, or `543 MB` under a gigabyte.
pub fn gb(gb: f32) -> String {
    if gb >= 1.0 {
        format!("{} GB", decimal(gb.into(), 1))
    } else {
        format!("{} MB", decimal(f64::from(gb) * 1024.0, 0))
    }
}

/// Bytes as the web settings tabs write them.
pub fn bytes(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{} KB", decimal(n as f64 / 1024.0, 1)),
        _ => format!("{} MB", decimal(n as f64 / 1_048_576.0, 1)),
    }
}

/// `fmtDateTimeLocale`: a unix time in local time, as the language writes
/// it: `Nov 20, 2026, 21:34`, `20.11.2026, 21:34`, `2026/11/20 21:34`.
pub fn datetime(unix: f64) -> Option<String> {
    let dt = chrono::DateTime::from_timestamp(unix as i64, 0)?.with_timezone(&chrono::Local);
    Some(threers::ui::i18n::format_date_time(
        &crate::i18n::language(),
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
    ))
}

/// A day with its weekday, no year, as the language writes it: `Sat, Nov 21`,
/// `Sa., 21.11.`, `11/21（土）`.
pub fn day(d: chrono::NaiveDate) -> String {
    threers::ui::i18n::format_weekday_date(
        &crate::i18n::language(),
        d.weekday().num_days_from_monday(),
        d.month(),
        d.day(),
    )
}

/// [`datetime`], or nothing for a time out of range.
pub fn when(unix: f64) -> String {
    datetime(unix).unwrap_or_default()
}

/// [`when`] to the second (`Nov 20, 2026, 21:34:07`): moments a few
/// seconds apart told apart.
pub fn when_exact(unix: f64) -> String {
    let secs = (unix as i64).rem_euclid(60);
    format!("{}:{secs:02}", when(unix))
}

/// How long ago a unix time was: `just now`, `3 min ago`, … (translated).
pub fn ago(ts: f64) -> String {
    use crate::i18n::{t, tf};
    let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let d = (now - ts).max(0.0) as i64;
    match d {
        0..60 => t("common.justNow"),
        60..3600 => tf("common.minutesAgo", &[("n", &(d / 60).to_string())]),
        3600..86_400 => tf("common.hoursAgo", &[("n", &(d / 3600).to_string())]),
        _ => tf("common.daysAgo", &[("n", &(d / 86_400).to_string())]),
    }
}

/// `fmtElapsed`: `42s`, or `3m 07s` (in the language's units).
pub fn elapsed(secs: u64) -> String {
    use crate::i18n::tf;
    let (m, s) = (secs / 60, secs % 60);
    if m > 0 {
        tf("app.unit.minSec", &[("m", &m.to_string()), ("s", &format!("{s:02}"))])
    } else {
        tf("app.unit.seconds", &[("n", &secs.to_string())])
    }
}

/// A span of whole minutes, short, in the language's units: `5 min`,
/// `1 h`, `1 h 30 min` (`5 хв`, `1 год 30 хв`).
pub fn span(mins: u64) -> String {
    let hours = |h: u64| crate::i18n::tf("app.unit.hours", &[("n", &h.to_string())]);
    match (mins / 60, mins % 60) {
        (0, m) => minutes(m),
        (h, 0) => hours(h),
        (h, m) => format!("{} {}", hours(h), minutes(m)),
    }
}

/// `words` with its first letter a capital.
pub fn sentence(words: &str) -> String {
    let mut c = words.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// `{n} min` in the language's unit.
pub fn minutes(n: impl std::fmt::Display) -> String {
    crate::i18n::tf("app.unit.minutes", &[("n", &n.to_string())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_the_web_formats_them() {
        crate::i18n::set_language("en");
        assert_eq!(gb(0.53), "543 MB");
        assert_eq!(gb(4.37), "4.4 GB");
        assert_eq!(elapsed(42), "42s");
        assert_eq!(elapsed(187), "3m 07s");
        assert!(datetime(1_795_239_266.0).unwrap().contains("2026"));
    }
}
