//! SQLite queries for QR Fleet dispatch settings, order proof codes, and consumer tracking views.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::fleet::dispatch::{
    DEFAULT_MAX_ACTIVE_PER_COURIER, DEFAULT_OFFER_TIMEOUT_SECONDS,
};
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DispatchSettingsRow {
    pub auto_assign_enabled: i64,
    pub auto_assign_since: Option<String>,
    pub offer_timeout_seconds: i64,
    pub max_active_per_courier: i64,
    pub customer_tracking_enabled: i64,
}

impl Default for DispatchSettingsRow {
    fn default() -> Self {
        Self {
            auto_assign_enabled: 0,
            auto_assign_since: None,
            offer_timeout_seconds: DEFAULT_OFFER_TIMEOUT_SECONDS,
            max_active_per_courier: DEFAULT_MAX_ACTIVE_PER_COURIER,
            customer_tracking_enabled: 0,
        }
    }
}

pub async fn get_settings<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<DispatchSettingsRow> {
    let row: Option<DispatchSettingsRow> = sqlx::query_as(
        "SELECT auto_assign_enabled, auto_assign_since, offer_timeout_seconds,
                max_active_per_courier, customer_tracking_enabled
         FROM fleet_dispatch_settings
         WHERE establishment_id = ?",
    )
    .bind(establishment_id)
    .fetch_optional(executor)
    .await?;
    Ok(row.unwrap_or_default())
}

pub struct UpsertDispatchSettings<'a> {
    pub establishment_id: &'a str,
    pub auto_assign_enabled: bool,
    pub auto_assign_since: Option<&'a str>,
    pub offer_timeout_seconds: i64,
    pub max_active_per_courier: i64,
    pub customer_tracking_enabled: bool,
    pub now_iso: &'a str,
}

