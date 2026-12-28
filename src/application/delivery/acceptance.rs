//! Shared acceptance promise calculation for storefront delivery and pickup orders.

use chrono::{DateTime, Duration, Utc};
use sqlx::SqliteConnection;

use crate::domain::delivery::schedule::scheduled_lead_minutes;
use crate::domain::delivery::storefront::DEFAULT_PREP_MINUTES;
use crate::error::AppResult;
use crate::infrastructure::database::queries::{delivery_orders, delivery_schedule};

/// Computes `promised_at` for accepting a storefront order.
/// Uses `scheduled_for` when the order is scheduled and no manual override was supplied.
pub async fn acceptance_promise_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    order_id: &str,
    delivery: bool,
    prep_minutes: Option<i64>,
    now: DateTime<Utc>,
) -> AppResult<DateTime<Utc>> {
    let scheduled_for = delivery_schedule::get_for_order(&mut *conn, est_id, order_id).await?;
    if let (Some(sched), None) = (scheduled_for, prep_minutes) {
        return Ok(sched);
    }
    let (default_prep, zone_eta) = if prep_minutes.is_none() || delivery {
        delivery_orders::acceptance_estimates(&mut *conn, est_id, order_id, delivery).await?
    } else {
        (None, 0)
    };
    let prep = prep_minutes
        .or(default_prep)
        .unwrap_or(DEFAULT_PREP_MINUTES)
        .clamp(1, 240);
    let lead = scheduled_lead_minutes(prep, delivery, Some(zone_eta));
    Ok(now + Duration::minutes(lead))
}
