//! Text printed on receipts and tickets.

use chrono::{DateTime, Utc};

use crate::domain::commerce::business_hours;
use crate::i18n::Locale;

/// Date and time in the establishment's time zone (falls back to `America/Sao_Paulo`).
/// `None` when `stored` is not an RFC 3339 timestamp.
pub fn local_time_label_in(stored: &str, time_zone: &str, locale: Locale) -> Option<String> {
    let at = stored.parse::<DateTime<Utc>>().ok()?;
    let tz = business_hours::zone(time_zone).unwrap_or_else(|| jiff::tz::get!("America/Sao_Paulo"));
    let at = jiff::Timestamp::from_second(at.timestamp())
        .ok()?
        .to_zoned_datetime(tz)
        .datetime();
    let (year, month, day) = (at.year(), at.month(), at.day());
    let (hour, minute) = (at.hour(), at.minute());
    Some(match locale {
        Locale::PtBr | Locale::Es => {
            format!("{day:02}/{month:02}/{year} {hour:02}:{minute:02}")
        }
        Locale::En => format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}"),
    })
}

/// Clock time (`HH:MM`) in the establishment's time zone (falls back to `America/Sao_Paulo`).
pub fn local_clock_in(stored: &str, time_zone: &str) -> Option<String> {
    let at = stored.parse::<DateTime<Utc>>().ok()?;
    let tz = business_hours::zone(time_zone).unwrap_or_else(|| jiff::tz::get!("America/Sao_Paulo"));
    let at = jiff::Timestamp::from_second(at.timestamp())
        .ok()?
        .to_zoned_datetime(tz)
        .datetime();
    Some(format!("{:02}:{:02}", at.hour(), at.minute()))
}

/// Date and time of a sale in São Paulo, the calendar that also gives its business date.
/// `None` when `stored` is not an RFC 3339 timestamp.
pub fn local_time_label(stored: &str, locale: Locale) -> Option<String> {
    local_time_label_in(stored, "America/Sao_Paulo", locale)
}

/// Last eight characters of an id, short enough to read aloud. The ids are UUIDv7, which
/// begin with the time, so only their end tells two records of the same day apart.
pub fn short_reference(id: &str) -> String {
    let start = id.char_indices().rev().nth(7).map_or(0, |(at, _)| at);
    id[start..].to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_the_random_end_of_the_id() {
        let id = "019b5a7e-41c2-7d10-9f00-5be2a90c77fe";
        assert_eq!(short_reference(id), "A90C77FE");
        assert_eq!(short_reference("abc"), "ABC");
    }

    #[test]
    fn the_printed_time_is_local_and_changes_the_day_with_it() {
        let stored = "2026-12-26T02:05:59.015417655+00:00";
        for (locale, label) in [
            (Locale::PtBr, "25/12/2026 23:05"),
            (Locale::Es, "25/12/2026 23:05"),
            (Locale::En, "2026-12-25 23:05"),
        ] {
            assert_eq!(local_time_label(stored, locale).as_deref(), Some(label));
        }
        assert_eq!(local_time_label("yesterday", Locale::PtBr), None);
    }
}