pub async fn upsert_settings_in(
    tx: &mut Transaction<'_, Sqlite>,
    settings: UpsertDispatchSettings<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_dispatch_settings (
            establishment_id, auto_assign_enabled, auto_assign_since,
            offer_timeout_seconds, max_active_per_courier, customer_tracking_enabled, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
            auto_assign_enabled = excluded.auto_assign_enabled,
            auto_assign_since = excluded.auto_assign_since,
            offer_timeout_seconds = excluded.offer_timeout_seconds,
            max_active_per_courier = excluded.max_active_per_courier,
            customer_tracking_enabled = excluded.customer_tracking_enabled,
            updated_at = excluded.updated_at",
    )
    .bind(settings.establishment_id)
    .bind(i64::from(settings.auto_assign_enabled))
    .bind(settings.auto_assign_since)
    .bind(settings.offer_timeout_seconds)
    .bind(settings.max_active_per_courier)
    .bind(i64::from(settings.customer_tracking_enabled))
    .bind(settings.now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn insert_proof_code_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    proof_code: &str,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_delivery_proof_codes (delivery_id, establishment_id, proof_code, created_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(delivery_id) DO NOTHING",
    )
    .bind(delivery_id)
    .bind(establishment_id)
    .bind(proof_code)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn delete_proof_code_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM fleet_delivery_proof_codes
         WHERE establishment_id = ? AND delivery_id = ?",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TrackingDeliveryRow {
    pub id: String,
    pub state: String,
    pub version: i64,
    pub courier_id: Option<String>,
    pub courier_name: Option<String>,
    pub courier_active: i64,
    pub courier_account_id: Option<String>,
    pub assignment_no: i64,
    pub proof_code: Option<String>,
    pub base_location_opted_in: i64,
    pub customer_location_opted_in: i64,
}

/// Looks up the active Fleet delivery for a storefront order using `idx_fleet_deliveries_active_order`.
pub async fn get_tracking_delivery<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<TrackingDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.state, d.version, d.courier_id,
                f.display_name AS courier_name,
                COALESCE(f.is_active, 0) AS courier_active,
                f.account_id AS courier_account_id,
                d.assignment_no,
                pc.proof_code,
                COALESCE(bc.opted_in, 0) AS base_location_opted_in,
                CASE
                    WHEN cc.opted_in = 1
                     AND f.account_id IS NOT NULL
                     AND cc.account_id = f.account_id
                    THEN 1
                    ELSE 0
                END AS customer_location_opted_in
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers f
           ON f.establishment_id = d.establishment_id AND f.id = d.courier_id
         LEFT JOIN fleet_delivery_proof_codes pc
           ON pc.establishment_id = d.establishment_id AND pc.delivery_id = d.id
         LEFT JOIN fleet_courier_location_consents bc
           ON bc.establishment_id = d.establishment_id AND bc.courier_id = d.courier_id
         LEFT JOIN fleet_courier_customer_location_consents cc
           ON cc.establishment_id = d.establishment_id AND cc.courier_id = d.courier_id
         WHERE d.establishment_id = ?
           AND d.order_id = ?
           AND d.state NOT IN ('cancelled', 'returned')
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PickedUpStopRow {
    pub delivery_id: String,
    pub position: Option<i64>,
    pub picked_up_at: Option<String>,
}

/// Returns `(stop_rows, ended_at_timestamps)` for determining whether `delivery_id` is the
/// courier's next stop and whether a previous stop ended within the cooldown window.
pub async fn load_courier_stop_context(
    pool: &sqlx::SqlitePool,
    establishment_id: &str,
    delivery_id: &str,
    assignment_no: i64,
    courier_id: &str,
) -> AppResult<(Vec<PickedUpStopRow>, Vec<String>, bool)> {
    let trip_id: Option<String> = sqlx::query_scalar(
        "SELECT t.id
         FROM fleet_trip_stops s
         INNER JOIN fleet_trips t
           ON t.establishment_id = s.establishment_id AND t.id = s.trip_id
         WHERE s.establishment_id = ?
           AND s.delivery_id = ?
           AND s.assignment_no = ?
           AND t.courier_id = ?
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(assignment_no)
    .bind(courier_id)
    .fetch_optional(pool)
    .await?;

    if let Some(tid) = trip_id {
        let stops: Vec<PickedUpStopRow> = sqlx::query_as(
            "SELECT d.id AS delivery_id, s.position, d.picked_up_at
             FROM fleet_trip_stops s
             INNER JOIN fleet_trips t
               ON t.establishment_id = s.establishment_id AND t.id = s.trip_id
             INNER JOIN fleet_deliveries d
               ON d.establishment_id = s.establishment_id
              AND d.id = s.delivery_id
              AND d.courier_id = t.courier_id
              AND d.assignment_no = s.assignment_no
             WHERE s.establishment_id = ? AND s.trip_id = ? AND d.state = 'picked_up'
             ORDER BY s.position ASC",
        )
        .bind(establishment_id)
        .bind(&tid)
        .fetch_all(pool)
        .await?;
        let ended: Vec<String> = sqlx::query_scalar(
            "SELECT COALESCE(d.delivered_at, d.failed_at, d.returned_at, d.cancelled_at)
             FROM fleet_trip_stops s
             INNER JOIN fleet_deliveries d
               ON d.establishment_id = s.establishment_id AND d.id = s.delivery_id
             WHERE s.establishment_id = ?
               AND s.trip_id = ?
               AND d.id <> ?
               AND COALESCE(d.delivered_at, d.failed_at, d.returned_at, d.cancelled_at) IS NOT NULL",
        )
        .bind(establishment_id)
        .bind(&tid)
        .bind(delivery_id)
        .fetch_all(pool)
        .await?;
        Ok((stops, ended, true))
    } else {
        let stops: Vec<PickedUpStopRow> = sqlx::query_as(
            "SELECT d.id AS delivery_id, NULL AS position, d.picked_up_at
             FROM fleet_deliveries d
             WHERE d.establishment_id = ?
               AND d.courier_id = ?
               AND d.state = 'picked_up'",
        )
        .bind(establishment_id)
        .bind(courier_id)
        .fetch_all(pool)
        .await?;
        let ended: Vec<String> = sqlx::query_scalar(
            "SELECT COALESCE(d.delivered_at, d.failed_at)
             FROM fleet_deliveries d
             WHERE d.establishment_id = ?
               AND d.courier_id = ?
               AND d.id <> ?
               AND d.state IN ('delivered', 'failed')
               AND COALESCE(d.delivered_at, d.failed_at) IS NOT NULL",
        )
        .bind(establishment_id)
        .bind(courier_id)
        .bind(delivery_id)
        .fetch_all(pool)
        .await?;
        Ok((stops, ended, false))
    }
}
