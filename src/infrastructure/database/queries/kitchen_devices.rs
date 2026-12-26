//! SQLite queries for unpaired kitchen screens, pairing codes, and tokens.

use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

pub use super::kitchen_device_audit::{
    activate_station, deactivate_station_and_disconnect, delete_station_and_disconnect,
    device_names_by_ticket_ids, insert_transition_device_in, latest_transition_id_for_item_in,
};

use crate::domain::kitchen::devices::{DeviceMode, MAX_DEVICES_PER_EST};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenDeviceRow {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub station_id: Option<String>,
    pub station_name: String,
    pub pairing_code_expires_at: Option<String>,
    pub pairing_code_used_at: Option<String>,
    pub token_expires_at: Option<String>,
    pub paired_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub revoked_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuthenticatedDeviceRow {
    pub id: String,
    pub establishment_id: String,
    pub name: String,
    pub mode: String,
    pub station_id: Option<String>,
    pub last_seen_at: Option<String>,
}

pub struct NewDevice<'a> {
    pub establishment_id: &'a str,
    pub name: &'a str,
    pub mode: DeviceMode,
    pub station_id: Option<&'a str>,
    pub pairing_code_hash: &'a str,
    pub pairing_code_expires_at: &'a str,
    pub now_iso: &'a str,
}

