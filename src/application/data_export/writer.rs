//! Constant-memory streaming JSON writer for full establishment exports.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::{AssertSqlSafe, Row, SqlitePool, sqlite::SqliteRow};
use tempfile::NamedTempFile;

use super::{STAGING, blocking, file_path};
use crate::config::Config;
use crate::domain::data_export::{
    EXPORT_FORMAT, EXPORT_VERSION, SECTIONS, build_select_json_sql, exported_tables,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::storage::resolve_safe_subpath;

const BUFFER_FLUSH_BYTES: usize = 256 * 1024;
const HASH_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ExportWriteStats {
    pub byte_size: i64,
    pub sha256: String,
    pub max_buffered_bytes: usize,
    pub row_count: u64,
}

/// Moments of a job where a test can act. The server does nothing there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportStep {
    /// The snapshot is open and the first table is written.
    FirstTableWritten,
    /// The file is finished or has failed, and the job is still `running`.
    BeforeClose,
}

pub type Checkpoint<'a> =
    &'a (dyn Fn(ExportStep) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync);

struct ExportSink {
    buf: String,
    file: NamedTempFile,
    hasher: Sha256,
    byte_size: u64,
    max_buffered_bytes: usize,
    row_count: u64,
    first_in_array: bool,
    photo_files: BTreeSet<String>,
}

impl ExportSink {
    fn new(tmp_dir: &Path) -> AppResult<Self> {
        let file = NamedTempFile::new_in(tmp_dir)?;
        Ok(Self {
            buf: String::with_capacity(BUFFER_FLUSH_BYTES + 1024),
            file,
            hasher: Sha256::new(),
            byte_size: 0,
            max_buffered_bytes: 0,
            row_count: 0,
            first_in_array: true,
            photo_files: BTreeSet::new(),
        })
    }

    fn push_str(&mut self, s: &str) -> std::io::Result<()> {
        self.buf.push_str(s);
        if self.buf.len() >= BUFFER_FLUSH_BYTES {
            self.flush()?;
        }
        Ok(())
    }

    fn push_array_item(&mut self, json_item: &str) -> std::io::Result<()> {
        if self.first_in_array {
            self.first_in_array = false;
            self.push_str("\n")?;
        } else {
            self.push_str(",\n")?;
        }
        self.push_str(json_item)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let bytes = self.buf.as_bytes();
        self.max_buffered_bytes = self.max_buffered_bytes.max(bytes.len());
        self.file.write_all(bytes)?;
        self.hasher.update(bytes);
        self.byte_size = self.byte_size.saturating_add(bytes.len() as u64);
        self.buf.clear();
        Ok(())
    }

    fn record_media_filenames(&mut self, row_json: &str) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(row_json) {
            for key in ["filename_large", "filename_thumb"] {
                if let Some(name) = value.get(key).and_then(serde_json::Value::as_str)
                    && !name.is_empty()
                {
                    self.photo_files.insert(name.to_owned());
                }
            }
        }
    }
}

