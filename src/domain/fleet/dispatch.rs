//! Pure domain rules for QR Fleet automatic offers, trips, consumer tracking, and payout export.

use chrono::{DateTime, NaiveDate, Utc};

use super::location::LOCATION_TTL_SECS;
use crate::domain::commerce::business_hours::zone;
use crate::error::{AppError, AppResult};

pub const MIN_OFFER_TIMEOUT_SECONDS: i64 = 30;
pub const MAX_OFFER_TIMEOUT_SECONDS: i64 = 600;
pub const DEFAULT_OFFER_TIMEOUT_SECONDS: i64 = 90;

pub const MIN_MAX_ACTIVE_PER_COURIER: i64 = 1;
pub const MAX_MAX_ACTIVE_PER_COURIER: i64 = 10;
pub const DEFAULT_MAX_ACTIVE_PER_COURIER: i64 = 3;

pub const MAX_OFFER_DELIVERY_AGE_SECS: i64 = 6 * 3600;
pub const MIN_TRIP_STOPS: usize = 2;
pub const MAX_TRIP_STOPS: usize = 10;
pub const PREVIOUS_STOP_COOLDOWN_SECS: i64 = 60;
/// How far back the ended stops of a courier are read. A reading lives `LOCATION_TTL_SECS`, so an
/// older end can no longer fall inside the cooldown of a reading that is still shown.
pub const STOP_END_LOOKBACK_SECS: i64 = 600;
const _: () = assert!(STOP_END_LOOKBACK_SECS > LOCATION_TTL_SECS + PREVIOUS_STOP_COOLDOWN_SECS);
pub const MAX_PAYOUT_EXPORT_ROWS: i64 = 10_000;

pub fn validate_dispatch_settings(
    offer_timeout_seconds: i64,
    max_active_per_courier: i64,
) -> AppResult<()> {
    if !(MIN_OFFER_TIMEOUT_SECONDS..=MAX_OFFER_TIMEOUT_SECONDS).contains(&offer_timeout_seconds) {
        return Err(AppError::Validation("fleet.error.invalid_offer_timeout"));
    }
    if !(MIN_MAX_ACTIVE_PER_COURIER..=MAX_MAX_ACTIVE_PER_COURIER).contains(&max_active_per_courier)
    {
        return Err(AppError::Validation("fleet.error.invalid_max_active"));
    }
    Ok(())
}

/// Parses a RFC 3339 timestamp stored in SQLite (handles both `Z` and `+00:00` offsets).
pub fn parse_timestamp_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Extracts only the first word of a courier display name for customer-facing tracking.
pub fn consumer_first_name(display_name: &str) -> Option<String> {
    display_name
        .split_whitespace()
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Builds an external Google Maps search link opened only when the courier taps it.
pub fn map_search_url(address: &str) -> Option<String> {
    let trimmed = address.trim();
    if trimmed.is_empty() || trimmed == "—" {
        return None;
    }
    let mut encoded = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else if byte == b' ' {
            encoded.push('+');
        } else {
            encoded.push('%');
            let hi = char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0');
            let lo = char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0');
            encoded.push(hi.to_ascii_uppercase());
            encoded.push(lo.to_ascii_uppercase());
        }
    }
    Some(format!(
        "https://www.google.com/maps/search/?api=1&query={encoded}"
    ))
}

/// Parses a trip checkbox value formatted as `"{delivery_id}:{version}"`.
pub fn parse_stop_spec(raw: &str) -> Option<(String, i64)> {
    let (id, ver_str) = raw.trim().rsplit_once(':')?;
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let version: i64 = ver_str.trim().parse().ok()?;
    (version >= 1).then(|| (id.to_owned(), version))
}

/// Derives a trip's display status strictly from its valid stop delivery states.
pub fn derive_trip_state(stop_states: &[&str]) -> &'static str {
    if stop_states.contains(&"picked_up") {
        "in_progress"
    } else if stop_states.contains(&"assigned") {
        "assigned"
    } else if stop_states.contains(&"failed") {
        "failed"
    } else {
        "finished"
    }
}

/// Picks the courier's next stop from `(delivery_id, state, position)` ordered by position ASC:
/// lowest `picked_up` stop first, else lowest `assigned` stop.
pub fn next_stop_delivery_id(stops: &[(String, String, i64)]) -> Option<&str> {
    stops
        .iter()
        .filter(|(_, state, _)| state == "picked_up")
        .min_by_key(|(_, _, pos)| *pos)
        .or_else(|| {
            stops
                .iter()
                .filter(|(_, state, _)| state == "assigned")
                .min_by_key(|(_, _, pos)| *pos)
        })
        .map(|(id, _, _)| id.as_str())
}

/// Maps a delivery state to the consumer-facing tracking status string.
pub fn consumer_tracking_status(delivery_state: &str) -> Option<&'static str> {
    match delivery_state {
        "pending" => Some("waiting"),
        "assigned" => Some("assigned"),
        "picked_up" => Some("picked_up"),
        "failed" => Some("problem"),
        _ => None,
    }
}

