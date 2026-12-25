//! Historical sales imports: validate, stage, preview, apply and revert.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::domain::analytics::import::{ImportError, ParsedImport, parse_sales_csv};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::analytics_import_aggregates;
use crate::infrastructure::database::queries::analytics_imports::{self, ImportJob, NewImport};

/// Uploads run one at a time, so at most one parsed file is in memory.
static UPLOADS: Semaphore = Semaphore::const_new(1);
const ROWS_PER_TRANSACTION: usize = 5_000;
const MAX_APPLIED_ROWS: i64 = 500_000;
const PREVIEW_DAYS: i64 = 7;

pub const PREVIEW: &str = "preview";
pub const APPLIED: &str = "applied";
pub const REVERTED: &str = "reverted";

#[derive(Debug)]
pub enum UploadError {
    /// The file is wrong. The owner can fix the reported line and try again.
    File(ImportError),
    App(AppError),
}

impl<E: Into<AppError>> From<E> for UploadError {
    fn from(error: E) -> Self {
        Self::App(error.into())
    }
}

/// Stages a file and returns its import id. The same pending file returns the same preview.
/// A new file replaces the pending preview of the establishment.
pub async fn upload(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    bytes: Vec<u8>,
    today: NaiveDate,
    now: DateTime<Utc>,
) -> Result<String, UploadError> {
    let _permit = UPLOADS
        .acquire()
        .await
        .map_err(|_| AppError::Internal("analytics upload queue closed".into()))?;
    let (file_sha256, parsed) = tokio::task::spawn_blocking(move || {
        let digest = hex::encode(Sha256::digest(&bytes));
        (digest, parse_sales_csv(&bytes, today))
    })
    .await
    .map_err(|_| AppError::Internal("analytics import parser stopped".into()))?;
    let parsed = parsed.map_err(UploadError::File)?;

    if let Some(job) = analytics_imports::find_by_file(pool, establishment_id, &file_sha256).await?
    {
        if job.status == PREVIEW {
            return Ok(job.id);
        }
        return Err(AppError::Conflict("analytics.error.duplicate_file").into());
    }
    let id = Uuid::now_v7().to_string();
    let new = NewImport {
        id: &id,
        establishment_id,
        file_sha256: &file_sha256,
        account_id,
        now: &now.to_rfc3339(),
    };
    stage(pool, &new, &parsed).await?;
    Ok(id)
}

async fn stage(pool: &SqlitePool, new: &NewImport<'_>, parsed: &ParsedImport) -> AppResult<()> {
    let (turn, mut tx) = commerce_writes::begin(pool).await?;
    analytics_imports::insert_staging_in(&mut tx, new, parsed).await?;
    tx.commit().await?;
    drop(turn);

    // Short transactions let orders and payments through while a large file is stored.
    for (index, chunk) in parsed.rows.chunks(ROWS_PER_TRANSACTION).enumerate() {
        let first_row = index * ROWS_PER_TRANSACTION + 1;
        let (_turn, mut tx) = commerce_writes::begin(pool).await?;
        analytics_imports::insert_rows_in(&mut tx, new.establishment_id, new.id, first_row, chunk)
            .await?;
        tx.commit().await?;
    }

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    analytics_imports::discard_previews_in(&mut tx, new.establishment_id).await?;
    let ready = analytics_imports::move_status_in(
        &mut tx,
        new.establishment_id,
        new.id,
        "staging",
        PREVIEW,
        new.now,
    )
    .await?;
    if !ready {
        // The cleanup removed an upload that stalled. The older preview stays.
        return Err(AppError::Conflict("analytics.error.import_not_pending"));
    }
    tx.commit().await?;
    Ok(())
}

/// Adds the import to the reports. Only the imported aggregates of its dates are rebuilt.
pub async fn apply(
    pool: &SqlitePool,
    establishment_id: &str,
    import_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let job = existing(&mut *tx, establishment_id, import_id).await?;
    if job.status != PREVIEW {
        return Err(AppError::Conflict("analytics.error.import_not_pending"));
    }
    if analytics_imports::overlaps_other_kind_in(&mut tx, establishment_id, &job).await? {
        return Err(AppError::Conflict("analytics.error.import_overlap"));
    }
    let applied = analytics_imports::applied_rows_in(&mut tx, establishment_id).await?;
    if applied + job.row_count > MAX_APPLIED_ROWS {
        return Err(AppError::Conflict("analytics.error.import_limit"));
    }
    move_status(&mut tx, establishment_id, &job, APPLIED, now).await?;
    analytics_import_aggregates::rebuild_in(
        &mut tx,
        establishment_id,
        job.first_date,
        job.last_date,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reverted {
    /// The import left the reports. Its job stays in the history.
    Applied,
    /// The preview never reached the reports and is gone.
    Discarded,
}

pub async fn revert(
    pool: &SqlitePool,
    establishment_id: &str,
    import_id: &str,
    now: DateTime<Utc>,
) -> AppResult<Reverted> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let job = existing(&mut *tx, establishment_id, import_id).await?;
    let outcome = match job.status.as_str() {
        PREVIEW => {
            analytics_imports::discard_previews_in(&mut tx, establishment_id).await?;
            Reverted::Discarded
        }
        APPLIED => {
            move_status(&mut tx, establishment_id, &job, REVERTED, now).await?;
            analytics_import_aggregates::rebuild_in(
                &mut tx,
                establishment_id,
                job.first_date,
                job.last_date,
            )
            .await?;
            analytics_imports::delete_rows_in(&mut tx, establishment_id, import_id).await?;
            Reverted::Applied
        }
        _ => return Err(AppError::Conflict("analytics.error.import_not_pending")),
    };
    tx.commit().await?;
    Ok(outcome)
}

/// Import of this establishment, or "not found" for any other id.
pub async fn existing<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    establishment_id: &str,
    import_id: &str,
) -> AppResult<ImportJob> {
    analytics_imports::find(executor, establishment_id, import_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}

async fn move_status(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    establishment_id: &str,
    job: &ImportJob,
    to: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let moved = analytics_imports::move_status_in(
        tx,
        establishment_id,
        &job.id,
        &job.status,
        to,
        &now.to_rfc3339(),
    )
    .await?;
    if moved {
        Ok(())
    } else {
        Err(AppError::Conflict("analytics.error.import_not_pending"))
    }
}

/// Removes interrupted uploads and previews nobody applied.
pub async fn prune(pool: &SqlitePool, now: DateTime<Utc>) -> AppResult<u64> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let removed = analytics_imports::prune_unapplied_in(
        &mut tx,
        &(now - Duration::hours(1)).to_rfc3339(),
        &(now - Duration::days(PREVIEW_DAYS)).to_rfc3339(),
    )
    .await?;
    tx.commit().await?;
    Ok(removed)
}
