//! Steps shared by the photo of a product, the logo and the cover: the quota check before the slow
//! part and the removal of the files that a save leaves without a use.

use sqlx::SqlitePool;

use crate::domain::publication::MediaAsset;
use crate::domain::usage::media_upload_allowed;
use crate::error::{AppError, AppResult};
use crate::infrastructure::assets::AssetProcessor;
use crate::infrastructure::database::queries::{remove_files_if_unused, usage};

/// Refuses an additional image before it is processed when the storage is full. The exact limit is
/// checked in the transaction that stores the image.
pub(super) async fn ensure_storage_left(pool: &SqlitePool, est_id: &str) -> AppResult<()> {
    let used = usage::media_bytes_used(pool, est_id).await?;
    if !media_upload_allowed(used, 0, 1) {
        return Err(AppError::Validation("settings.storage_limit_reached"));
    }
    Ok(())
}

/// Ends a save: removes the files of the image that lost its place, or those of the new image when
/// the save was refused.
pub(super) async fn remove_unused_files(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est_id: &str,
    new: Option<&MediaAsset>,
    saved: AppResult<Option<MediaAsset>>,
) -> AppResult<()> {
    let unused = match &saved {
        Ok(replaced) => replaced.as_ref(),
        Err(_) => new,
    };
    if let Some(asset) = unused {
        remove_files_if_unused(pool, assets, est_id, asset).await;
    }
    saved.map(drop)
}
