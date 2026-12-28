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

pub async fn has_proof_code_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM fleet_delivery_proof_codes
             WHERE establishment_id = ? AND delivery_id = ?
         )",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .fetch_one(&mut **tx)
    .await?)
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
    pub trip_id: Option<String>,
    pub position: Option<i64>,
    pub picked_up_at: Option<String>,
}

/// Returns all `picked_up` deliveries of `(establishment_id, courier_id)` with their optional
/// valid trip/position, plus the single latest `delivered_at`/`failed_at` timestamp (any state,
/// including `returned`, and any `delivered`/`failed` transition whose `actor_account_id` matches
/// the courier's current account so reassigned deliveries still honor the 60 s cooldown).
pub async fn load_courier_stop_context(
    pool: &sqlx::SqlitePool,
    establishment_id: &str,
    delivery_id: &str,
    courier_id: &str,
    courier_account_id: Option<&str>,
) -> AppResult<(Vec<PickedUpStopRow>, Option<String>)> {
    let stops: Vec<PickedUpStopRow> = sqlx::query_as(
        "SELECT d.id AS delivery_id,
                ts.trip_id AS trip_id,
                ts.position AS position,
                d.picked_up_at AS picked_up_at
         FROM fleet_deliveries d
         LEFT JOIN (
             SELECT s.delivery_id, s.assignment_no, s.trip_id, s.position
             FROM fleet_trip_stops s
             INNER JOIN fleet_trips t
               ON t.establishment_id = s.establishment_id
              AND t.id = s.trip_id
              AND t.courier_id = ?2
             WHERE s.establishment_id = ?1
         ) ts
           ON ts.delivery_id = d.id
          AND ts.assignment_no = d.assignment_no
         WHERE d.establishment_id = ?1
           AND d.courier_id = ?2
           AND d.state = 'picked_up'",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_all(pool)
    .await?;

    let latest_ended: Option<String> = sqlx::query_scalar(
        "SELECT ts FROM (
             SELECT d.delivered_at AS ts
             FROM fleet_deliveries d
             WHERE d.establishment_id = ?1
               AND d.courier_id = ?2
               AND d.id <> ?3
               AND d.delivered_at IS NOT NULL
             UNION ALL
             SELECT d.failed_at AS ts
             FROM fleet_deliveries d
             WHERE d.establishment_id = ?1
               AND d.courier_id = ?2
               AND d.id <> ?3
               AND d.failed_at IS NOT NULL
             UNION ALL
             SELECT tr.created_at AS ts
             FROM fleet_delivery_transitions tr
             WHERE ?4 IS NOT NULL
               AND tr.establishment_id = ?1
               AND tr.delivery_id <> ?3
               AND tr.to_state IN ('delivered', 'failed')
               AND tr.actor_account_id = ?4
         )
         ORDER BY unixepoch(ts, 'subsec') DESC
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .bind(delivery_id)
    .bind(courier_account_id)
    .fetch_optional(pool)
    .await?;

    Ok((stops, latest_ended))
}
