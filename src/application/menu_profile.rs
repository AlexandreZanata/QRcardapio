//! Use cases for the opt-in public menu profile (hours, service modes, address, and cover).

use chrono::Utc;
use sqlx::SqlitePool;

use crate::domain::audit::AuditScope;
use crate::domain::menu_profile::PublicMenuProfile;
use crate::domain::publication::MediaAsset;
use crate::domain::usage::media_upload_allowed;
use crate::error::{AppError, AppResult};
use crate::infrastructure::assets::AssetProcessor;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::{
    delete_media_asset_in, find_media_asset_for_est, insert_media_asset_in, menu_profiles,
    remove_files_if_unused, usage,
};

pub struct MenuInfoInput<'a> {
    pub show_hours: bool,
    pub show_service_modes: bool,
    pub show_address: bool,
    pub street: &'a str,
    pub street_number: &'a str,
    pub complement: &'a str,
    pub neighborhood: &'a str,
    pub city: &'a str,
    pub uf: &'a str,
    pub cep: &'a str,
}

pub async fn load_profile(pool: &SqlitePool, est_id: &str) -> AppResult<PublicMenuProfile> {
    menu_profiles::load(pool, est_id).await
}

pub async fn save_menu_info(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    input: MenuInfoInput<'_>,
) -> AppResult<bool> {
    let mut profile = PublicMenuProfile {
        show_hours: input.show_hours,
        show_service_modes: input.show_service_modes,
        show_address: input.show_address,
        street: input.street.to_owned(),
        street_number: input.street_number.to_owned(),
        complement: input.complement.to_owned(),
        neighborhood: input.neighborhood.to_owned(),
        city: input.city.to_owned(),
        uf: input.uf.to_owned(),
        cep: input.cep.to_owned(),
        cover_asset_id: None,
        updated_at: String::new(),
    };
    let normalized = profile.validate_address()?;
    profile.apply_address(normalized);
    let now = Utc::now().to_rfc3339();
    menu_profiles::save_menu_info(pool, scope, &profile, &now).await
}

pub async fn upload_cover(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    scope: AuditScope<'_>,
    raw_bytes: Vec<u8>,
) -> AppResult<MediaAsset> {
    let est_id = scope.est_id;
    let existing = menu_profiles::load(pool, est_id).await?;
    let replaced_bytes = match existing.cover_asset_id.as_deref() {
        Some(id) => find_media_asset_for_est(pool, est_id, id)
            .await?
            .map_or(0, |a| a.byte_size),
        None => 0,
    };
    // Cheap pre-check before encoding; the exact limit is enforced inside BEGIN IMMEDIATE below.
    let used_before = usage::media_bytes_used(pool, est_id).await?;
    if replaced_bytes == 0 && !media_upload_allowed(used_before, 0, 1) {
        return Err(AppError::Validation("settings.storage_limit_reached"));
    }

    let (asset, _, _) = assets.process_and_store_cover(est_id, raw_bytes).await?;
    let now = Utc::now().to_rfc3339();

    let mut tx = begin_immediate(pool).await?;
    let current_profile = menu_profiles::load_in(&mut tx, est_id).await?;
    let prev_asset = match current_profile.cover_asset_id.as_deref() {
        Some(id) => {
            super::super::infrastructure::database::queries::find_media_asset_in(
                &mut tx, est_id, id,
            )
            .await?
        }
        None => None,
    };
    let current_replaced = prev_asset.as_ref().map_or(0, |a| a.byte_size);
    let used = usage::media_bytes_used_in(&mut tx, est_id).await?;
    if !media_upload_allowed(used, current_replaced, asset.byte_size) {
        tx.rollback().await?;
        remove_files_if_unused(pool, assets, est_id, &asset).await;
        return Err(AppError::Validation("settings.storage_limit_reached"));
    }

    insert_media_asset_in(&mut tx, &asset).await?;
    let old_id = menu_profiles::set_cover_in(&mut tx, scope, Some(&asset.id), &now).await?;
    if let Some(old_id) = old_id.as_deref() {
        delete_media_asset_in(&mut tx, est_id, old_id).await?;
    }
    tx.commit().await?;

    if let Some(prev) = prev_asset {
        remove_files_if_unused(pool, assets, est_id, &prev).await;
    }
    Ok(asset)
}

pub async fn remove_cover(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    scope: AuditScope<'_>,
) -> AppResult<()> {
    let est_id = scope.est_id;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let old_id = menu_profiles::set_cover_in(&mut tx, scope, None, &now).await?;
    let prev_asset = match old_id.as_deref() {
        Some(id) => {
            let asset = super::super::infrastructure::database::queries::find_media_asset_in(
                &mut tx, est_id, id,
            )
            .await?;
            delete_media_asset_in(&mut tx, est_id, id).await?;
            asset
        }
        None => None,
    };
    tx.commit().await?;

    if let Some(prev) = prev_asset {
        remove_files_if_unused(pool, assets, est_id, &prev).await;
    }
    Ok(())
}
