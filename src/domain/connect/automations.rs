//! Pure domain rules for QR Connect automations, trigger evaluation, and loop protection.

use serde_json::Value;

use crate::domain::commerce::order::{Fulfillment, Order, OrderChannel};
use crate::domain::commerce::pricing::MAX_ORDER_TOTAL_CENTAVOS;
use crate::domain::events::EventType;
use crate::domain::product::parse_price_centavos;
use crate::error::{AppError, AppResult};

pub const MAX_AUTOMATIONS: i64 = 10;
pub const MAX_RUNS_PER_HOUR: i64 = 200;
pub const STALENESS_WINDOW_MS: i64 = 10 * 60 * 1_000;
pub const HOUR_WINDOW_MS: i64 = 60 * 60 * 1_000;
pub const MAX_RUN_ATTEMPTS: i64 = 5;
pub const RUN_STATS_DAYS: i64 = 7;

const RETRY_BACKOFF_MS: [i64; 4] = [2_000, 10_000, 30_000, 60_000];

/// Events that carry an order id and an integer amount and can trigger automations.
pub const AUTOMATION_EVENTS: [EventType; 3] = [
    EventType::OrderCreated,
    EventType::PaymentConfirmed,
    EventType::PaymentRefunded,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationRecipe {
    AcceptUpTo,
    WebhookAbove,
    CompletePickupOnPayment,
}

impl AutomationRecipe {
    pub const ALL: [Self; 3] = [
        Self::AcceptUpTo,
        Self::WebhookAbove,
        Self::CompletePickupOnPayment,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AcceptUpTo => "accept_up_to",
            Self::WebhookAbove => "webhook_above",
            Self::CompletePickupOnPayment => "complete_pickup_on_payment",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == raw.trim())
    }

    pub const fn requires_webhook_manage(self) -> bool {
        matches!(self, Self::WebhookAbove)
    }

    pub const fn fixed_trigger(self) -> Option<EventType> {
        match self {
            Self::AcceptUpTo => Some(EventType::OrderCreated),
            Self::CompletePickupOnPayment => Some(EventType::PaymentConfirmed),
            Self::WebhookAbove => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisabledReason {
    Manual,
    HourlyLimit,
}

impl DisabledReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::HourlyLimit => "hourly_limit",
        }
    }

    pub fn i18n_key(raw: &str) -> &'static str {
        match raw {
            "hourly_limit" => "connect.automations.disabled.hourly_limit",
            _ => "connect.automations.disabled.manual",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Pending,
    Succeeded,
    Skipped,
    Failed,
}

impl RunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Succeeded => "succeeded",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }

    pub fn i18n_key(raw: &str) -> &'static str {
        match raw {
            "succeeded" => "connect.automations.run_status.succeeded",
            "skipped" => "connect.automations.run_status.skipped",
            "failed" => "connect.automations.run_status.failed",
            _ => "connect.automations.run_status.pending",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunReason {
    AccessDenied,
    AutomationOff,
    Stale,
    OrderChanged,
    EndpointOff,
    EndpointMissing,
    KeyMissing,
    AlreadySent,
    OrderNotReady,
    PaymentNotConfirmed,
    UnsupportedChannel,
    InternalError,
}

impl RunReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AccessDenied => "access_denied",
            Self::AutomationOff => "automation_off",
            Self::Stale => "stale",
            Self::OrderChanged => "order_changed",
            Self::EndpointOff => "endpoint_off",
            Self::EndpointMissing => "endpoint_missing",
            Self::KeyMissing => "key_missing",
            Self::AlreadySent => "already_sent",
            Self::OrderNotReady => "order_not_ready",
            Self::PaymentNotConfirmed => "payment_not_confirmed",
            Self::UnsupportedChannel => "unsupported_channel",
            Self::InternalError => "internal_error",
        }
    }

    pub fn i18n_key(raw: &str) -> &'static str {
        match raw {
            "access_denied" => "connect.automations.reason.access_denied",
            "automation_off" => "connect.automations.reason.automation_off",
            "stale" => "connect.automations.reason.stale",
            "order_changed" => "connect.automations.reason.order_changed",
            "endpoint_off" => "connect.automations.reason.endpoint_off",
            "endpoint_missing" => "connect.automations.reason.endpoint_missing",
            "key_missing" => "connect.automations.reason.key_missing",
            "already_sent" => "connect.automations.reason.already_sent",
            "order_not_ready" => "connect.automations.reason.order_not_ready",
            "payment_not_confirmed" => "connect.automations.reason.payment_not_confirmed",
            "unsupported_channel" => "connect.automations.reason.unsupported_channel",
            _ => "connect.automations.reason.internal_error",
        }
    }
}

pub fn parse_webhook_trigger_event(raw: &str) -> AppResult<EventType> {
    AUTOMATION_EVENTS
        .into_iter()
        .find(|ev| ev.as_str() == raw.trim())
        .ok_or(AppError::Validation(
            "connect.automations.error.invalid_event",
        ))
}

pub fn trigger_event_i18n_key(event_type: &str) -> &'static str {
    match event_type {
        "PaymentConfirmed" => "connect.automations.event.payment_confirmed",
        "PaymentRefunded" => "connect.automations.event.payment_refunded",
        _ => "connect.automations.event.order_created",
    }
}

/// Parses a monetary threshold entered in reais (`"80,00"`), enforcing `1..=MAX_ORDER_TOTAL_CENTAVOS`.
pub fn parse_threshold_centavos(raw: &str) -> AppResult<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "connect.automations.error.invalid_amount",
        ));
    }
    let value = parse_price_centavos(trimmed)
        .map_err(|_| AppError::Validation("connect.automations.error.invalid_amount"))?;
    if (1..=MAX_ORDER_TOTAL_CENTAVOS).contains(&value) {
        Ok(value)
    } else {
        Err(AppError::Validation(
            "connect.automations.error.invalid_amount",
        ))
    }
}

