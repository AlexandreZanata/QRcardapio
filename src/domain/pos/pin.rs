//! Pure domain rules for QR POS operator quick-switch PINs and offline sale discards.

use chrono::{DateTime, Duration, Utc};

use crate::domain::entitlements::MemberRole;

pub const MIN_PIN_LEN: usize = 4;
pub const MAX_PIN_LEN: usize = 6;
pub const MAX_PIN_ATTEMPTS: i64 = 5;
pub const PIN_LOCK_MINUTES: i64 = 15;
/// Wrong PINs that one signed-in account may type for one operator in a day.
pub const MAX_DAILY_PIN_FAILURES: i64 = 10;
pub const DEFAULT_IDLE_MINUTES: i64 = 10;
pub const MIN_IDLE_MINUTES: i64 = 5;
pub const MAX_IDLE_MINUTES: i64 = 60;
pub const MAX_OFFLINE_SALE_AGE_HOURS: i64 = 72;

/// Validates a 4–6 ASCII digit operator PIN, refusing repeated digits and ±1 sequences.
pub fn validate_pin(raw: &str) -> Result<&str, &'static str> {
    let bytes = raw.as_bytes();
    if !(MIN_PIN_LEN..=MAX_PIN_LEN).contains(&bytes.len()) || !bytes.iter().all(u8::is_ascii_digit)
    {
        return Err("pos.error.pin_invalid");
    }
    let all_same = bytes.iter().all(|b| *b == bytes[0]);
    let ascending = bytes.windows(2).all(|w| w[1] == w[0] + 1);
    let descending = bytes.windows(2).all(|w| w[0] == w[1] + 1);
    if all_same || ascending || descending {
        return Err("pos.error.pin_weak");
    }
    Ok(raw)
}

/// Validates the idle timeout setting (5 to 60 minutes).
pub fn validate_idle_minutes(minutes: i64) -> Result<i64, &'static str> {
    if (MIN_IDLE_MINUTES..=MAX_IDLE_MINUTES).contains(&minutes) {
        Ok(minutes)
    } else {
        Err("pos.error.invalid_pin_settings")
    }
}

/// Lower of the signed-in role and the active operator's role.
/// Non-POS roles (`waiter`, `kitchen_operator`, `courier`) never rank above any POS role,
/// so returning a non-POS role ensures `permits(op)` stays false for every POS operation.
pub const fn lower_pos_role(signed: MemberRole, operator: MemberRole) -> MemberRole {
    match (pos_rank(signed), pos_rank(operator)) {
        (None, _) => signed,
        (_, None) => operator,
        (Some(a), Some(b)) => {
            if a <= b {
                signed
            } else {
                operator
            }
        }
    }
}

const fn pos_rank(role: MemberRole) -> Option<u8> {
    match role {
        MemberRole::Cashier => Some(1),
        MemberRole::Manager => Some(2),
        MemberRole::Owner => Some(3),
        MemberRole::Waiter | MemberRole::KitchenOperator | MemberRole::Courier => None,
    }
}

pub const fn is_pos_role(role: MemberRole) -> bool {
    pos_rank(role).is_some()
}

/// Parses an RFC 3339 timestamp as UTC.
pub fn parse_utc_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Returns `true` when `last_used_at` cannot be parsed or is strictly older than `idle_minutes`.
pub fn is_idle(last_used_at: &str, now: DateTime<Utc>, idle_minutes: i64) -> bool {
    let Some(last) = parse_utc_timestamp(last_used_at) else {
        return true;
    };
    now.signed_duration_since(last) > Duration::minutes(idle_minutes)
}

/// Whether `locked_until` is still in the future relative to `now`.
pub fn is_locked(locked_until: Option<&str>, now: DateTime<Utc>) -> bool {
    locked_until
        .and_then(parse_utc_timestamp)
        .is_some_and(|until| until > now)
}

/// Validates a browser-reported offline `sold_at` timestamp.
/// Accepted only when valid RFC 3339, not in the future, and at most 72 hours before `now`.
/// Out-of-range values are silently ignored so the sale still succeeds.
pub fn accept_offline_sold_at(raw: Option<&str>, now: DateTime<Utc>) -> Option<String> {
    let sold_at = parse_utc_timestamp(raw?.trim())?;
    let earliest = now - Duration::hours(MAX_OFFLINE_SALE_AGE_HOURS);
    (sold_at >= earliest && sold_at <= now).then(|| sold_at.to_rfc3339())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorEventKind {
    Switched,
    Blocked,
    PinCreated,
    PinCleared,
}

impl OperatorEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Switched => "switched",
            Self::Blocked => "blocked",
            Self::PinCreated => "pin_created",
            Self::PinCleared => "pin_cleared",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardReason {
    NotPaid,
    RegisteredAgain,
    TypingError,
    Other,
}

impl DiscardReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotPaid => "not_paid",
            Self::RegisteredAgain => "registered_again",
            Self::TypingError => "typing_error",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "not_paid" => Some(Self::NotPaid),
            "registered_again" => Some(Self::RegisteredAgain),
            "typing_error" => Some(Self::TypingError),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::entitlements::Operation;

    #[test]
    fn validates_pin_format_and_rejects_obvious_pins() {
        for bad in ["", "123", "1234567", "12a4", " 1234", "12 4", "1234 "] {
            assert_eq!(validate_pin(bad), Err("pos.error.pin_invalid"), "{bad:?}");
        }
        for weak in [
            "0000", "1111", "999999", "1234", "4321", "012345", "987654", "23456", "65432",
        ] {
            assert_eq!(validate_pin(weak), Err("pos.error.pin_weak"), "{weak}");
        }
        for good in ["4829", "1357", "90412", "729405", "1122", "1235"] {
            assert_eq!(validate_pin(good), Ok(good), "{good}");
        }
    }

    #[test]
    fn lower_pos_role_matches_intersection_of_every_pos_operation() {
        let pos_ops = [
            Operation::PosSaleRegister,
            Operation::PosCashRegisterOpen,
            Operation::PosCashMovementRegister,
            Operation::PosCashRegisterClose,
            Operation::PosSaleCancel,
            Operation::PosSaleRefund,
            Operation::PosDiscountApprove,
            Operation::PosStockAdjust,
            Operation::PosCashSessionReopen,
            Operation::ExportData,
        ];
        for signed in MemberRole::ALL {
            for operator in MemberRole::ALL {
                let effective = lower_pos_role(signed, operator);
                for op in pos_ops {
                    assert_eq!(
                        op.permits(effective),
                        op.permits(signed) && op.permits(operator),
                        "signed={signed:?} operator={operator:?} op={op:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn idle_and_offline_sold_at_parse_timestamps_not_strings() {
        let now = parse_utc_timestamp("2026-12-28T03:00:00Z").unwrap();
        assert!(!is_idle("2026-12-28T02:50:00+00:00", now, 10));
        assert!(is_idle("2026-12-28T02:49:59+00:00", now, 10));
        assert!(is_idle("not-a-timestamp", now, 10));

        assert!(accept_offline_sold_at(Some("2026-12-28T02:59:00+00:00"), now).is_some());
        assert!(accept_offline_sold_at(Some("2026-12-25T03:00:00Z"), now).is_some());
        assert!(accept_offline_sold_at(Some("2026-12-25T02:59:59Z"), now).is_none());
        assert!(accept_offline_sold_at(Some("2026-12-28T03:00:01Z"), now).is_none());
        assert!(accept_offline_sold_at(Some("garbage"), now).is_none());
        assert!(accept_offline_sold_at(None, now).is_none());
    }
}