pub async fn list_devices(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenDeviceRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.name, d.mode, d.station_id, COALESCE(s.name, '') AS station_name,
                d.pairing_code_expires_at, d.pairing_code_used_at, d.token_expires_at,
                d.paired_at, d.last_seen_at, d.revoked_at, d.created_at
         FROM kitchen_devices d
         LEFT JOIN kitchen_stations s
           ON s.id = d.station_id AND s.establishment_id = d.establishment_id
         WHERE d.establishment_id = ?
         ORDER BY d.created_at ASC, d.id ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn create_device(pool: &SqlitePool, input: NewDevice<'_>) -> AppResult<String> {
    let mut tx = begin_immediate(pool).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM kitchen_devices WHERE establishment_id = ? AND revoked_at IS NULL",
    )
    .bind(input.establishment_id)
    .fetch_one(&mut *tx)
    .await?;
    if count >= MAX_DEVICES_PER_EST {
        return Err(AppError::Conflict("kitchen.error.device_limit"));
    }
    if input.mode == DeviceMode::Station {
        let station_id = input
            .station_id
            .ok_or(AppError::Validation("kitchen.error.invalid_device"))?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM kitchen_stations
                WHERE establishment_id = ? AND id = ? AND is_active = 1
             )",
        )
        .bind(input.establishment_id)
        .bind(station_id)
        .fetch_one(&mut *tx)
        .await?;
        if !active {
            return Err(AppError::NotFound("error.not_found"));
        }
    }
    let id = Uuid::now_v7().to_string();
    let res = sqlx::query(
        "INSERT INTO kitchen_devices (
            id, establishment_id, name, mode, station_id,
            pairing_code_hash, pairing_code_expires_at,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(input.establishment_id)
    .bind(input.name)
    .bind(input.mode.as_str())
    .bind(input.station_id)
    .bind(input.pairing_code_hash)
    .bind(input.pairing_code_expires_at)
    .bind(input.now_iso)
    .bind(input.now_iso)
    .execute(&mut *tx)
    .await;
    match res {
        Ok(_) => {
            tx.commit().await?;
            Ok(id)
        }
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("kitchen.error.pairing_code_retry"))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn rename_device(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
    name: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let done = sqlx::query(
        "UPDATE kitchen_devices SET name = ?, updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(name)
    .bind(now_iso)
    .bind(establishment_id)
    .bind(device_id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn replace_pairing_code(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
    pairing_code_hash: &str,
    pairing_code_expires_at: &str,
    now_iso: &str,
) -> AppResult<Option<String>> {
    let mut tx = begin_immediate(pool).await?;
    let row: Option<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT name, mode, station_id, revoked_at FROM kitchen_devices
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(device_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((name, mode, station_id, revoked_at)) = row else {
        return Ok(None);
    };
    if revoked_at.is_some() {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM kitchen_devices WHERE establishment_id = ? AND revoked_at IS NULL",
        )
        .bind(establishment_id)
        .fetch_one(&mut *tx)
        .await?;
        if count >= MAX_DEVICES_PER_EST {
            return Err(AppError::Conflict("kitchen.error.device_limit"));
        }
    }
    if mode == DeviceMode::Station.as_str() {
        let Some(sid) = station_id.as_deref() else {
            return Ok(None);
        };
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM kitchen_stations
                WHERE establishment_id = ? AND id = ? AND is_active = 1
             )",
        )
        .bind(establishment_id)
        .bind(sid)
        .fetch_one(&mut *tx)
        .await?;
        if !active {
            return Err(AppError::Conflict("kitchen.error.station_inactive"));
        }
    }
    let res = sqlx::query(
        "UPDATE kitchen_devices SET
            pairing_code_hash = ?,
            pairing_code_expires_at = ?,
            pairing_code_used_at = NULL,
            revoked_at = NULL,
            updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(pairing_code_hash)
    .bind(pairing_code_expires_at)
    .bind(now_iso)
    .bind(establishment_id)
    .bind(device_id)
    .execute(&mut *tx)
    .await;
    match res {
        Ok(_) => {
            tx.commit().await?;
            Ok(Some(name))
        }
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("kitchen.error.pairing_code_retry"))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn disconnect_device(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let done = sqlx::query(
        "UPDATE kitchen_devices SET
            token_hash = NULL,
            token_expires_at = NULL,
            pairing_code_hash = NULL,
            pairing_code_expires_at = NULL,
            revoked_at = ?,
            updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(now_iso)
    .bind(now_iso)
    .bind(establishment_id)
    .bind(device_id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn disconnect_devices_for_station_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    station_id: &str,
    now_iso: &str,
) -> AppResult<u64> {
    let done = sqlx::query(
        "UPDATE kitchen_devices SET
            token_hash = NULL,
            token_expires_at = NULL,
            pairing_code_hash = NULL,
            pairing_code_expires_at = NULL,
            revoked_at = ?,
            updated_at = ?
         WHERE establishment_id = ? AND station_id = ?",
    )
    .bind(now_iso)
    .bind(now_iso)
    .bind(establishment_id)
    .bind(station_id)
    .execute(&mut **tx)
    .await?;
    Ok(done.rows_affected())
}

/// Atomically consumes a single-use pairing code and replaces the device's token.
/// Returns `None` for any wrong, used, expired, or deactivated-station code.
pub async fn pair_device_by_code(
    pool: &SqlitePool,
    pairing_code_hash: &str,
    token_hash: &str,
    token_expires_at: &str,
    now_iso: &str,
) -> AppResult<Option<AuthenticatedDeviceRow>> {
    let mut tx = begin_immediate(pool).await?;
    let row: Option<AuthenticatedDeviceRow> = sqlx::query_as(
        "SELECT d.id, d.establishment_id, d.name, d.mode, d.station_id, d.last_seen_at
         FROM kitchen_devices d
         LEFT JOIN kitchen_stations s
           ON s.id = d.station_id AND s.establishment_id = d.establishment_id
         WHERE d.pairing_code_hash = ?
           AND d.pairing_code_used_at IS NULL
           AND d.pairing_code_expires_at > ?
           AND (d.mode = 'dispatch' OR s.is_active = 1)",
    )
    .bind(pairing_code_hash)
    .bind(now_iso)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(device) = row else {
        return Ok(None);
    };
    let updated = sqlx::query(
        "UPDATE kitchen_devices SET
            pairing_code_hash = NULL,
            pairing_code_used_at = ?,
            token_hash = ?,
            token_expires_at = ?,
            paired_at = ?,
            last_seen_at = ?,
            revoked_at = NULL,
            updated_at = ?
         WHERE id = ?
           AND establishment_id = ?
           AND pairing_code_hash = ?
           AND pairing_code_used_at IS NULL
           AND pairing_code_expires_at > ?",
    )
    .bind(now_iso)
    .bind(token_hash)
    .bind(token_expires_at)
    .bind(now_iso)
    .bind(now_iso)
    .bind(now_iso)
    .bind(&device.id)
    .bind(&device.establishment_id)
    .bind(pairing_code_hash)
    .bind(now_iso)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(None);
    }
    tx.commit().await?;
    Ok(Some(device))
}

pub async fn authenticate_device_by_token_hash(
    pool: &SqlitePool,
    token_hash: &str,
    now_iso: &str,
) -> AppResult<Option<AuthenticatedDeviceRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.establishment_id, d.name, d.mode, d.station_id, d.last_seen_at
         FROM kitchen_devices d
         LEFT JOIN kitchen_stations s
           ON s.id = d.station_id AND s.establishment_id = d.establishment_id
         WHERE d.token_hash = ?
           AND d.revoked_at IS NULL
           AND d.token_expires_at > ?
           AND (d.mode = 'dispatch' OR s.is_active = 1)",
    )
    .bind(token_hash)
    .bind(now_iso)
    .fetch_optional(pool)
    .await?)
}

pub async fn touch_last_seen_if_stale(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
    now_iso: &str,
    stale_before_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE kitchen_devices SET last_seen_at = ?
         WHERE establishment_id = ? AND id = ?
           AND (last_seen_at IS NULL OR last_seen_at <= ?)",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(device_id)
    .bind(stale_before_iso)
    .execute(pool)
    .await?;
    Ok(())
}
