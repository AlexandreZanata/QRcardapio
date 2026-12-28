//! Read helpers for storage and monthly OCR page usage meters.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::SqlitePool;

use crate::domain::usage::{MEDIA_LIMIT_BYTES, OCR_PAGES_PER_MONTH, UsageMeter};
use crate::error::AppResult;
use crate::infrastructure::database::queries::usage;

#[derive(Debug, Clone, Copy)]
pub struct EstablishmentUsage {
    pub storage: UsageMeter,
    pub ocr_pages: UsageMeter,
    pub ocr_resets_on: NaiveDate,
}

pub async fn load_usage(
    pool: &SqlitePool,
    est_id: &str,
    now: DateTime<Utc>,
) -> AppResult<EstablishmentUsage> {
    let used_bytes = usage::media_bytes_used(pool, est_id).await?;
    let (used_pages, ocr_resets_on) = usage::ocr_pages_used_in_month(pool, est_id, now).await?;
    Ok(EstablishmentUsage {
        storage: UsageMeter::new(used_bytes, MEDIA_LIMIT_BYTES),
        ocr_pages: UsageMeter::new(used_pages, OCR_PAGES_PER_MONTH),
        ocr_resets_on,
    })
}

pub async fn load_ocr_usage(
    pool: &SqlitePool,
    est_id: &str,
    now: DateTime<Utc>,
) -> AppResult<(UsageMeter, NaiveDate)> {
    let (used_pages, resets_on) = usage::ocr_pages_used_in_month(pool, est_id, now).await?;
    Ok((UsageMeter::new(used_pages, OCR_PAGES_PER_MONTH), resets_on))
}
