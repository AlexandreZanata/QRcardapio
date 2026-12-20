//! Pure domain types and invariants for QR Kitchen (Phase 6).

pub mod routing;

use chrono::{DateTime, Utc};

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
}
