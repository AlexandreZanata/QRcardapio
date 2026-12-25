//! CSV exports of the advanced report, kept for seven days in a private directory.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::config::Config;
use crate::domain::analytics::SourceFilter;
use crate::domain::analytics::metrics::Sales;
use crate::domain::analytics::period::Period;
use crate::domain::csv::text_cell;
use crate::error::{AppError, AppResult};
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::analytics_exports::{self, ExportJob, NewExport};
use crate::infrastructure::database::queries::analytics_reports::{self as queries, Scope};
use crate::infrastructure::storage::{atomic_write_file, resolve_safe_subpath};

pub const EXPORT_DAYS: i64 = 7;
const MAX_ACTIVE_EXPORTS: usize = 20;
/// Next to the exports, so a finished file is renamed into place.
const STAGING: &str = ".tmp";
const MAX_PRODUCT_ROWS: i64 = 50_000;
/// A file without a job is normally an export whose job is about to be committed.
const ORPHAN_GRACE: std::time::Duration = std::time::Duration::from_secs(3_600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Daily,
    Hourly,
    Channels,
    Products,
}

impl ExportKind {
    pub const ALL: [Self; 4] = [Self::Daily, Self::Hourly, Self::Channels, Self::Products];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Hourly => "hourly",
            Self::Channels => "channels",
            Self::Products => "products",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == raw)
    }
}

pub struct ExportRequest<'a> {
    pub establishment_id: &'a str,
    pub account_id: &'a str,
    pub kind: ExportKind,
    pub period: Period,
    pub source: SourceFilter,
    pub locale: Locale,
}

pub async fn create(
    pool: &SqlitePool,
    config: &Config,
    request: &ExportRequest<'_>,
    now: DateTime<Utc>,
) -> AppResult<String> {
    // The insert repeats this check atomically. Here it avoids rendering a file in vain.
    let active =
        analytics_exports::list_active(pool, request.establishment_id, &now.to_rfc3339()).await?;
    if active.len() >= MAX_ACTIVE_EXPORTS {
        return Err(AppError::Conflict("analytics.error.export_limit"));
    }
    let (content, row_count) = render(pool, request).await?;
    let id = Uuid::now_v7().to_string();
    let base = config.analytics_exports_dir();
    let target = file_path(config, request.establishment_id, &id)?;
    let written = target.clone();
    blocking(move || atomic_write_file(&base.join(STAGING), &written, content.as_bytes())).await?;

    let inserted = insert_job(pool, request, &id, row_count, now).await;
    if !matches!(inserted, Ok(true)) {
        blocking(move || Ok(std::fs::remove_file(target)?)).await?;
    }
    if inserted? {
        Ok(id)
    } else {
        Err(AppError::Conflict("analytics.error.export_limit"))
    }
}

async fn insert_job(
    pool: &SqlitePool,
    request: &ExportRequest<'_>,
    id: &str,
    row_count: i64,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let inserted = analytics_exports::insert_in(
        &mut tx,
        &NewExport {
            id,
            establishment_id: request.establishment_id,
            kind: request.kind.as_str(),
            source: request.source.as_str(),
            period: request.period,
            row_count,
            account_id: request.account_id,
            now: &now.to_rfc3339(),
            expires_at: &(now + Duration::days(EXPORT_DAYS)).to_rfc3339(),
        },
        MAX_ACTIVE_EXPORTS as i64,
    )
    .await?;
    tx.commit().await?;
    Ok(inserted)
}

/// Unexpired export of this establishment and where its file is.
pub async fn find(
    pool: &SqlitePool,
    config: &Config,
    establishment_id: &str,
    export_id: &str,
    now: DateTime<Utc>,
) -> AppResult<(ExportJob, PathBuf)> {
    let job = analytics_exports::find_active(pool, establishment_id, export_id, &now.to_rfc3339())
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let path = file_path(config, establishment_id, &job.id)?;
    Ok((job, path))
}

/// Deletes expired jobs, then every file that no job owns.
pub async fn sweep(pool: &SqlitePool, config: &Config, now: DateTime<Utc>) -> AppResult<()> {
    analytics_exports::delete_expired(pool, &now.to_rfc3339()).await?;
    let kept: HashSet<PathBuf> = analytics_exports::all_files(pool)
        .await?
        .iter()
        .map(|(establishment_id, id)| file_path(config, establishment_id, id))
        .collect::<AppResult<_>>()?;
    let base = config.analytics_exports_dir();
    blocking(move || remove_orphans(&base, &kept)).await
}

fn remove_orphans(base: &Path, kept: &HashSet<PathBuf>) -> AppResult<()> {
    let directories = match std::fs::read_dir(base) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for directory in directories {
        let directory = directory?.path();
        if !directory.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(&directory)? {
            let file = file?;
            let age = SystemTime::now()
                .duration_since(file.metadata()?.modified()?)
                .unwrap_or_default();
            if !kept.contains(&file.path()) && age > ORPHAN_GRACE {
                std::fs::remove_file(file.path())?;
            }
        }
        // An export may be about to write in the staging directory. For the others this
        // fails while files remain, which is the wanted result.
        if !directory.ends_with(STAGING) {
            let _ = std::fs::remove_dir(&directory);
        }
    }
    Ok(())
}

