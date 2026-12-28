//! Validation rules and request hashing for QR Connect write endpoints.

use std::fmt;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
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

/// A value that must be written as a JSON object. Without it, a derived struct also accepts an
/// array and fills the fields by position. The entries reach `T` one by one, so `T` still refuses
/// unknown and repeated keys.
struct ObjectOnly<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for ObjectOnly<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = T;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map))
            }
        }

        deserializer
            .deserialize_map(ObjectVisitor(PhantomData))
            .map(ObjectOnly)
    }
}

/// Refuses non-object JSON values (such as positional arrays) before delegating to `T`.
pub fn deserialize_object_only<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    ObjectOnly::deserialize(deserializer).map(|object| object.0)
}

/// Refuses non-array JSON values and array elements that are not JSON objects.
pub fn deserialize_object_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let items = Vec::<ObjectOnly<T>>::deserialize(deserializer)?;
    Ok(items.into_iter().map(|object| object.0).collect())
}

/// Like [`deserialize_object_vec`], but keeps at most `max` elements in memory and skips the rest
/// without building them: a caller that asks for one more than its limit still sees that the list
/// is too long.
pub fn deserialize_object_vec_up_to<'de, D, T>(
    deserializer: D,
    max: usize,
) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct UpTo<T>(usize, PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for UpTo<T> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an array of JSON objects")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while items.len() < self.0 {
                match seq.next_element::<ObjectOnly<T>>()? {
                    Some(object) => items.push(object.0),
                    None => return Ok(items),
                }
            }
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(items)
        }
    }

    deserializer.deserialize_seq(UpTo(max, PhantomData))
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

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Payment {
        method: String,
    }

    #[derive(Debug, Deserialize)]
    struct Order {
        #[serde(deserialize_with = "deserialize_object_only")]
        payment: Payment,
        #[serde(deserialize_with = "deserialize_object_vec")]
        lines: Vec<Payment>,
    }

    fn two_at_most<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Payment>, D::Error> {
        deserialize_object_vec_up_to(deserializer, 2)
    }

    #[derive(Debug, Deserialize)]
    struct Short {
        #[serde(deserialize_with = "two_at_most")]
        lines: Vec<Payment>,
    }

    #[test]
    fn a_bounded_list_keeps_the_first_elements_and_skips_the_rest() {
        let kept = |raw: &str| serde_json::from_str::<Short>(raw).map(|short| short.lines.len());
        let line = r#"{"method":"pix"}"#;
        assert_eq!(kept(r#"{"lines":[]}"#).unwrap(), 0);
        assert_eq!(kept(&format!(r#"{{"lines":[{line}]}}"#)).unwrap(), 1);
        assert_eq!(
            kept(&format!(r#"{{"lines":[{line},{line},{line},7]}}"#)).unwrap(),
            2
        );
        for refused in [
            r#"{"lines":{}}"#.to_owned(),
            r#"{"lines":[["pix"]]}"#.to_owned(),
            format!(r#"{{"lines":[{line},{line},{line}"#),
        ] {
            assert!(kept(&refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn nested_values_must_be_objects_without_repeated_or_unknown_keys() {
        let order: Order =
            serde_json::from_str(r#"{"payment":{"method":"cash"},"lines":[{"method":"pix"}]}"#)
                .unwrap();
        assert_eq!(
            (
                order.payment.method.as_str(),
                order.lines[0].method.as_str()
            ),
            ("cash", "pix")
        );
        for payment in [
            r#"["cash"]"#,
            "null",
            r#"{"method":"cash","method":"pix"}"#,
            r#"{"method":"cash","extra":1}"#,
        ] {
            let in_payment = format!(r#"{{"payment":{payment},"lines":[]}}"#);
            let in_line = format!(r#"{{"payment":{{"method":"cash"}},"lines":[{payment}]}}"#);
            assert!(
                serde_json::from_str::<Order>(&in_payment).is_err(),
                "{in_payment}"
            );
            assert!(
                serde_json::from_str::<Order>(&in_line).is_err(),
                "{in_line}"
            );
        }
    }
}
