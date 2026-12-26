//! Validation rules and request hashing for QR Connect write endpoints.

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::domain::commerce::order::{CancelReason, Fulfillment, RejectReason};
use crate::domain::commerce::order_payment::RefundReason;
use crate::domain::commerce::pricing::MAX_ORDER_TOTAL_CENTAVOS;
use crate::domain::product::MAX_PRICE_CENTAVOS;
use crate::error::{AppError, AppResult};

pub const IDEMPOTENCY_RETENTION_DAYS: i64 = 7;
pub const MAX_IDEMPOTENCY_KEY_LEN: usize = 128;
pub const MAX_EXTERNAL_REF_LEN: usize = 64;
pub const MAX_EXTERNAL_LABEL_LEN: usize = 40;
pub const MAX_EXTERNAL_NOTE_LEN: usize = 280;
pub const MAX_EXTERNAL_ORDER_LINES: usize = 50;
pub const EXTERNAL_CATALOG_CHANNEL: &str = "external";
pub const EXTERNAL_ORDER_RETENTION_DAYS: i64 = 7;

pub const CATEGORY_NAME_MAX: usize = 80;
pub const CATEGORY_DESC_MAX: usize = 240;
pub const PRODUCT_NAME_MAX: usize = 100;
pub const PRODUCT_DESC_MAX: usize = 320;

/// Deserializes a field that may be omitted (`None`), but refuses an explicit JSON `null`.
pub fn reject_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Refuses non-object JSON values (such as positional arrays) before delegating to `T`.
pub fn deserialize_object_only<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if !value.is_object() {
        return Err(serde::de::Error::custom("expected JSON object"));
    }
    T::deserialize(value).map_err(serde::de::Error::custom)
}

/// Refuses non-array JSON values and array elements that are not JSON objects.
pub fn deserialize_object_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let Value::Array(items) = value else {
        return Err(serde::de::Error::custom("expected JSON array"));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !item.is_object() {
            return Err(serde::de::Error::custom("expected JSON object element"));
        }
        out.push(T::deserialize(item).map_err(serde::de::Error::custom)?);
    }
    Ok(out)
}

/// Accepts 1 to 128 visible ASCII bytes (`0x21..=0x7E`), rejecting whitespace and control chars.
pub fn validate_idempotency_key(raw: &str) -> AppResult<&str> {
    if raw.is_empty()
        || raw.len() > MAX_IDEMPOTENCY_KEY_LEN
        || !raw.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(AppError::Validation(
            "connect.error.invalid_idempotency_key",
        ));
    }
    Ok(raw)
}

/// Hashes `(method, path, body)` with length prefixes so distinct boundaries never collide.
pub fn idempotency_request_hash(method: &str, path: &str, body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(method.len().to_string().as_bytes());
    hasher.update(b":");
    hasher.update(method.as_bytes());
    hasher.update(b"\0");
    hasher.update(path.len().to_string().as_bytes());
    hasher.update(b":");
    hasher.update(path.as_bytes());
    hasher.update(b"\0");
    hasher.update(body);
    hex::encode(hasher.finalize())
}

pub fn validate_required_text(
    raw: &str,
    max_chars: usize,
    err_key: &'static str,
) -> AppResult<String> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > max_chars || trimmed.chars().any(char::is_control) {
        return Err(AppError::Validation(err_key));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_optional_text(
    raw: &str,
    max_chars: usize,
    err_key: &'static str,
) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > max_chars || trimmed.chars().any(char::is_control) {
        return Err(AppError::Validation(err_key));
    }
    Ok(trimmed.to_owned())
}

/// Matches dashboard `<textarea>` descriptions: preserves line breaks and tabs while refusing
/// other control characters.
pub fn validate_description_text(
    raw: &str,
    max_chars: usize,
    err_key: &'static str,
) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > max_chars
        || trimmed
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(AppError::Validation(err_key));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_product_price(value: i64) -> AppResult<i64> {
    if (0..=MAX_PRICE_CENTAVOS).contains(&value) {
        Ok(value)
    } else {
        Err(AppError::Validation("error.invalid_price"))
    }
}

pub fn validate_option_price(value: i64) -> AppResult<i64> {
    if (0..=MAX_ORDER_TOTAL_CENTAVOS).contains(&value) {
        Ok(value)
    } else {
        Err(AppError::Validation("commerce.catalog.invalid_options"))
    }
}

pub fn validate_external_reference(raw: &str) -> AppResult<String> {
    validate_required_text(
        raw,
        MAX_EXTERNAL_REF_LEN,
        "connect.error.invalid_external_reference",
    )
}

