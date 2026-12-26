//! SQLite queries for delivery scheduling settings and immutable `scheduled_orders` rows.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqliteConnection, SqliteExecutor, Transaction};

use crate::domain::delivery::schedule::{
    DeliveryScheduleSettings, normalize_slot_utc, parse_scheduled_for,
};
use crate::error::{AppError, AppResult};

#[derive(sqlx::FromRow)]
struct ScheduleSettingsRow {
    scheduling_enabled: bool,
    min_notice_minutes: i64,
    days_ahead: i64,
    slot_interval_minutes: i64,
    max_orders_per_slot: Option<i64>,
}

impl From<ScheduleSettingsRow> for DeliveryScheduleSettings {
    fn from(row: ScheduleSettingsRow) -> Self {
        Self {
            scheduling_enabled: row.scheduling_enabled,
            min_notice_minutes: row.min_notice_minutes,
            days_ahead: row.days_ahead,
            slot_interval_minutes: row.slot_interval_minutes,
            max_orders_per_slot: row.max_orders_per_slot,
        }
    }
}

pub async fn get_settings_or_default<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<DeliveryScheduleSettings> {
    let row: Option<ScheduleSettingsRow> = sqlx::query_as(
        "SELECT scheduling_enabled, min_notice_minutes, days_ahead,
                slot_interval_minutes, max_orders_per_slot
         FROM delivery_schedule_settings
         WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(executor)
    .await?;
    Ok(row.map_or_else(DeliveryScheduleSettings::default, Into::into))
}

pub async fn upsert_settings_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    settings: &DeliveryScheduleSettings,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO delivery_schedule_settings (
            establishment_id, scheduling_enabled, min_notice_minutes, days_ahead,
            slot_interval_minutes, max_orders_per_slot, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
            scheduling_enabled = excluded.scheduling_enabled,
            min_notice_minutes = excluded.min_notice_minutes,
            days_ahead = excluded.days_ahead,
            slot_interval_minutes = excluded.slot_interval_minutes,
            max_orders_per_slot = excluded.max_orders_per_slot,
            updated_at = excluded.updated_at",
    )
    .bind(est_id)
    .bind(settings.scheduling_enabled)
    .bind(settings.min_notice_minutes)
    .bind(settings.days_ahead)
    .bind(settings.slot_interval_minutes)
    .bind(settings.max_orders_per_slot)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    scheduled_for: DateTime<Utc>,
) -> AppResult<()> {
    let iso = normalize_slot_utc(scheduled_for);
    sqlx::query(
        "INSERT INTO scheduled_orders (order_id, establishment_id, scheduled_for)
         VALUES (?, ?, ?)",
    )
    .bind(order_id)
    .bind(est_id)
    .bind(iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_for_order<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_id: &str,
) -> AppResult<Option<DateTime<Utc>>> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT scheduled_for FROM scheduled_orders
         WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?;
    raw.map(|value| {
        parse_scheduled_for(&value)
            .map_err(|_| AppError::Internal("invalid stored scheduled_for timestamp".into()))
    })
    .transpose()
}

/// Counts non-rejected, non-cancelled orders already booked for one exact UTC slot.
pub async fn count_active_for_slot<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    slot_utc: DateTime<Utc>,
) -> AppResult<i64> {
    let iso = normalize_slot_utc(slot_utc);
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM scheduled_orders s
         INNER JOIN orders o
           ON o.establishment_id = s.establishment_id AND o.id = s.order_id
         WHERE s.establishment_id = ? AND s.scheduled_for = ?
           AND o.state NOT IN ('rejected', 'cancelled')",
    )
    .bind(est_id)
    .bind(iso)
    .fetch_one(executor)
    .await?)
}

/// Counts non-rejected, non-cancelled orders per UTC slot starting from `from_utc`.
pub async fn active_slot_counts_from<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    from_utc: DateTime<Utc>,
) -> AppResult<HashMap<String, i64>> {
    let iso = normalize_slot_utc(from_utc);
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT s.scheduled_for, COUNT(*)
         FROM scheduled_orders s
         INNER JOIN orders o
           ON o.establishment_id = s.establishment_id AND o.id = s.order_id
         WHERE s.establishment_id = ? AND s.scheduled_for >= ?
           AND o.state NOT IN ('rejected', 'cancelled')
         GROUP BY s.scheduled_for",
    )
    .bind(est_id)
    .bind(iso)
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Loads `scheduled_for` for every given order id in one query.
pub async fn map_for_orders<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_ids: &[String],
) -> AppResult<HashMap<String, DateTime<Utc>>> {
    if order_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb: sqlx::QueryBuilder<Sqlite> = sqlx::QueryBuilder::new(
        "SELECT order_id, scheduled_for FROM scheduled_orders WHERE establishment_id = ",
    );
    qb.push_bind(est_id);
    qb.push(" AND order_id IN (");
    let mut sep = qb.separated(", ");
    for id in order_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(")");
    let rows: Vec<(String, String)> = qb.build_query_as().fetch_all(executor).await?;
    let mut out = HashMap::with_capacity(rows.len());
    for (order_id, raw) in rows {
        if let Ok(dt) = parse_scheduled_for(&raw) {
            out.insert(order_id, dt);
        }
    }
    Ok(out)
}

/// Loads the earliest stored kitchen ticket release moment (`MIN(r.release_at)`) per order.
pub async fn map_ticket_releases_for_orders<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_ids: &[String],
) -> AppResult<HashMap<String, DateTime<Utc>>> {
    if order_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb: sqlx::QueryBuilder<Sqlite> = sqlx::QueryBuilder::new(
        "SELECT t.order_id, MIN(r.release_at)
         FROM kitchen_tickets t
         CROSS JOIN kitchen_ticket_releases r
           ON r.establishment_id = t.establishment_id AND r.ticket_id = t.id
         WHERE t.establishment_id = ",
    );
    qb.push_bind(est_id);
    qb.push(" AND t.order_id IN (");
    let mut sep = qb.separated(", ");
    for id in order_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(") GROUP BY t.order_id");
    let rows: Vec<(String, String)> = qb.build_query_as().fetch_all(executor).await?;
    let mut out = HashMap::with_capacity(rows.len());
    for (order_id, raw) in rows {
        if let Ok(dt) = parse_scheduled_for(&raw) {
            out.insert(order_id, dt);
        }
    }
    Ok(out)
}

/// Loads each order's delivery zone `eta_max_minutes` when the zone still exists.
pub async fn map_zone_etas_for_orders<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_ids: &[String],
) -> AppResult<HashMap<String, i64>> {
    if order_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb: sqlx::QueryBuilder<Sqlite> = sqlx::QueryBuilder::new(
        "SELECT m.order_id, z.eta_max_minutes
         FROM delivery_order_metadata m
         CROSS JOIN delivery_zones z
           ON z.establishment_id = m.establishment_id AND z.id = m.zone_id
         WHERE m.establishment_id = ",
    );
    qb.push_bind(est_id);
    qb.push(" AND m.order_id IN (");
    let mut sep = qb.separated(", ");
    for id in order_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(")");
    let rows: Vec<(String, i64)> = qb.build_query_as().fetch_all(executor).await?;
    Ok(rows.into_iter().collect())
}
