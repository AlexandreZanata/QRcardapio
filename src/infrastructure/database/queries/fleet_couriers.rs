//! SQLite queries for QR Fleet settings, couriers, and append-only availability history.

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FleetCourierRow {
    pub id: String,
    pub account_id: Option<String>,
    pub display_name: String,
    pub phone: String,
    pub vehicle_kind: String,
    pub fee_per_delivery_centavos: i64,
    pub availability: String,
    pub is_active: i64,
}

pub async fn get_proof_mode<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<String> {
    let mode: Option<String> =
        sqlx::query_scalar("SELECT proof_mode FROM fleet_settings WHERE establishment_id = ?")
            .bind(establishment_id)
            .fetch_optional(executor)
            .await?;
    Ok(mode.unwrap_or_else(|| "none".to_owned()))
}

pub async fn upsert_proof_mode_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    proof_mode: &str,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_settings (establishment_id, proof_mode, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
           proof_mode = excluded.proof_mode, updated_at = excluded.updated_at",
    )
    .bind(establishment_id)
    .bind(proof_mode)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn upsert_proof_mode(
    pool: &SqlitePool,
    establishment_id: &str,
    proof_mode: &str,
    now_iso: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    upsert_proof_mode_in(&mut tx, establishment_id, proof_mode, now_iso).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn list_couriers<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<FleetCourierRow>> {
    Ok(sqlx::query_as(
        "SELECT id, account_id, display_name, phone, vehicle_kind,
                fee_per_delivery_centavos, availability, is_active
         FROM fleet_couriers
         WHERE establishment_id = ?
         ORDER BY is_active DESC,
                  CASE availability WHEN 'available' THEN 0 WHEN 'paused' THEN 1 ELSE 2 END ASC,
                  display_name ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn get_courier<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Option<FleetCourierRow>> {
    Ok(sqlx::query_as(
        "SELECT id, account_id, display_name, phone, vehicle_kind,
                fee_per_delivery_centavos, availability, is_active
         FROM fleet_couriers
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn get_courier_by_account<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<FleetCourierRow>> {
    Ok(sqlx::query_as(
        "SELECT id, account_id, display_name, phone, vehicle_kind,
                fee_per_delivery_centavos, availability, is_active
         FROM fleet_couriers
         WHERE establishment_id = ? AND account_id = ? AND is_active = 1",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_optional(executor)
    .await?)
}

pub struct NewCourier<'a> {
    pub establishment_id: &'a str,
    pub display_name: &'a str,
    pub phone: &'a str,
    pub vehicle_kind: &'a str,
    pub fee_per_delivery_centavos: i64,
    pub now_iso: &'a str,
}

pub async fn create_courier(pool: &SqlitePool, input: NewCourier<'_>) -> AppResult<String> {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO fleet_couriers (
            id, establishment_id, account_id, display_name, phone, vehicle_kind,
            fee_per_delivery_centavos, availability, is_active, created_at, updated_at
         ) VALUES (?, ?, NULL, ?, ?, ?, ?, 'offline', 1, ?, ?)",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.display_name)
    .bind(input.phone)
    .bind(input.vehicle_kind)
    .bind(input.fee_per_delivery_centavos)
    .bind(input.now_iso)
    .bind(input.now_iso)
    .execute(pool)
    .await?;
    Ok(id)
}

pub async fn set_availability(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    status: &str,
    set_by_account_id: Option<&str>,
    now_iso: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let updated = sqlx::query(
        "UPDATE fleet_couriers SET availability = ?, updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(status)
    .bind(now_iso)
    .bind(establishment_id)
    .bind(courier_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO fleet_courier_availability (
            id, establishment_id, courier_id, status, started_at, set_by_account_id
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(courier_id)
    .bind(status)
    .bind(now_iso)
    .bind(set_by_account_id)
    .execute(&mut *tx)
    .await?;
    if status != "available" {
        super::fleet_offers::withdraw_open_offers_for_courier_in(
            &mut tx,
            establishment_id,
            courier_id,
            now_iso,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}