pub fn validate_external_label(raw: Option<&str>) -> AppResult<String> {
    match raw {
        None => Ok(String::new()),
        Some(value) => validate_optional_text(
            value,
            MAX_EXTERNAL_LABEL_LEN,
            "connect.error.invalid_external_order",
        ),
    }
}

pub fn validate_external_note(raw: Option<&str>) -> AppResult<String> {
    match raw {
        None => Ok(String::new()),
        Some(value) => validate_optional_text(
            value,
            MAX_EXTERNAL_NOTE_LEN,
            "connect.error.invalid_external_order",
        ),
    }
}

pub fn parse_external_fulfillment(raw: &str) -> AppResult<Fulfillment> {
    match raw.trim() {
        "pickup" => Ok(Fulfillment::Pickup),
        "delivery" => Ok(Fulfillment::Delivery),
        _ => Err(AppError::Validation("connect.error.invalid_external_order")),
    }
}

pub fn parse_cancel_reason(raw: &str) -> AppResult<CancelReason> {
    match raw.trim() {
        "consumer_request" => Ok(CancelReason::ConsumerRequest),
        "item_unavailable" => Ok(CancelReason::ItemUnavailable),
        "delivery_failed" => Ok(CancelReason::DeliveryFailed),
        "payment_issue" => Ok(CancelReason::PaymentIssue),
        "other" => Ok(CancelReason::Other),
        _ => Err(AppError::Validation("connect.error.invalid_reason")),
    }
}

pub fn parse_staff_reject_reason(raw: &str) -> AppResult<RejectReason> {
    match raw.trim() {
        "closed" => Ok(RejectReason::Closed),
        "item_unavailable" => Ok(RejectReason::ItemUnavailable),
        "address_not_served" => Ok(RejectReason::AddressNotServed),
        "too_busy" => Ok(RejectReason::TooBusy),
        "suspected_fraud" => Ok(RejectReason::SuspectedFraud),
        "other" => Ok(RejectReason::Other),
        _ => Err(AppError::Validation("connect.error.invalid_reason")),
    }
}

pub fn parse_refund_reason(raw: &str) -> AppResult<RefundReason> {
    match raw.trim() {
        "order_cancelled" => Ok(RefundReason::OrderCancelled),
        "customer_request" => Ok(RefundReason::CustomerRequest),
        "payment_error" => Ok(RefundReason::PaymentError),
        "other" => Ok(RefundReason::Other),
        _ => Err(AppError::Validation("delivery.invalid_reason")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_idempotency_key_and_hashes_boundaries() {
        assert!(validate_idempotency_key("abc-123_XYZ").is_ok());
        assert!(validate_idempotency_key("").is_err());
        assert!(validate_idempotency_key("has space").is_err());
        assert!(validate_idempotency_key("tab\tkey").is_err());
        assert!(validate_idempotency_key("café").is_err());
        assert!(validate_idempotency_key(&"k".repeat(128)).is_ok());
        assert!(validate_idempotency_key(&"k".repeat(129)).is_err());

        let h1 = idempotency_request_hash("POST", "/a", b"bc");
        let h2 = idempotency_request_hash("POST", "/ab", b"c");
        assert_ne!(h1, h2);
        assert_eq!(h1.len(), 64);
    }

    #[test]
    fn validates_external_order_fields() {
        assert_eq!(validate_external_reference("  ext-1  ").unwrap(), "ext-1");
        assert!(validate_external_reference("").is_err());
        assert!(validate_external_reference(&"r".repeat(65)).is_err());
        assert!(validate_external_reference("a\nb").is_err());
        assert!(validate_external_label(Some(&"l".repeat(41))).is_err());
        assert!(validate_external_note(Some(&"n".repeat(281))).is_err());
        assert_eq!(
            parse_external_fulfillment("pickup").unwrap(),
            Fulfillment::Pickup
        );
        assert_eq!(
            parse_external_fulfillment("delivery").unwrap(),
            Fulfillment::Delivery
        );
        assert!(parse_external_fulfillment("in_venue").is_err());
        assert_eq!(
            validate_description_text("Linha 1\r\nLinha 2\tOK", PRODUCT_DESC_MAX, "err").unwrap(),
            "Linha 1\r\nLinha 2\tOK"
        );
        assert!(validate_description_text("Bad\u{0007}bell", PRODUCT_DESC_MAX, "err").is_err());
        assert!(validate_optional_text("Line 1\nLine 2", MAX_EXTERNAL_NOTE_LEN, "err").is_err());
    }
}