pub fn matches_condition(
    recipe: AutomationRecipe,
    threshold_centavos: Option<i64>,
    amount_centavos: i64,
) -> bool {
    match recipe {
        AutomationRecipe::AcceptUpTo => {
            threshold_centavos.is_some_and(|limit| amount_centavos <= limit)
        }
        AutomationRecipe::WebhookAbove => {
            threshold_centavos.is_some_and(|limit| amount_centavos > limit)
        }
        AutomationRecipe::CompletePickupOnPayment => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerFacts {
    pub order_id: String,
    pub amount_centavos: i64,
    pub payment_id: Option<String>,
    pub channel: Option<String>,
}

/// Extracts `(order_id, amount_centavos, payment_id, channel)` from the three trigger event payloads.
/// For payment events, `order_id` is always read from the payload (never `aggregate_id`).
pub fn extract_trigger_facts(
    event_type: &str,
    aggregate_id: &str,
    payload_json: &str,
) -> Option<TriggerFacts> {
    let payload: Value = serde_json::from_str(payload_json).ok()?;
    match event_type {
        "OrderCreated" => {
            let order_id = payload
                .get("order_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(aggregate_id);
            let amount_centavos = payload.get("total_centavos").and_then(Value::as_i64)?;
            let channel = payload
                .get("channel")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            Some(TriggerFacts {
                order_id: order_id.to_owned(),
                amount_centavos,
                payment_id: None,
                channel,
            })
        }
        "PaymentConfirmed" | "PaymentRefunded" => {
            let order_id = payload
                .get("order_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let amount_centavos = payload.get("amount_centavos").and_then(Value::as_i64)?;
            let payment_id = payload
                .get("payment_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(aggregate_id);
            Some(TriggerFacts {
                order_id: order_id.to_owned(),
                amount_centavos,
                payment_id: Some(payment_id.to_owned()),
                channel: None,
            })
        }
        _ => None,
    }
}

/// Event channels eligible for `accept_up_to` before inserting a run row.
pub fn is_acceptable_event_channel(channel: Option<&str>) -> bool {
    matches!(channel, Some("delivery" | "pickup" | "external"))
}

/// Storefront delivery/pickup and external orders only. Never table, counter or manual orders.
pub fn is_auto_acceptable_order(order: &Order) -> bool {
    (matches!(order.channel, OrderChannel::Delivery | OrderChannel::Pickup)
        && order.catalog_channel == "storefront")
        || order.channel == OrderChannel::External
}

/// Pickup orders only, so Fleet deliveries are never closed early.
pub fn is_auto_completable_pickup(order: &Order) -> bool {
    is_auto_acceptable_order(order) && order.fulfillment == Fulfillment::Pickup
}

pub fn retry_backoff_ms(attempts: i64) -> i64 {
    let idx = (attempts.saturating_sub(1) as usize).min(RETRY_BACKOFF_MS.len() - 1);
    RETRY_BACKOFF_MS[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condition_boundaries_and_thresholds() {
        assert_eq!(parse_threshold_centavos("80,00").unwrap(), 8_000);
        assert_eq!(parse_threshold_centavos("10000,00").unwrap(), 1_000_000);
        assert!(parse_threshold_centavos("0,00").is_err());
        assert!(parse_threshold_centavos("10000,01").is_err());
        assert!(parse_threshold_centavos("abc").is_err());
        assert!(parse_threshold_centavos("").is_err());

        assert!(matches_condition(
            AutomationRecipe::AcceptUpTo,
            Some(5_000),
            5_000
        ));
        assert!(!matches_condition(
            AutomationRecipe::AcceptUpTo,
            Some(5_000),
            5_001
        ));
        assert!(!matches_condition(
            AutomationRecipe::WebhookAbove,
            Some(5_000),
            5_000
        ));
        assert!(matches_condition(
            AutomationRecipe::WebhookAbove,
            Some(5_000),
            5_001
        ));
        assert!(matches_condition(
            AutomationRecipe::CompletePickupOnPayment,
            None,
            100
        ));
    }

    #[test]
    fn payment_events_use_payload_order_id() {
        let created = extract_trigger_facts(
            "OrderCreated",
            "ord-1",
            r#"{"order_id":"ord-1","channel":"delivery","total_centavos":4200,"item_count":2,"catalog_version":1}"#,
        )
        .unwrap();
        assert_eq!(created.order_id, "ord-1");
        assert_eq!(created.amount_centavos, 4200);
        assert_eq!(created.payment_id, None);
        assert_eq!(created.channel.as_deref(), Some("delivery"));
        assert!(is_acceptable_event_channel(created.channel.as_deref()));
        assert!(!is_acceptable_event_channel(Some("counter")));
        assert!(!is_acceptable_event_channel(Some("table")));
        assert!(!is_acceptable_event_channel(None));

        let paid = extract_trigger_facts(
            "PaymentConfirmed",
            "pay-99",
            r#"{"payment_id":"pay-99","order_id":"ord-42","amount_centavos":4200,"method":"pix_on_delivery"}"#,
        )
        .unwrap();
        assert_eq!(paid.order_id, "ord-42");
        assert_eq!(paid.amount_centavos, 4200);
        assert_eq!(paid.payment_id.as_deref(), Some("pay-99"));

        assert!(
            extract_trigger_facts("PaymentConfirmed", "pay-99", r#"{"amount_centavos":4200}"#)
                .is_none()
        );
    }
}
