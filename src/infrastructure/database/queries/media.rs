use sqlx::{SqliteConnection, SqlitePool};

use super::mappers::row_to_media;
use super::usage::media_bytes_used_in;
use crate::domain::publication::MediaAsset;
use crate::domain::usage::media_upload_allowed;
use crate::error::{AppError, AppResult};
use crate::infrastructure::assets::AssetProcessor;

async fn insert_media_asset_in(conn: &mut SqliteConnection, asset: &MediaAsset) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO media_assets (
            id, establishment_id, kind, content_hash, mime_type,
            width, height, byte_size, filename_large, filename_thumb, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&asset.id)
    .bind(&asset.establishment_id)
    .bind(asset.kind.as_str())
    .bind(&asset.content_hash)
    .bind(&asset.mime_type)
    .bind(asset.width)
    .bind(asset.height)
    .bind(asset.byte_size)
    .bind(&asset.filename_large)
    .bind(&asset.filename_thumb)
    .bind(&asset.created_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Stores `asset` in place of `replaced_id`, in the write transaction of the product, logo or cover
/// that shows it, when the establishment stays within its storage quota (or the image is not larger
/// than the one it replaces). Returns the replaced image: delete its row after the owner points to
/// the new one, and its files after the commit.
pub(crate) async fn insert_replacement_in(
    conn: &mut SqliteConnection,
    asset: &MediaAsset,
    replaced_id: Option<&str>,
) -> AppResult<Option<MediaAsset>> {
    let replaced = match replaced_id {
        Some(id) => find_media_asset_in(conn, &asset.establishment_id, id).await?,
        None => None,
    };
    let used = media_bytes_used_in(conn, &asset.establishment_id).await?;
    let replaced_bytes = replaced.as_ref().map_or(0, |old| old.byte_size);
    if !media_upload_allowed(used, replaced_bytes, asset.byte_size) {
        return Err(AppError::Validation("settings.storage_limit_reached"));
    }
    insert_media_asset_in(conn, asset).await?;
    Ok(replaced)
}

/// Deletes the row of an image that nothing shows any more and returns it.
pub(crate) async fn take_media_asset_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    asset_id: Option<&str>,
) -> AppResult<Option<MediaAsset>> {
    let Some(id) = asset_id else {
        return Ok(None);
    };
    let asset = find_media_asset_in(conn, est_id, id).await?;
    delete_media_asset_in(conn, est_id, id).await?;
    Ok(asset)
}

pub async fn find_media_asset_for_est(
    pool: &SqlitePool,
    est_id: &str,
    asset_id: &str,
) -> AppResult<Option<MediaAsset>> {
    let mut conn = pool.acquire().await?;
    find_media_asset_in(&mut conn, est_id, asset_id).await
}

pub(crate) async fn find_media_asset_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    asset_id: &str,
) -> AppResult<Option<MediaAsset>> {
    let row = sqlx::query("SELECT * FROM media_assets WHERE id = ? AND establishment_id = ?")
        .bind(asset_id)
        .bind(est_id)
        .fetch_optional(conn)
        .await?;
    Ok(row.map(|r| row_to_media(&r)))
}

pub(crate) async fn delete_media_asset_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    asset_id: &str,
) -> AppResult<()> {
    sqlx::query("DELETE FROM media_assets WHERE id = ? AND establishment_id = ?")
        .bind(asset_id)
        .bind(est_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Removes an asset's files from disk only when no remaining `media_assets` row of the same
/// establishment references each filename. Safe when two assets share content-hash filenames.
pub async fn remove_files_if_unused(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est_id: &str,
    asset: &MediaAsset,
) {
    for filename in [&asset.filename_large, &asset.filename_thumb] {
        let still_used: Result<bool, _> = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM media_assets
                 WHERE establishment_id = ?1
                   AND (filename_large = ?2 OR filename_thumb = ?2)
             )",
        )
        .bind(est_id)
        .bind(filename)
        .fetch_one(pool)
        .await;
        if matches!(still_used, Ok(false))
            && let Ok(path) = assets.asset_file_path(est_id, filename)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}
