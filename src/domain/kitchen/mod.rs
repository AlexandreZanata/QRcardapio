//! Pure domain types and invariants for QR Kitchen (Phase 6).

pub mod devices;
pub mod dispatch;
pub mod routing;

use chrono::{DateTime, Utc};

use crate::domain::commerce::business_hours::zone;
use crate::domain::commerce::state_machine::PreparationState;

pub use routing::{RoutingRule, resolve_station};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketSource {
    Order,
    Manual,
}

impl TicketSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Order => "order",
            Self::Manual => "manual",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "order" => Some(Self::Order),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayKind {
    Warn,
    Critical,
}

impl DelayKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Critical => "critical",
        }
    }
}

/// Derives the ticket-level status from all of its item states.
///
/// Rules:
/// - Empty or all-cancelled -> `Cancelled`
/// - Ignore cancelled items when active or completed items remain:
///   - Any `InProgress` -> `InProgress`
///   - Any `Queued` and any `Ready`/`HandedOff` -> `InProgress` (partially started/ready)
///   - All remaining `Queued` -> `Queued`
///   - All remaining `HandedOff` -> `HandedOff`
///   - All remaining `Ready` or mix of `Ready` + `HandedOff` -> `Ready`
pub fn derive_ticket_status(states: &[PreparationState]) -> PreparationState {
    if states.is_empty() {
        return PreparationState::Cancelled;
    }
    let mut queued = 0usize;
    let mut in_progress = 0usize;
    let mut ready = 0usize;
    let mut handed_off = 0usize;
    for state in states {
        match state {
            PreparationState::Queued => queued += 1,
            PreparationState::InProgress => in_progress += 1,
            PreparationState::Ready => ready += 1,
            PreparationState::HandedOff => handed_off += 1,
            PreparationState::Cancelled => {}
        }
    }
    let active = queued + in_progress + ready + handed_off;
    if active == 0 {
        return PreparationState::Cancelled;
    }
    if in_progress > 0 || (queued > 0 && (ready > 0 || handed_off > 0)) {
        return PreparationState::InProgress;
    }
    if queued > 0 {
        return PreparationState::Queued;
    }
    if ready > 0 {
        return PreparationState::Ready;
    }
    PreparationState::HandedOff
}

/// Evaluates whether an active ticket has breached the station's warn or critical delay threshold.
pub fn evaluate_delay(
    status: PreparationState,
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
    warn_minutes: i64,
    critical_minutes: i64,
) -> Option<DelayKind> {
    if matches!(
        status,
        PreparationState::Ready | PreparationState::HandedOff | PreparationState::Cancelled
    ) {
        return None;
    }
    let elapsed_secs = now.signed_duration_since(created_at).num_seconds().max(0);
    if elapsed_secs >= critical_minutes.saturating_mul(60) {
        Some(DelayKind::Critical)
    } else if elapsed_secs >= warn_minutes.saturating_mul(60) {
        Some(DelayKind::Warn)
    } else {
        None
    }
}

/// Validates and trims a manual ticket's free-text fields.
pub fn validate_manual_ticket<'a>(
    label: &'a str,
    notes: &'a str,
    item_name: &'a str,
    quantity: i64,
    item_notes: &'a str,
) -> Result<(&'a str, &'a str, &'a str, i64, &'a str), &'static str> {
    let label = label.trim();
    let notes = notes.trim();
    let item_name = item_name.trim();
    let item_notes = item_notes.trim();
    if label.chars().count() > 80 {
        return Err("kitchen.error.invalid_ticket");
    }
    if notes.chars().count() > 300 {
        return Err("kitchen.error.invalid_ticket");
    }
    if item_name.is_empty() || item_name.chars().count() > 120 {
        return Err("kitchen.error.invalid_ticket");
    }
    if !(1..=99).contains(&quantity) {
        return Err("kitchen.error.invalid_ticket");
    }
    if item_notes.chars().count() > 200 {
        return Err("kitchen.error.invalid_ticket");
    }
    Ok((label, notes, item_name, quantity, item_notes))
}

