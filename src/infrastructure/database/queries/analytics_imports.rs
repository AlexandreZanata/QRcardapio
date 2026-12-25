//! Historical sales imports: jobs and staged rows.

use chrono::NaiveDate;
use serde_json::json;
use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::analytics::import::{ImportRow, ParsedImport};
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ImportJob {
    pub id: String,
    pub file_sha256: String,
    pub kind: String,
    pub status: String,
    pub row_count: i64,
    pub quantity: i64,
    pub gross_centavos: i64,
    pub first_date: NaiveDate,
    pub last_date: NaiveDate,
    pub created_at: String,
}

macro_rules! job_columns {
    () => {
        "SELECT id, file_sha256, kind, status, row_count, quantity, gross_centavos, first_date,
                last_date, created_at
         FROM analytics_import_jobs "
    };
}

pub struct NewImport<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub file_sha256: &'a str,
    pub account_id: &'a str,
    pub now: &'a str,
}

/// Rows arrive in later transactions, so the job starts hidden as `staging`.
pub async fn insert_staging_in(
    tx: &mut Transaction<'_, Sqlite>,
    new: &NewImport<'_>,
    parsed: &ParsedImport,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO analytics_import_jobs (
            id, establishment_id, file_sha256, kind, status, row_count, quantity, gross_centavos,
            first_date, last_date, created_by, created_at
         ) VALUES (?, ?, ?, ?, 'staging', ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new.id)
    .bind(new.establishment_id)
    .bind(new.file_sha256)
    .bind(parsed.kind.as_str())
    .bind(parsed.rows.len() as i64)
    .bind(parsed.quantity)
    .bind(parsed.gross_centavos)
    .bind(parsed.first_date)
    .bind(parsed.last_date)
    .bind(new.account_id)
    .bind(new.now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// One statement per chunk. `first_row` numbers the data rows from 1.
pub async fn insert_rows_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    import_id: &str,
    first_row: usize,
    rows: &[ImportRow],
) -> AppResult<()> {
    let payload: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(offset, row)| {
            json!([
                first_row + offset,
                row.date,
                row.hour,
                row.channel,
                row.product_key(),
                row.product_label,
                row.quantity,
                row.total_centavos,
            ])
        })
        .collect();
    sqlx::query(
        "INSERT INTO analytics_import_rows (
            import_id, row_no, establishment_id, local_date, hour, channel, product_key,
            product_label, quantity, total_centavos
         )
         SELECT ?1, value ->> 0, ?2, value ->> 1, value ->> 2, value ->> 3, value ->> 4,
                value ->> 5, value ->> 6, value ->> 7
         FROM json_each(?3)",
    )
    .bind(import_id)
    .bind(establishment_id)
    .bind(serde_json::Value::Array(payload).to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn find<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    import_id: &str,
) -> AppResult<Option<ImportJob>> {
    Ok(sqlx::query_as(concat!(
        job_columns!(),
        "WHERE id = ? AND establishment_id = ? AND status <> 'staging'"
    ))
    .bind(import_id)
    .bind(establishment_id)
    .fetch_optional(executor)
    .await?)
}

/// The preview or applied import of the same file.
pub async fn find_by_file<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    file_sha256: &str,
) -> AppResult<Option<ImportJob>> {
    Ok(sqlx::query_as(concat!(
        job_columns!(),
        "WHERE establishment_id = ? AND file_sha256 = ? AND status IN ('preview', 'applied')"
    ))
    .bind(establishment_id)
    .bind(file_sha256)
    .fetch_optional(executor)
    .await?)
}

pub async fn list<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<ImportJob>> {
    Ok(sqlx::query_as(concat!(
        job_columns!(),
        "WHERE establishment_id = ? AND status <> 'staging' ORDER BY created_at DESC, id LIMIT ?"
    ))
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StagedRow {
    pub row_no: i64,
    pub local_date: NaiveDate,
    pub hour: Option<i64>,
    pub channel: Option<String>,
    pub product_label: Option<String>,
    pub quantity: i64,
    pub total_centavos: i64,
}

pub async fn sample_rows<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    import_id: &str,
    limit: i64,
) -> AppResult<Vec<StagedRow>> {
    Ok(sqlx::query_as(
        "SELECT row_no, local_date, hour, channel, product_label, quantity, total_centavos
         FROM analytics_import_rows WHERE import_id = ? AND establishment_id = ?
         ORDER BY row_no LIMIT ?",
    )
    .bind(import_id)
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

/// Compare-and-set on the status. Returns `false` when another request moved it first.
pub async fn move_status_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    import_id: &str,
    from: &str,
    to: &str,
    now: &str,
) -> AppResult<bool> {
    let result = sqlx::query(
        "UPDATE analytics_import_jobs SET status = ?1,
            applied_at = CASE WHEN ?1 = 'applied' THEN ?2 ELSE applied_at END,
            reverted_at = CASE WHEN ?1 = 'reverted' THEN ?2 ELSE reverted_at END
         WHERE id = ?3 AND establishment_id = ?4 AND status = ?5",
    )
    .bind(to)
    .bind(now)
    .bind(import_id)
    .bind(establishment_id)
    .bind(from)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// An applied import of the other kind on the same dates would count the same sales twice.
pub async fn overlaps_other_kind_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    job: &ImportJob,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM analytics_import_jobs
            WHERE establishment_id = ? AND status = 'applied' AND kind <> ?
              AND first_date <= ? AND last_date >= ?)",
    )
    .bind(establishment_id)
    .bind(&job.kind)
    .bind(job.last_date)
    .bind(job.first_date)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn applied_rows_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(row_count), 0) FROM analytics_import_jobs
         WHERE establishment_id = ? AND status = 'applied'",
    )
    .bind(establishment_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn delete_rows_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    import_id: &str,
) -> AppResult<()> {
    sqlx::query("DELETE FROM analytics_import_rows WHERE import_id = ? AND establishment_id = ?")
        .bind(import_id)
        .bind(establishment_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// An establishment has one pending preview. Rows go with their job.
pub async fn discard_previews_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM analytics_import_jobs WHERE establishment_id = ? AND status = 'preview'",
    )
    .bind(establishment_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Discards unfinished uploads and forgotten previews. Rows go with their job.
pub async fn prune_unapplied_in(
    tx: &mut Transaction<'_, Sqlite>,
    staging_before: &str,
    preview_before: &str,
) -> AppResult<u64> {
    Ok(sqlx::query(
        "DELETE FROM analytics_import_jobs
         WHERE (status = 'staging' AND created_at < ?) OR (status = 'preview' AND created_at < ?)",
    )
    .bind(staging_before)
    .bind(preview_before)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}
