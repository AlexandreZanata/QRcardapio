//! Small parsing helpers shared by the Stripe webhook translation, including
//! the shared-account ownership check: an event is ours when its metadata
//! says `app = qrcardapio` or carries our billing reference as a UUID.

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::Value;

pub(super) fn text<'a>(object: &'a Value, path: &[&str]) -> Option<&'a str> {
    value_at(object, path).and_then(Value::as_str)
}

pub(super) fn value_at<'a>(object: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(object, |value, key| value.get(*key))
}

pub(super) fn timestamp(unix: i64) -> Option<String> {
    DateTime::from_timestamp(unix, 0).map(|at| at.format("%Y-%m-%d %H:%M:%S").to_string())
}

/// Billing dates follow UTC-03:00 like every other provider.
pub(super) fn billing_date(unix: i64) -> Option<NaiveDate> {
    let offset = FixedOffset::west_opt(3 * 3600)?;
    DateTime::from_timestamp(unix, 0).map(|at| at.with_timezone(&offset).date_naive())
}

/// The Stripe account is shared with another product, so events belonging to
/// it must be ignored instead of applied (or rejected).
pub(super) fn is_ours(metadata: Option<&Value>) -> bool {
    let Some(metadata) = metadata else {
        return false;
    };
    metadata.get("app").and_then(Value::as_str) == Some("qrcardapio")
        || metadata
            .get("reference")
            .and_then(Value::as_str)
            .is_some_and(|reference| uuid::Uuid::parse_str(reference).is_ok())
}