/// Formats an RFC 3339 timestamp in the establishment's Brazilian time zone
/// (defaulting to `America/Sao_Paulo`): `HH:MM` when on the same local day as `now`,
/// or `DD/MM HH:MM` otherwise.
pub fn format_local_time(iso: &str, tz_name: &str, now: DateTime<Utc>) -> String {
    let Some(tz) = zone(tz_name).or_else(|| zone("America/Sao_Paulo")) else {
        return iso.to_owned();
    };
    let Ok(dt) = DateTime::parse_from_rfc3339(iso) else {
        return iso.to_owned();
    };
    let (Ok(ts), Ok(now_ts)) = (
        jiff::Timestamp::from_second(dt.timestamp()),
        jiff::Timestamp::from_second(now.timestamp()),
    ) else {
        return iso.to_owned();
    };
    let local = tz.to_datetime(ts);
    let local_now = tz.to_datetime(now_ts);
    if (local.year(), local.month(), local.day())
        == (local_now.year(), local_now.month(), local_now.day())
    {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else {
        format!(
            "{:02}/{:02} {:02}:{:02}",
            local.day(),
            local.month(),
            local.hour(),
            local.minute()
        )
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn derives_ticket_status_across_all_combinations() {
        use PreparationState::*;
        assert_eq!(derive_ticket_status(&[]), Cancelled);
        assert_eq!(derive_ticket_status(&[Cancelled, Cancelled]), Cancelled);
        assert_eq!(derive_ticket_status(&[Queued, Cancelled]), Queued);
        assert_eq!(derive_ticket_status(&[Queued, InProgress]), InProgress);
        assert_eq!(derive_ticket_status(&[Queued, Ready]), InProgress);
        assert_eq!(derive_ticket_status(&[Queued, HandedOff]), InProgress);
        assert_eq!(derive_ticket_status(&[Ready, Cancelled]), Ready);
        assert_eq!(derive_ticket_status(&[Ready, HandedOff]), Ready);
        assert_eq!(derive_ticket_status(&[HandedOff, Cancelled]), HandedOff);
        assert_eq!(derive_ticket_status(&[HandedOff, HandedOff]), HandedOff);
    }

    #[test]
    fn evaluates_delay_thresholds_and_clears_when_ready() {
        let created = DateTime::parse_from_rfc3339("2026-12-20T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            evaluate_delay(
                PreparationState::Queued,
                created,
                created + Duration::minutes(14),
                15,
                25
            ),
            None
        );
        assert_eq!(
            evaluate_delay(
                PreparationState::Queued,
                created,
                created + Duration::minutes(15),
                15,
                25
            ),
            Some(DelayKind::Warn)
        );
        assert_eq!(
            evaluate_delay(
                PreparationState::InProgress,
                created,
                created + Duration::minutes(26),
                15,
                25
            ),
            Some(DelayKind::Critical)
        );
        assert_eq!(
            evaluate_delay(
                PreparationState::Ready,
                created,
                created + Duration::minutes(60),
                15,
                25
            ),
            None
        );
    }

    #[test]
    fn formats_local_time_in_establishment_zone() {
        let now: DateTime<Utc> = "2026-12-26T20:00:00Z".parse().unwrap();
        // 22:30Z is 19:30 in Sao Paulo (UTC-3), 18:30 in Manaus (UTC-4), 17:30 in Rio Branco (UTC-5), 20:30 in Noronha (UTC-2).
        assert_eq!(
            format_local_time("2026-12-26T22:30:00Z", "America/Sao_Paulo", now),
            "19:30"
        );
        assert_eq!(
            format_local_time("2026-12-26T22:30:00Z", "America/Manaus", now),
            "18:30"
        );
        assert_eq!(
            format_local_time("2026-12-26T22:30:00Z", "America/Rio_Branco", now),
            "17:30"
        );
        assert_eq!(
            format_local_time("2026-12-26T22:30:00Z", "America/Noronha", now),
            "20:30"
        );
        // Unknown zone falls back to America/Sao_Paulo.
        assert_eq!(
            format_local_time("2026-12-26T22:30:00Z", "Invalid/Zone", now),
            "19:30"
        );
        // Different local day includes DD/MM.
        assert_eq!(
            format_local_time("2026-12-27T04:15:00Z", "America/Sao_Paulo", now),
            "27/12 01:15"
        );
        // 2026-12-27T02:30Z is still 26/12 23:30 in Sao Paulo.
        assert_eq!(
            format_local_time("2026-12-27T02:30:00Z", "America/Sao_Paulo", now),
            "23:30"
        );
    }
}
