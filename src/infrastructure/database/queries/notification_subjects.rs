//! Tenant-filtered reads of what a phone notification is about (order, delivery, rating, call).

use sqlx::{FromRow, SqliteExecutor};

use crate::error::AppResult;

#[derive(Debug, FromRow)]
pub struct OfferSubject {
    pub offer_state: String,
    pub expires_at: i64,
    pub offered_version: i64,
    pub delivery_state: String,
    pub delivery_version: i64,
    pub order_number: Option<i64>,
}

#[derive(Debug, FromRow)]
pub struct DeliverySubject {
    pub state: String,
    pub order_id: Option<String>,
    pub courier_id: Option<String>,
    pub assignment_no: i64,
    pub order_number: Option<i64>,
}

#[derive(Debug, FromRow)]
pub struct OrderSubject {
    pub order_number: i64,
    pub public_id: String,
    pub channel: String,
    pub fulfillment: String,
    pub state: String,
    pub acceptance_deadline_at: String,
}

#[derive(Debug, FromRow)]
pub struct OrderSchedule {
    pub scheduled_for: String,
    pub time_zone: String,
}

#[derive(Debug, FromRow)]
pub struct RatingSubject {
    pub order_number: i64,
    pub stars: i64,
}

#[derive(Debug, FromRow)]
pub struct TableCallSubject {
    pub session_id: String,
    pub kind: String,
    pub table_label: String,
}

pub async fn store_name<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT name FROM establishments WHERE id = ?1")
            .bind(establishment_id)
            .fetch_optional(executor)
            .await?,
    )
}

pub async fn account_locale<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: &str,
) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT preferred_locale FROM accounts WHERE id = ?1")
            .bind(account_id)
            .fetch_optional(executor)
            .await?,
    )
}

/// Account of an active courier who has one.
pub async fn courier_account_id<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT account_id FROM fleet_couriers
         WHERE establishment_id = ?1 AND id = ?2 AND is_active = 1 AND account_id IS NOT NULL",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn offer<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    delivery_id: &str,
    courier_id: &str,
) -> AppResult<Option<OfferSubject>> {
    Ok(sqlx::query_as(
        "SELECT o.state AS offer_state, o.expires_at, o.delivery_version AS offered_version,
                d.state AS delivery_state, d.version AS delivery_version, ord.order_number
         FROM fleet_delivery_offers o
         INNER JOIN fleet_deliveries d
            ON d.establishment_id = o.establishment_id AND d.id = o.delivery_id
         LEFT JOIN orders ord
            ON d.source = 'order' AND ord.establishment_id = d.establishment_id
           AND ord.id = d.order_id
         WHERE o.establishment_id = ?1 AND o.delivery_id = ?2 AND o.courier_id = ?3",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(courier_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn delivery<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<Option<DeliverySubject>> {
    Ok(sqlx::query_as(
        "SELECT d.state, d.order_id, d.courier_id, d.assignment_no, ord.order_number
         FROM fleet_deliveries d
         LEFT JOIN orders ord
            ON d.source = 'order' AND ord.establishment_id = d.establishment_id
           AND ord.id = d.order_id
         WHERE d.establishment_id = ?1 AND d.id = ?2",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .fetch_optional(executor)
    .await?)
}

/// Stops of the trip that are still assigned to this courier by the trip itself.
pub async fn count_assigned_trip_stops<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    trip_id: &str,
    courier_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM fleet_trip_stops s
         INNER JOIN fleet_trips t
            ON t.establishment_id = s.establishment_id AND t.id = s.trip_id
         INNER JOIN fleet_deliveries d
            ON d.establishment_id = s.establishment_id AND d.id = s.delivery_id
         WHERE s.establishment_id = ?1
           AND s.trip_id = ?2
           AND t.courier_id = ?3
           AND d.courier_id = ?3
           AND d.assignment_no = s.assignment_no
           AND d.state = 'assigned'",
    )
    .bind(establishment_id)
    .bind(trip_id)
    .bind(courier_id)
    .fetch_one(executor)
    .await?)
}

/// `true` while a delivery of the order exists that was not cancelled or returned.
pub async fn order_has_live_delivery<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM fleet_deliveries
             WHERE establishment_id = ?1 AND order_id = ?2
               AND state NOT IN ('cancelled', 'returned')
         )",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_one(executor)
    .await?)
}

pub async fn order<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<OrderSubject>> {
    Ok(sqlx::query_as(
        "SELECT order_number, public_id, channel, fulfillment, state, acceptance_deadline_at
         FROM orders
         WHERE establishment_id = ?1 AND id = ?2",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

/// Whether an automation of the owner (QR Connect) accepted the order.
pub async fn accepted_by_automation<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM connect_automation_runs r
             INNER JOIN connect_automations a
                ON a.id = r.automation_id AND a.establishment_id = r.establishment_id
             WHERE r.establishment_id = ?1 AND r.order_id = ?2
               AND r.status = 'succeeded' AND a.recipe = 'accept_up_to'
         )",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_one(executor)
    .await?)
}

/// Chosen time of a scheduled order and the time zone of the unit. `None`: not scheduled.
pub async fn order_schedule<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<OrderSchedule>> {
    Ok(sqlx::query_as(
        "SELECT sch.scheduled_for,
                COALESCE(cs.time_zone, 'America/Sao_Paulo') AS time_zone
         FROM scheduled_orders sch
         LEFT JOIN commercial_settings cs ON cs.establishment_id = sch.establishment_id
         WHERE sch.establishment_id = ?1 AND sch.order_id = ?2",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn order_has_refund<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM order_payments op
             INNER JOIN payment_refunds pr
                ON pr.establishment_id = op.establishment_id AND pr.payment_id = op.id
             WHERE op.establishment_id = ?1 AND op.order_id = ?2
         )",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_one(executor)
    .await?)
}

/// A rating of 1 or 2 stars that nobody answered or hid yet.
pub async fn open_low_rating<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<RatingSubject>> {
    Ok(sqlx::query_as(
        "SELECT o.order_number, r.stars
         FROM order_ratings r
         INNER JOIN orders o
            ON o.establishment_id = r.establishment_id AND o.id = r.order_id
         WHERE r.establishment_id = ?1 AND r.order_id = ?2
           AND r.stars <= 2 AND r.replied_at IS NULL AND r.hidden_at IS NULL",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn open_table_call<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    call_id: &str,
) -> AppResult<Option<TableCallSubject>> {
    Ok(sqlx::query_as(
        "SELECT c.session_id, c.kind, t.label AS table_label
         FROM table_waiter_calls c
         INNER JOIN table_sessions s
            ON s.establishment_id = c.establishment_id AND s.id = c.session_id
         INNER JOIN restaurant_tables t
            ON t.establishment_id = s.establishment_id AND t.id = s.table_id
         WHERE c.establishment_id = ?1 AND c.id = ?2 AND c.status = 'open'",
    )
    .bind(establishment_id)
    .bind(call_id)
    .fetch_optional(executor)
    .await?)
}

/// Creation times of the other open calls of the same kind at this table, newest first.
/// The caller parses them: stored timestamps mix `Z` and `+00:00`.
pub async fn other_open_call_times<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    session_id: &str,
    call_kind: &str,
    call_id: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT created_at FROM table_waiter_calls
         WHERE establishment_id = ?1 AND session_id = ?2
           AND status = 'open' AND kind = ?3 AND id <> ?4
         ORDER BY created_at DESC LIMIT 20",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(call_kind)
    .bind(call_id)
    .fetch_all(executor)
    .await?)
}
