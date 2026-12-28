//! Rewrites only a live storefront's public rating summary without creating a catalog snapshot.

use sqlx::SqlitePool;

use super::decode_payload;
use super::files::PreparedFiles;
use crate::application::publishing::PublishLocks;
use crate::config::Config;
use crate::domain::delivery::storefront::StorefrontStatus;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{delivery_ratings, delivery_storefronts};

/// Re-renders `index.html` and `sw.js` with the latest average rating when `show_average` is on
/// and the displayed value changed. Leaves `catalog_snapshots`, `published_version` and
/// `CatalogPublished` untouched so open carts are never repriced.
pub async fn refresh_storefront_rating_locked(
    pool: &SqlitePool,
    config: &Config,
    locks: &PublishLocks,
    est_id: &str,
) -> AppResult<bool> {
    let _guard = locks
        .lock_for_publication(&config.published_tmp_dir(), est_id)
        .await?;
    let storefront = delivery_storefronts::get_or_default(pool, est_id).await?;
    if storefront.status != StorefrontStatus::Published || storefront.published_version < 1 {
        return Ok(false);
    }
    let Some(json) = delivery_storefronts::published_presentation(pool, est_id).await? else {
        return Ok(false);
    };
    let mut payload = decode_payload(&json)?;
    let show_average = delivery_ratings::show_average_setting(pool, est_id).await?;
    let desired = delivery_ratings::public_average(pool, est_id, show_average).await?;
    if payload.rating == desired {
        return Ok(false);
    }
    payload.rating = desired;
    let payload_json = serde_json::to_string(&payload)
        .map_err(|error| AppError::Internal(format!("storefront JSON: {error}")))?;
    let files = PreparedFiles::prepare(config, &payload, &payload_json)?;
    if !delivery_ratings::update_presentation_payload(
        pool,
        est_id,
        storefront.published_version,
        &payload_json,
    )
    .await?
    {
        return Ok(false);
    }
    files.install_rating_only()?;
    Ok(true)
}