/// Converts local `YYYY-MM-DD` start/end dates in the establishment's time zone into a
/// half-open UTC range `[from_utc, to_utc_exclusive)` formatted as `YYYY-MM-DDTHH:MM:SS`.
pub fn payout_period_bounds_utc(
    from: Option<&str>,
    to: Option<&str>,
    time_zone: &str,
) -> AppResult<(Option<String>, Option<String>)> {
    let parse_date = |raw: Option<&str>| -> AppResult<Option<NaiveDate>> {
        let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let date = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
            .map_err(|_| AppError::Validation("fleet.error.invalid_period"))?;
        Ok(Some(date))
    };
    let from_date = parse_date(from)?;
    let to_date = parse_date(to)?;
    if let (Some(f), Some(t)) = (from_date, to_date)
        && f > t
    {
        return Err(AppError::Validation("fleet.error.invalid_period"));
    }
    let tz = zone(time_zone)
        .unwrap_or_else(|| zone("America/Sao_Paulo").expect("America/Sao_Paulo timezone exists"));
    let start_utc = match from_date {
        Some(d) => Some(local_midnight_utc_iso(d, &tz)?),
        None => None,
    };
    let end_utc = match to_date {
        Some(d) => {
            let next = d
                .succ_opt()
                .ok_or(AppError::Validation("fleet.error.invalid_period"))?;
            Some(local_midnight_utc_iso(next, &tz)?)
        }
        None => None,
    };
    Ok((start_utc, end_utc))
}

fn local_midnight_utc_iso(date: NaiveDate, tz: &jiff::tz::TimeZone) -> AppResult<String> {
    use chrono::Datelike;
    let civil = jiff::civil::Date::new(
        i16::try_from(date.year())
            .map_err(|_| AppError::Validation("fleet.error.invalid_period"))?,
        i8::try_from(date.month())
            .map_err(|_| AppError::Validation("fleet.error.invalid_period"))?,
        i8::try_from(date.day()).map_err(|_| AppError::Validation("fleet.error.invalid_period"))?,
    )
    .map_err(|_| AppError::Validation("fleet.error.invalid_period"))?;
    let zoned = tz
        .to_zoned_datetime(civil.at(0, 0, 0, 0))
        .map_err(|_| AppError::Validation("fleet.error.invalid_period"))?;
    let ts = zoned.timestamp();
    let utc = DateTime::<Utc>::from_timestamp(ts.as_second(), 0)
        .ok_or(AppError::Validation("fleet.error.invalid_period"))?;
    Ok(utc.format("%Y-%m-%dT%H:%M:%S").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_dispatch_settings_bounds() {
        assert!(validate_dispatch_settings(30, 1).is_ok());
        assert!(validate_dispatch_settings(90, 3).is_ok());
        assert!(validate_dispatch_settings(600, 10).is_ok());
        assert!(validate_dispatch_settings(29, 3).is_err());
        assert!(validate_dispatch_settings(601, 3).is_err());
        assert!(validate_dispatch_settings(90, 0).is_err());
        assert!(validate_dispatch_settings(90, 11).is_err());
    }

    #[test]
    fn builds_encoded_map_url_and_first_name() {
        assert_eq!(
            consumer_first_name("  Carlos   Moto "),
            Some("Carlos".into())
        );
        assert_eq!(consumer_first_name("   "), None);
        assert_eq!(
            map_search_url("Rua São José, 120"),
            Some(
                "https://www.google.com/maps/search/?api=1&query=Rua+S%C3%A3o+Jos%C3%A9%2C+120"
                    .into()
            )
        );
        assert_eq!(map_search_url("—"), None);
        assert_eq!(map_search_url("  "), None);
    }

    #[test]
    fn converts_local_dates_to_half_open_utc_bounds() {
        let (from_sp, to_sp) =
            payout_period_bounds_utc(Some("2026-12-27"), Some("2026-12-27"), "America/Sao_Paulo")
                .unwrap();
        assert_eq!(from_sp.as_deref(), Some("2026-12-27T03:00:00"));
        assert_eq!(to_sp.as_deref(), Some("2026-12-28T03:00:00"));

        let (from_mao, to_mao) =
            payout_period_bounds_utc(Some("2026-12-27"), Some("2026-12-28"), "America/Manaus")
                .unwrap();
        assert_eq!(from_mao.as_deref(), Some("2026-12-27T04:00:00"));
        assert_eq!(to_mao.as_deref(), Some("2026-12-29T04:00:00"));

        assert!(
            payout_period_bounds_utc(Some("2026-12-28"), Some("2026-12-27"), "America/Sao_Paulo")
                .is_err()
        );
        assert!(payout_period_bounds_utc(Some("27/12/2026"), None, "America/Sao_Paulo").is_err());
    }

    #[test]
    fn parses_stop_specs_and_selects_next_stop() {
        assert_eq!(parse_stop_spec("del-1:3"), Some(("del-1".into(), 3)));
        assert_eq!(parse_stop_spec("del:1:2"), Some(("del:1".into(), 2)));
        assert_eq!(parse_stop_spec("del-1:0"), None);
        assert_eq!(parse_stop_spec(":2"), None);

        let stops = vec![
            ("a".into(), "assigned".into(), 1),
            ("b".into(), "picked_up".into(), 3),
            ("c".into(), "picked_up".into(), 2),
        ];
        assert_eq!(next_stop_delivery_id(&stops), Some("c"));
        let only_assigned = vec![
            ("a".into(), "delivered".into(), 1),
            ("b".into(), "assigned".into(), 2),
        ];
        assert_eq!(next_stop_delivery_id(&only_assigned), Some("b"));
    }
}