fn file_path(config: &Config, establishment_id: &str, export_id: &str) -> AppResult<PathBuf> {
    resolve_safe_subpath(
        &config.analytics_exports_dir(),
        &format!("{establishment_id}/{export_id}.csv"),
    )
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| AppError::Internal("analytics file task stopped".into()))?
}

/// Header and rows in the reader's language. Spreadsheets in Portuguese and Spanish expect `;`
/// and a decimal comma.
struct Sheet {
    locale: Locale,
    out: String,
    rows: i64,
}

impl Sheet {
    fn new(locale: Locale, columns: &[&str]) -> Self {
        let mut sheet = Self {
            locale,
            out: String::from("\u{feff}"),
            rows: -1,
        };
        let header = columns
            .iter()
            .map(|key| text_cell(Catalog::global().t(locale, key)))
            .collect();
        sheet.push(header);
        sheet
    }

    fn push(&mut self, cells: Vec<String>) {
        let delimiter = if self.locale == Locale::En { "," } else { ";" };
        self.out.push_str(&cells.join(delimiter));
        self.out.push_str("\r\n");
        self.rows += 1;
    }

    fn money(&self, centavos: i64) -> String {
        let mark = if self.locale == Locale::En { '.' } else { ',' };
        let sign = if centavos < 0 { "-" } else { "" };
        let value = centavos.unsigned_abs();
        format!("{sign}{}{mark}{:02}", value / 100, value % 100)
    }

    fn label(&self, prefix: &str, code: &str) -> String {
        text_cell(Catalog::global().t(self.locale, &format!("{prefix}.{code}")))
    }

    fn sales(&self, sales: &Sales) -> [String; 7] {
        [
            sales.orders_created.to_string(),
            sales.orders_completed.to_string(),
            sales.orders_cancelled.to_string(),
            sales.orders_rejected.to_string(),
            self.money(sales.gross_centavos),
            self.money(sales.refunded_centavos),
            self.money(sales.net_centavos()),
        ]
    }
}

const SALES_COLUMNS: [&str; 7] = [
    "analytics.metric.orders",
    "analytics.metric.completed",
    "analytics.metric.cancelled",
    "analytics.metric.rejected",
    "analytics.metric.gross",
    "analytics.metric.refunds",
    "analytics.metric.net",
];

async fn render(pool: &SqlitePool, request: &ExportRequest<'_>) -> AppResult<(String, i64)> {
    let mut conn = pool.acquire().await?;
    let scope = Scope {
        establishment_id: request.establishment_id,
        period: request.period,
        source: request.source,
    };
    let locale = request.locale;
    let mut sheet;
    match request.kind {
        ExportKind::Daily => {
            let mut columns = vec!["analytics.column.date"];
            columns.extend(SALES_COLUMNS);
            columns.extend(["analytics.points.granted", "analytics.points.reversed"]);
            sheet = Sheet::new(locale, &columns);
            for row in queries::daily(&mut conn, scope).await? {
                let mut cells = vec![row.local_date.to_string()];
                cells.extend(sheet.sales(&row.sales));
                cells.extend([
                    row.points_granted.to_string(),
                    row.points_reversed.to_string(),
                ]);
                sheet.push(cells);
            }
        }
        ExportKind::Hourly => {
            sheet = Sheet::new(
                locale,
                &[
                    "analytics.column.date",
                    "analytics.column.hour",
                    "analytics.metric.orders",
                    "analytics.metric.gross",
                ],
            );
            for row in queries::hourly(&mut conn, scope).await? {
                let cells = vec![
                    row.local_date.to_string(),
                    row.hour.to_string(),
                    row.orders_created.to_string(),
                    sheet.money(row.gross_centavos),
                ];
                sheet.push(cells);
            }
        }
        ExportKind::Channels => {
            let mut columns = vec!["analytics.column.channel", "analytics.column.method"];
            columns.extend(SALES_COLUMNS);
            sheet = Sheet::new(locale, &columns);
            for row in queries::channels(&mut conn, scope).await? {
                let mut cells = vec![
                    sheet.label("analytics.channel", &row.channel),
                    sheet.label("analytics.method", &row.payment_method),
                ];
                cells.extend(sheet.sales(&row.sales));
                sheet.push(cells);
            }
        }
        ExportKind::Products => {
            sheet = Sheet::new(
                locale,
                &[
                    "analytics.column.product",
                    "analytics.metric.quantity",
                    "analytics.metric.gross",
                ],
            );
            for row in queries::products(&mut conn, scope, MAX_PRODUCT_ROWS).await? {
                let cells = vec![
                    text_cell(&row.product_label),
                    row.quantity.to_string(),
                    sheet.money(row.gross_centavos),
                ];
                sheet.push(cells);
            }
        }
    }
    Ok((sheet.out, sheet.rows))
}
