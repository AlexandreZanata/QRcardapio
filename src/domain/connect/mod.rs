//! Pure domain rules for QR Connect credentials, scopes, webhooks, and retry schedules.

pub mod automations;
pub mod filters;
pub mod writes;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::domain::billing::{billing_date, end_of_billing_day};
use crate::domain::events::EventType;
use crate::error::{AppError, AppResult};

pub const CREDENTIAL_TOKEN_PREFIX: &str = "qrc_";
pub const MAX_ACTIVE_CREDENTIALS: i64 = 10;
pub const MAX_WEBHOOK_ENDPOINTS: i64 = 10;
pub const LOG_RETENTION_DAYS: i64 = 30;
pub const DELIVERY_WINDOW_HOURS: i64 = 24;
pub const MAX_DELIVERY_ATTEMPTS: i64 = 8;
/// Deliveries one establishment may have in flight, so its slow endpoints leave room for others.
pub const MAX_SENDS_PER_ESTABLISHMENT: i64 = 2;
pub const CREDENTIAL_TOUCH_INTERVAL_SECS: i64 = 60;
/// Failed attempts in a row that disable an endpoint once one of its deliveries gives up. A short
/// outage never gets there, and one refused event does not while others are delivered.
pub const DISABLE_AFTER_CONSECUTIVE_FAILURES: i64 = 5;
pub const SECRET_ROTATION_OVERLAP_HOURS: i64 = 24;
pub const MAX_API_PAGE_LIMIT: i64 = 100;
pub const DEFAULT_API_PAGE_LIMIT: i64 = 50;

const RETRY_BACKOFF_SECS: [i64; 7] = [5, 30, 120, 600, 1_800, 3_600, 10_800];

/// The eight contracted events consumed by QR Connect outbound webhooks.
pub const WEBHOOK_EVENTS: [EventType; 8] = [
    EventType::CatalogPublished,
    EventType::OrderCreated,
    EventType::OrderAccepted,
    EventType::OrderCompleted,
    EventType::OrderCancelled,
    EventType::PaymentConfirmed,
    EventType::PaymentRefunded,
    EventType::DeliveryCompleted,
];

/// Contracted scopes enforced on `/api/v1/*` (`contracts/connect/scopes.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ConnectScope {
    #[serde(rename = "catalog.read")]
    CatalogRead,
    #[serde(rename = "orders.read")]
    OrdersRead,
    #[serde(rename = "payments.read")]
    PaymentsRead,
    #[serde(rename = "analytics.read")]
    AnalyticsRead,
    #[serde(rename = "catalog.write")]
    CatalogWrite,
    #[serde(rename = "catalog.publish")]
    CatalogPublish,
    #[serde(rename = "orders.write")]
    OrdersWrite,
}

impl ConnectScope {
    pub const READ: [Self; 4] = [
        Self::CatalogRead,
        Self::OrdersRead,
        Self::PaymentsRead,
        Self::AnalyticsRead,
    ];
    pub const WRITE: [Self; 3] = [Self::CatalogWrite, Self::CatalogPublish, Self::OrdersWrite];
    pub const ALL: [Self; 7] = [
        Self::CatalogRead,
        Self::OrdersRead,
        Self::PaymentsRead,
        Self::AnalyticsRead,
        Self::CatalogWrite,
        Self::CatalogPublish,
        Self::OrdersWrite,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CatalogRead => "catalog.read",
            Self::OrdersRead => "orders.read",
            Self::PaymentsRead => "payments.read",
            Self::AnalyticsRead => "analytics.read",
            Self::CatalogWrite => "catalog.write",
            Self::CatalogPublish => "catalog.publish",
            Self::OrdersWrite => "orders.write",
        }
    }

    pub const fn is_write(self) -> bool {
        matches!(
            self,
            Self::CatalogWrite | Self::CatalogPublish | Self::OrdersWrite
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scope| scope.as_str() == raw)
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::CatalogRead => "connect.scope.catalog_read",
            Self::OrdersRead => "connect.scope.orders_read",
            Self::PaymentsRead => "connect.scope.payments_read",
            Self::AnalyticsRead => "connect.scope.analytics_read",
            Self::CatalogWrite => "connect.scope.catalog_write",
            Self::CatalogPublish => "connect.scope.catalog_publish",
            Self::OrdersWrite => "connect.scope.orders_write",
        }
    }

    pub const fn hint_i18n_key(self) -> Option<&'static str> {
        match self {
            Self::AnalyticsRead => Some("connect.scope.analytics_read_hint"),
            Self::CatalogWrite => Some("connect.scope.catalog_write_hint"),
            Self::CatalogPublish => Some("connect.scope.catalog_publish_hint"),
            Self::OrdersWrite => Some("connect.scope.orders_write_hint"),
            Self::CatalogRead | Self::OrdersRead | Self::PaymentsRead => None,
        }
    }
}

