use chrono::NaiveDate;
use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};

use crate::domain::analytics::period::Period;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportJob {
    pub id: String,
    pub kind: String,
    pub source: String,
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    pub row_count: i64,
    pub created_at: String,
    pub expires_at: String,
}

pub struct NewExport<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub kind: &'a str,
    pub source: &'a str,
    pub period: Period,
    pub row_count: i64,
    pub account_id: &'a str,
    pub now: &'a str,
    pub expires_at: &'a str,
}

/// Inserts the job unless the establishment already holds `max_active` unexpired files.
pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    new: &NewExport<'_>,
    max_active: i64,
) -> AppResult<bool> {
    let result = sqlx::query(
        "INSERT INTO analytics_export_jobs (
            id, establishment_id, kind, source, period_from, period_to, row_count, created_by,
            created_at, expires_at
         ) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
         WHERE (SELECT COUNT(*) FROM analytics_export_jobs
                WHERE establishment_id = ?2 AND expires_at > ?9) < ?11",
    )
    .bind(new.id)
    .bind(new.establishment_id)
    .bind(new.kind)
    .bind(new.source)
    .bind(new.period.from)
    .bind(new.period.to)
    .bind(new.row_count)
    .bind(new.account_id)
    .bind(new.now)
    .bind(new.expires_at)
    .bind(max_active)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn list_active<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    now: &str,
) -> AppResult<Vec<ExportJob>> {
    Ok(sqlx::query_as(
        "SELECT id, kind, source, period_from, period_to, row_count, created_at, expires_at
         FROM analytics_export_jobs WHERE establishment_id = ? AND expires_at > ?
         ORDER BY created_at DESC, id",
    )
    .bind(establishment_id)
    .bind(now)
    .fetch_all(executor)
    .await?)
}

pub async fn find_active(
    pool: &SqlitePool,
    establishment_id: &str,
    export_id: &str,
    now: &str,
) -> AppResult<Option<ExportJob>> {
    Ok(sqlx::query_as(
        "SELECT id, kind, source, period_from, period_to, row_count, created_at, expires_at
         FROM analytics_export_jobs WHERE id = ? AND establishment_id = ? AND expires_at > ?",
    )
    .bind(export_id)
    .bind(establishment_id)
    .bind(now)
    .fetch_optional(pool)
    .await?)
}

pub async fn delete_expired(pool: &SqlitePool, now: &str) -> AppResult<u64> {
    Ok(
        sqlx::query("DELETE FROM analytics_export_jobs WHERE expires_at <= ?")
            .bind(now)
            .execute(pool)
            .await?
            .rows_affected(),
    )
}

/// Every `(establishment, export)` whose file must be kept.
pub async fn all_files(pool: &SqlitePool) -> AppResult<Vec<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT establishment_id, id FROM analytics_export_jobs")
            .fetch_all(pool)
            .await?,
    )
}
