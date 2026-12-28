//! SQLite queries for courier location opt-in consent metadata ONLY (ADR-020).
//! No coordinates are ever persisted in SQLite.

use sqlx::SqlitePool;

use crate::error::AppResult;

pub async fn is_opted_in(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<bool> {
    let flag: Option<i64> = sqlx::query_scalar(
        "SELECT opted_in FROM fleet_courier_location_consents
         WHERE establishment_id = ? AND courier_id = ?",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_optional(pool)
    .await?;
    Ok(flag == Some(1))
}

pub async fn set_opted_in(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    opted_in: bool,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_courier_location_consents (
            establishment_id, courier_id, opted_in, updated_at
         ) VALUES (?, ?, ?, ?)
         ON CONFLICT(establishment_id, courier_id) DO UPDATE SET
            opted_in = excluded.opted_in,
            updated_at = excluded.updated_at",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .bind(i64::from(opted_in))
    .bind(now_iso)
    .execute(pool)
    .await?;
    Ok(())
}

/// Deliveries of an active courier in `assigned` or `picked_up` state.
pub async fn list_active_delivery_ids_for_courier(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT d.id FROM fleet_deliveries d
         INNER JOIN fleet_couriers f
           ON f.establishment_id = d.establishment_id AND f.id = d.courier_id AND f.is_active = 1
         WHERE d.establishment_id = ? AND d.courier_id = ?
           AND d.state IN ('assigned', 'picked_up')",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_all(pool)
    .await?)
}

/// Returns `(delivery_id, courier_id)` pairs that are currently active and belong to opted-in couriers.
pub async fn list_eligible_active_deliveries(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.courier_id
         FROM fleet_deliveries d
         INNER JOIN fleet_courier_location_consents c
           ON c.establishment_id = d.establishment_id
          AND c.courier_id = d.courier_id
          AND c.opted_in = 1
         INNER JOIN fleet_couriers f
           ON f.establishment_id = d.establishment_id AND f.id = d.courier_id AND f.is_active = 1
         WHERE d.establishment_id = ?
           AND d.courier_id IS NOT NULL
           AND d.state IN ('assigned', 'picked_up')",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

/// Separate consent for sharing an approximate position with the next stop's customer.
/// Counts only when the consent row's `account_id` still matches `fleet_couriers.account_id`.
pub async fn is_customer_opted_in(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    let flag: Option<i64> = sqlx::query_scalar(
        "SELECT c.opted_in
         FROM fleet_courier_customer_location_consents c
         INNER JOIN fleet_couriers f
           ON f.establishment_id = c.establishment_id
          AND f.id = c.courier_id
          AND f.account_id = c.account_id
         WHERE c.establishment_id = ?
           AND c.courier_id = ?
           AND c.account_id = ?",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    Ok(flag == Some(1))
}

pub async fn set_customer_opted_in(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    account_id: &str,
    opted_in: bool,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_courier_customer_location_consents (
            establishment_id, courier_id, account_id, opted_in, updated_at
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(establishment_id, courier_id) DO UPDATE SET
            account_id = excluded.account_id,
            opted_in = excluded.opted_in,
            updated_at = excluded.updated_at",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .bind(account_id)
    .bind(i64::from(opted_in))
    .bind(now_iso)
    .execute(pool)
    .await?;
    Ok(())
}
