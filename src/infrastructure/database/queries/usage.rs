//! Indexed usage queries for per-establishment storage and monthly OCR page quotas.

use sqlx::{SqliteConnection, SqlitePool};

use crate::domain::usage::ocr_month_bounds_rfc3339;
use crate::error::AppResult;

/// Total persisted bytes for `est_id` across `media_assets` (counts the large variant only,
/// matching `media_assets.byte_size`). Uses `idx_media_assets_establishment`.
pub async fn media_bytes_used(pool: &SqlitePool, est_id: &str) -> AppResult<i64> {
    let mut conn = pool.acquire().await?;
    media_bytes_used_in(&mut conn, est_id).await
}

pub(crate) async fn media_bytes_used_in(
    conn: &mut SqliteConnection,
    est_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(byte_size), 0) FROM media_assets WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_one(conn)
    .await?)
}

/// Total billable OCR pages (`image` and `pdf_ocr`) created in the current UTC-03:00 month.
/// Text comparison on `created_at` is exact here because `ocr_imports.created_at` has a single
/// writer using `Utc::now().to_rfc3339()` (`+00:00` offset). Uses `idx_ocr_imports_est_created`.
pub async fn ocr_pages_used_in_month(
    pool: &SqlitePool,
    est_id: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> AppResult<(i64, chrono::NaiveDate)> {
    let (start, end, reset_on) = ocr_month_bounds_rfc3339(now);
    let pages: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(page_count), 0)
         FROM ocr_imports
         WHERE establishment_id = ?1
           AND created_at >= ?2
           AND created_at < ?3
           AND source_kind IN ('image', 'pdf_ocr')",
    )
    .bind(est_id)
    .bind(&start)
    .bind(&end)
    .fetch_one(pool)
    .await?;
    Ok((pages, reset_on))
}