/// Newly generated credential secret. Only `prefix`, `secret_hash`, and `last4` are persisted.
/// Has no `Debug`, so the plaintext cannot reach a log line.
pub struct GeneratedCredential {
    pub plaintext: String,
    pub prefix: String,
    pub secret_hash: String,
    pub last4: String,
}

impl GeneratedCredential {
    /// Generates a credential with a 64-bit public lookup prefix and 256-bit random secret.
    pub fn generate() -> AppResult<Self> {
        let mut prefix_bytes = [0u8; 8];
        let mut secret_bytes = [0u8; 32];
        getrandom::fill(&mut prefix_bytes)
            .map_err(|e| AppError::Internal(format!("rng failed: {e}")))?;
        getrandom::fill(&mut secret_bytes)
            .map_err(|e| AppError::Internal(format!("rng failed: {e}")))?;
        let prefix = hex::encode(prefix_bytes);
        let secret = hex::encode(secret_bytes);
        let last4 = secret[secret.len() - 4..].to_owned();
        let plaintext = format!("{CREDENTIAL_TOKEN_PREFIX}{prefix}_{secret}");
        let secret_hash = sha256_hex(&plaintext);
        Ok(Self {
            plaintext,
            prefix,
            secret_hash,
            last4,
        })
    }
}

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

/// Parses `qrc_<16 lowercase hex>_<64 lowercase hex>` and returns the 16-char lookup prefix.
pub fn parse_credential_prefix(token: &str) -> Option<&str> {
    let rest = token.strip_prefix(CREDENTIAL_TOKEN_PREFIX)?;
    let (prefix, secret) = rest.split_once('_')?;
    if prefix.len() != 16 || secret.len() != 64 {
        return None;
    }
    let is_lower_hex = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if !is_lower_hex(prefix) || !is_lower_hex(secret) {
        return None;
    }
    Some(prefix)
}

