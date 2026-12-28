//! Use cases for the opt-in public menu profile (hours, service modes, address, and cover).

use chrono::Utc;
use sqlx::SqlitePool;

use super::images::{ensure_storage_left, remove_unused_files};
use crate::domain::audit::AuditScope;
use crate::domain::menu_profile::PublicMenuProfile;
use crate::domain::publication::MediaAsset;
use crate::error::AppResult;
use crate::infrastructure::assets::AssetProcessor;
use crate::infrastructure::database::queries::menu_profiles;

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
    let present = menu_profiles::load(pool, est_id).await?;
    if present.cover_asset_id.is_none() {
        ensure_storage_left(pool, est_id).await?;
    }
    let (asset, _, _) = assets.process_and_store_cover(est_id, raw_bytes).await?;
    let now = Utc::now().to_rfc3339();
    let saved = menu_profiles::set_cover_with_scope(pool, scope, Some(&asset), &now).await;
    remove_unused_files(pool, assets, est_id, Some(&asset), saved).await?;
    Ok(asset)
}

pub async fn remove_cover(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    scope: AuditScope<'_>,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let removed = menu_profiles::set_cover_with_scope(pool, scope, None, &now).await;
    remove_unused_files(pool, assets, scope.est_id, None, removed).await
}