/// Streams a consistent snapshot of one establishment's exportable tables into a temp file,
/// releases the SQLite snapshot before hashing photo files in chunks, and atomically persists
/// the completed JSON file with mode `0600`.
pub async fn write_establishment_export(
    pool: &SqlitePool,
    config: &Config,
    est_id: &str,
    job_id: &str,
    now: DateTime<Utc>,
    checkpoint: Checkpoint<'_>,
) -> AppResult<ExportWriteStats> {
    let base = config.data_exports_dir();
    let tmp_dir = base.join(STAGING);
    let target = file_path(config, est_id, job_id)?;
    let target_parent = target
        .parent()
        .ok_or_else(|| AppError::Internal("export target missing parent".into()))?
        .to_path_buf();

    let tmp_dir_create = tmp_dir.clone();
    let sink = blocking(move || {
        std::fs::create_dir_all(&tmp_dir_create)?;
        std::fs::create_dir_all(&target_parent)?;
        ExportSink::new(&tmp_dir_create)
    })
    .await?;

    let generated_at = serde_json::to_string(&now.to_rfc3339())
        .map_err(|_| AppError::Internal("timestamp serialization failed".into()))?;
    let header = format!(
        "{{\"format\":\"{EXPORT_FORMAT}\",\"version\":{EXPORT_VERSION},\"generated_at\":{generated_at},\"sections\":{{"
    );
    let shared_sink = Arc::new(Mutex::new(sink));
    write_fragment(&shared_sink, &header)?;

    let tables = exported_tables();
    // Single deferred read transaction holds one consistent WAL snapshot across all tables.
    // Never touch `pool` while `tx` is open (`DB_MAX_CONNECTIONS` may be 1).
    let mut tx = pool.begin().await?;
    let mut any_table = false;
    for (section_idx, section) in SECTIONS.iter().enumerate() {
        if section_idx > 0 {
            write_fragment(&shared_sink, ",")?;
        }
        write_fragment(&shared_sink, &format!("\"{section}\":{{"))?;
        let mut first_table = true;
        for spec in tables.iter().filter(|t| t.section == *section) {
            if !first_table {
                write_fragment(&shared_sink, ",")?;
            }
            first_table = false;
            write_fragment(&shared_sink, &format!("\"{}\":[", spec.table))?;
            {
                let mut guard = lock_sink(&shared_sink)?;
                guard.first_in_array = true;
            }
            let sql = build_select_json_sql(spec);
            let is_media = spec.table == "media_assets";
            let sink_for_row = Arc::clone(&shared_sink);
            // `try_map` runs once per yielded row; returning `()` keeps `Vec<()>` at 0 heap bytes
            // so memory stays bounded by the 256 KiB flush buffer without requiring `futures-util`.
            let _rows: Vec<()> = sqlx::query(AssertSqlSafe(sql))
                .bind(est_id)
                .try_map(move |row: SqliteRow| {
                    let row_json: String = row.try_get(0)?;
                    let mut guard = sink_for_row.lock().map_err(|_| {
                        sqlx::Error::Io(std::io::Error::other("export sink poisoned"))
                    })?;
                    guard.push_array_item(&row_json).map_err(sqlx::Error::Io)?;
                    guard.row_count = guard.row_count.saturating_add(1);
                    if is_media {
                        guard.record_media_filenames(&row_json);
                    }
                    Ok(())
                })
                .fetch_all(&mut *tx)
                .await?;
            write_fragment(&shared_sink, "]")?;
            if !any_table {
                any_table = true;
                checkpoint(ExportStep::FirstTableWritten).await;
            }
        }
        write_fragment(&shared_sink, "}")?;
    }
    // Release the SQLite read snapshot before reading/hashing photo files on disk.
    tx.rollback().await?;

    let mut sink = Arc::try_unwrap(shared_sink)
        .map_err(|_| AppError::Internal("export sink still shared".into()))?
        .into_inner()
        .map_err(|_| AppError::Internal("export sink poisoned".into()))?;
    sink.push_str("},\"photos\":[")?;
    sink.first_in_array = true;

    let photo_files = std::mem::take(&mut sink.photo_files);
    let media_est_dir = resolve_safe_subpath(&config.media_dir(), est_id)?;
    let stats = blocking(move || -> AppResult<ExportWriteStats> {
        for filename in photo_files {
            let hash_json = match hash_photo_file(&media_est_dir, &filename) {
                Some(hex_hash) => format!("\"{hex_hash}\""),
                None => "null".to_owned(),
            };
            let file_json = serde_json::to_string(&filename)
                .map_err(|_| AppError::Internal("photo filename serialization failed".into()))?;
            let entry = format!("{{\"file\":{file_json},\"sha256\":{hash_json}}}");
            sink.push_array_item(&entry)?;
        }
        sink.push_str("],\"complete\":true}\n")?;
        sink.flush()?;
        sink.file.as_file().sync_all()?;
        restrict_file_permissions(sink.file.path())?;
        let byte_size = i64::try_from(sink.byte_size)
            .map_err(|_| AppError::Internal("export file size overflow".into()))?;
        let sha256 = hex::encode(sink.hasher.finalize());
        let max_buffered_bytes = sink.max_buffered_bytes;
        let row_count = sink.row_count;
        sink.file.persist(&target).map_err(|e| e.error)?;
        Ok(ExportWriteStats {
            byte_size,
            sha256,
            max_buffered_bytes,
            row_count,
        })
    })
    .await?;

    Ok(stats)
}

fn lock_sink(sink: &Arc<Mutex<ExportSink>>) -> AppResult<std::sync::MutexGuard<'_, ExportSink>> {
    sink.lock()
        .map_err(|_| AppError::Internal("export sink poisoned".into()))
}

fn write_fragment(sink: &Arc<Mutex<ExportSink>>, text: &str) -> AppResult<()> {
    let mut guard = lock_sink(sink)?;
    guard.push_str(text)?;
    Ok(())
}

fn hash_photo_file(media_est_dir: &Path, filename: &str) -> Option<String> {
    let path = resolve_safe_subpath(media_est_dir, filename).ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; HASH_CHUNK_BYTES];
    loop {
        let n = file.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Some(hex::encode(hasher.finalize()))
}

#[cfg(unix)]
fn restrict_file_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_file_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}
