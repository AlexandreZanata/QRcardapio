//! Settings for QR Fleet automatic offers and consumer tracking visibility.

use chrono::Utc;
use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::domain::fleet::ProofMode;
use crate::domain::fleet::dispatch::validate_dispatch_settings;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::fleet_dispatch::{self, DispatchSettingsRow};
use crate::infrastructure::database::queries::{fleet_couriers, fleet_offers};

pub struct DispatchSettingsInput {
    pub auto_assign_enabled: bool,
    pub offer_timeout_seconds: i64,
    pub max_active_per_courier: i64,
    pub customer_tracking_enabled: bool,
}

pub async fn get_settings(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<DispatchSettingsRow> {
    fleet_dispatch::get_settings(pool, establishment_id).await
}

async fn save_dispatch_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    input: DispatchSettingsInput,
    now_iso: &str,
) -> AppResult<()> {
    let current = fleet_dispatch::get_settings(&mut **tx, establishment_id).await?;
    let was_enabled = current.auto_assign_enabled != 0;
    let since = if input.auto_assign_enabled {
        if was_enabled && current.auto_assign_since.is_some() {
            current.auto_assign_since
        } else {
            Some(now_iso.to_owned())
        }
    } else {
        None
    };
    fleet_dispatch::upsert_settings_in(
        tx,
        fleet_dispatch::UpsertDispatchSettings {
            establishment_id,
            auto_assign_enabled: input.auto_assign_enabled,
            auto_assign_since: since.as_deref(),
            offer_timeout_seconds: input.offer_timeout_seconds,
            max_active_per_courier: input.max_active_per_courier,
            customer_tracking_enabled: input.customer_tracking_enabled,
            now_iso,
        },
    )
    .await?;
    if was_enabled && !input.auto_assign_enabled {
        fleet_offers::withdraw_open_offers_for_establishment_in(tx, establishment_id, now_iso)
            .await?;
    }
    Ok(())
}

pub async fn save_settings(
    pool: &SqlitePool,
    establishment_id: &str,
    input: DispatchSettingsInput,
) -> AppResult<()> {
    validate_dispatch_settings(input.offer_timeout_seconds, input.max_active_per_courier)?;
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    save_dispatch_in(&mut tx, establishment_id, input, &now_iso).await?;
    tx.commit().await?;
    Ok(())
}

/// Validates proof mode and optional dispatch settings before opening one atomic write transaction.
pub async fn save_all_settings(
    pool: &SqlitePool,
    establishment_id: &str,
    proof_mode_raw: &str,
    dispatch: Option<DispatchSettingsInput>,
) -> AppResult<()> {
    let mode = ProofMode::parse(proof_mode_raw)
        .ok_or(AppError::Validation("fleet.error.invalid_settings"))?;
    if let Some(ref input) = dispatch {
        validate_dispatch_settings(input.offer_timeout_seconds, input.max_active_per_courier)?;
    }
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    fleet_couriers::upsert_proof_mode_in(&mut tx, establishment_id, mode.as_str(), &now_iso)
        .await?;
    if let Some(input) = dispatch {
        save_dispatch_in(&mut tx, establishment_id, input, &now_iso).await?;
    }
    tx.commit().await?;
    Ok(())
}
