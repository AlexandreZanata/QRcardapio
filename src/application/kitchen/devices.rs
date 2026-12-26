//! Kitchen screen pairing, token authentication, lifecycle management, and
//! station deactivation/deletion with screen disconnection.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;

use super::revisions::KitchenRevisions;
use crate::domain::kitchen::devices::{
    DEVICE_TOKEN_TTL_DAYS, DeviceMode, LAST_SEEN_THROTTLE_SECONDS, PAIRING_CODE_TTL_MINUTES,
    format_pairing_code, generate_device_token, generate_pairing_code, hash_device_secret,
    is_valid_pairing_code_format, normalize_pairing_code, validate_device_name,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::kitchen_devices::{
    self, AuthenticatedDeviceRow, KitchenDeviceRow, NewDevice,
};

#[derive(Debug, Clone)]
pub struct IssuedPairingCode {
    pub device_id: String,
    pub device_name: String,
    pub code: String,
    pub expires_at: String,
}

#[derive(Debug, Clone)]
pub struct PairedScreen {
    pub device: AuthenticatedDeviceRow,
    pub raw_token: String,
}

const CODE_RETRY_LIMIT: usize = 5;

pub async fn list_screens(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<KitchenDeviceRow>> {
    kitchen_devices::list_devices(pool, establishment_id).await
}

pub async fn create_screen(
    pool: &SqlitePool,
    establishment_id: &str,
    name: &str,
    target: &str,
) -> AppResult<IssuedPairingCode> {
    let name = validate_device_name(name).map_err(AppError::Validation)?;
    let (mode, station_id) = parse_target(target)?;
    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    let expires_at = (now + Duration::minutes(PAIRING_CODE_TTL_MINUTES)).to_rfc3339();

    for _ in 0..CODE_RETRY_LIMIT {
        let code = generate_pairing_code().map_err(|e| AppError::Internal(e.to_owned()))?;
        let hash = hash_device_secret(&code);
        match kitchen_devices::create_device(
            pool,
            NewDevice {
                establishment_id,
                name,
                mode,
                station_id,
                pairing_code_hash: &hash,
                pairing_code_expires_at: &expires_at,
                now_iso: &now_iso,
            },
        )
        .await
        {
            Ok(device_id) => {
                return Ok(IssuedPairingCode {
                    device_id,
                    device_name: name.to_owned(),
                    code: format_pairing_code(&code),
                    expires_at,
                });
            }
            Err(AppError::Conflict("kitchen.error.pairing_code_retry")) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(AppError::Internal(
        "failed to allocate unique pairing code".into(),
    ))
}

pub async fn rename_screen(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
    name: &str,
) -> AppResult<()> {
    let name = validate_device_name(name).map_err(AppError::Validation)?;
    let now_iso = Utc::now().to_rfc3339();
    if !kitchen_devices::rename_device(pool, establishment_id, device_id, name, &now_iso).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn regenerate_code(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
) -> AppResult<IssuedPairingCode> {
    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    let expires_at = (now + Duration::minutes(PAIRING_CODE_TTL_MINUTES)).to_rfc3339();

    for _ in 0..CODE_RETRY_LIMIT {
        let code = generate_pairing_code().map_err(|e| AppError::Internal(e.to_owned()))?;
        let hash = hash_device_secret(&code);
        match kitchen_devices::replace_pairing_code(
            pool,
            establishment_id,
            device_id,
            &hash,
            &expires_at,
            &now_iso,
        )
        .await
        {
            Ok(Some(device_name)) => {
                return Ok(IssuedPairingCode {
                    device_id: device_id.to_owned(),
                    device_name,
                    code: format_pairing_code(&code),
                    expires_at,
                });
            }
            Ok(None) => return Err(AppError::NotFound("error.not_found")),
            Err(AppError::Conflict("kitchen.error.pairing_code_retry")) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(AppError::Internal(
        "failed to allocate unique pairing code".into(),
    ))
}

pub async fn disconnect_screen(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    if !kitchen_devices::disconnect_device(pool, establishment_id, device_id, &now_iso).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

/// Pairs a browser/tablet using a single-use 8-char code. Wrong, used, expired,
/// and deactivated-station codes all fail with the same neutral error.
pub async fn pair_screen(pool: &SqlitePool, submitted_code: &str) -> AppResult<PairedScreen> {
    let normalized = normalize_pairing_code(submitted_code);
    if !is_valid_pairing_code_format(&normalized) {
        return Err(AppError::Validation("kitchen.error.invalid_pairing_code"));
    }
    let code_hash = hash_device_secret(&normalized);
    let raw_token = generate_device_token().map_err(|e| AppError::Internal(e.to_owned()))?;
    let token_hash = hash_device_secret(&raw_token);
    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    let token_expires_at = (now + Duration::days(DEVICE_TOKEN_TTL_DAYS)).to_rfc3339();

    let device = kitchen_devices::pair_device_by_code(
        pool,
        &code_hash,
        &token_hash,
        &token_expires_at,
        &now_iso,
    )
    .await?
    .ok_or(AppError::Validation("kitchen.error.invalid_pairing_code"))?;

    Ok(PairedScreen { device, raw_token })
}

/// Authenticates a device cookie token and updates `last_seen_at` at most once per minute.
pub async fn authenticate_screen(
    pool: &SqlitePool,
    raw_token: &str,
) -> AppResult<Option<AuthenticatedDeviceRow>> {
    if raw_token.is_empty() || raw_token.len() > 128 {
        return Ok(None);
    }
    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    let token_hash = hash_device_secret(raw_token);
    let Some(device) =
        kitchen_devices::authenticate_device_by_token_hash(pool, &token_hash, &now_iso).await?
    else {
        return Ok(None);
    };
    let should_touch = match device.last_seen_at.as_deref() {
        None => true,
        Some(raw) => DateTime::parse_from_rfc3339(raw)
            .map(|dt| {
                now.signed_duration_since(dt.with_timezone(&Utc))
                    .num_seconds()
                    >= LAST_SEEN_THROTTLE_SECONDS
            })
            .unwrap_or(true),
    };
    if should_touch {
        let stale_before = (now - Duration::seconds(LAST_SEEN_THROTTLE_SECONDS)).to_rfc3339();
        kitchen_devices::touch_last_seen_if_stale(
            pool,
            &device.establishment_id,
            &device.id,
            &now_iso,
            &stale_before,
        )
        .await?;
    }
    Ok(Some(device))
}

pub async fn deactivate_station(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    let rev = kitchen_devices::deactivate_station_and_disconnect(
        pool,
        establishment_id,
        station_id,
        &now_iso,
    )
    .await?;
    revisions.set(establishment_id, station_id, rev);
    Ok(())
}

pub async fn activate_station(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    let rev = kitchen_devices::activate_station(pool, establishment_id, station_id, &now_iso)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    revisions.set(establishment_id, station_id, rev);
    Ok(())
}

pub async fn delete_station(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    kitchen_devices::delete_station_and_disconnect(pool, establishment_id, station_id, &now_iso)
        .await?;
    revisions.remove_station(establishment_id, station_id);
    Ok(())
}

pub async fn device_names_for_tickets(
    pool: &SqlitePool,
    establishment_id: &str,
    ticket_ids: &[String],
) -> AppResult<HashMap<String, Vec<String>>> {
    kitchen_devices::device_names_by_ticket_ids(pool, establishment_id, ticket_ids).await
}

fn parse_target(raw: &str) -> AppResult<(DeviceMode, Option<&str>)> {
    let trimmed = raw.trim();
    if trimmed == "dispatch" {
        return Ok((DeviceMode::Dispatch, None));
    }
    if let Some(station_id) = trimmed.strip_prefix("station:")
        && !station_id.trim().is_empty()
    {
        return Ok((DeviceMode::Station, Some(station_id.trim())));
    }
    Err(AppError::Validation("kitchen.error.invalid_device"))
}