pub fn validate_label(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > 80 || trimmed.chars().any(char::is_control) {
        return Err(AppError::Validation("connect.error.invalid_label"));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_scopes(raw: &[String]) -> AppResult<Vec<ConnectScope>> {
    let mut scopes = Vec::with_capacity(raw.len());
    for item in raw {
        let scope = ConnectScope::parse(item.trim())
            .ok_or(AppError::Validation("connect.error.invalid_scope"))?;
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    if scopes.is_empty() {
        return Err(AppError::Validation("connect.error.scope_required"));
    }
    scopes.sort();
    Ok(scopes)
}

/// Parses an optional `YYYY-MM-DD` expiry date. The credential works until that day ends in the
/// billing offset, like grants and coverage.
pub fn parse_optional_expiry_date(
    raw: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<Option<String>> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let date = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        .map_err(|_| AppError::Validation("connect.error.invalid_expiry"))?;
    end_of_billing_day(date)
        .filter(|_| date >= billing_date(now))
        .map(|end| Some(end.to_rfc3339()))
        .ok_or(AppError::Validation("connect.error.invalid_expiry"))
}

pub fn validate_webhook_event_types(raw: &[String]) -> AppResult<Vec<String>> {
    let mut events = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        let allowed = WEBHOOK_EVENTS
            .iter()
            .find(|event| event.as_str() == trimmed)
            .ok_or(AppError::Validation("connect.error.invalid_event_type"))?;
        let name = allowed.as_str().to_owned();
        if !events.contains(&name) {
            events.push(name);
        }
    }
    if events.is_empty() {
        return Err(AppError::Validation("connect.error.event_required"));
    }
    Ok(events)
}

pub fn is_consumed_webhook_event(event_type: &str) -> bool {
    WEBHOOK_EVENTS.iter().any(|ev| ev.as_str() == event_type)
}

/// Computes exponential backoff with deterministic jitter based on `event_seq` and `attempts`.
pub fn webhook_retry_backoff_ms(event_seq: i64, attempts: i64) -> i64 {
    let idx = (attempts.saturating_sub(1) as usize).min(RETRY_BACKOFF_SECS.len() - 1);
    let base_ms = RETRY_BACKOFF_SECS[idx].saturating_mul(1_000);
    let jitter = event_seq
        .wrapping_mul(1_777)
        .wrapping_add(attempts.wrapping_mul(4_999))
        .rem_euclid(base_ms / 5 + 1);
    base_ms.saturating_add(jitter)
}

pub fn next_delivery_deadline_ms(created_at_ms: i64) -> i64 {
    created_at_ms.saturating_add(Duration::hours(DELIVERY_WINDOW_HOURS).num_milliseconds())
}

/// An unreadable stored expiry counts as expired.
pub fn is_credential_expired(expires_at: Option<&str>, now: DateTime<Utc>) -> bool {
    expires_at.is_some_and(|raw| {
        DateTime::parse_from_rfc3339(raw).map_or(true, |expiry| expiry.to_utc() <= now)
    })
}

pub fn normalize_page_limit(raw: Option<i64>) -> AppResult<i64> {
    match raw {
        None => Ok(DEFAULT_API_PAGE_LIMIT),
        Some(limit) if (1..=MAX_API_PAGE_LIMIT).contains(&limit) => Ok(limit),
        Some(_) => Err(AppError::Validation("connect.error.invalid_query")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_format_and_prefix_round_trip() {
        let cred = GeneratedCredential::generate().unwrap();
        assert_eq!(cred.prefix.len(), 16);
        assert_eq!(cred.secret_hash.len(), 64);
        assert_eq!(cred.last4.len(), 4);
        assert!(cred.plaintext.starts_with("qrc_"));
        assert!(cred.plaintext.ends_with(&cred.last4));
        assert_eq!(
            parse_credential_prefix(&cred.plaintext),
            Some(cred.prefix.as_str())
        );
        assert_eq!(parse_credential_prefix("invalid"), None);
        assert_eq!(parse_credential_prefix("qrc_short_abc"), None);
        assert_eq!(
            parse_credential_prefix(&cred.plaintext.to_ascii_uppercase()),
            None
        );
    }

    #[test]
    fn validates_scopes_labels_and_events() {
        assert_eq!(validate_label("  ERP Sync  ").unwrap(), "ERP Sync");
        assert!(validate_label("   ").is_err());
        assert!(validate_label(&"a".repeat(81)).is_err());

        let scopes = validate_scopes(&[
            "orders.read".into(),
            "catalog.read".into(),
            "orders.read".into(),
        ])
        .unwrap();
        assert_eq!(
            scopes,
            vec![ConnectScope::CatalogRead, ConnectScope::OrdersRead]
        );
        assert!(validate_scopes(&[]).is_err());
        assert!(validate_scopes(&["customers.read".into()]).is_err());

        let events =
            validate_webhook_event_types(&["OrderCreated".into(), "CatalogPublished".into()])
                .unwrap();
        assert_eq!(events.len(), 2);
        assert!(validate_webhook_event_types(&["LoyaltyPointsGranted".into()]).is_err());
    }
}
