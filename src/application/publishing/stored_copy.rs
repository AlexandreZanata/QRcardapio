//! System republication from `menu_publication_snapshots` for menus with pending drafts.

use std::time::Instant;

use chrono::Utc;
use sqlx::SqlitePool;

use super::media_vault::load_media_with_vault;
use super::write_static_snapshot_with_media_and_canonical;
use crate::config::Config;
use crate::domain::establishment::Slug;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    menu_snapshots::{
        SNAPSHOT_SCHEMA_VERSION, decode_snapshot, load_republish_state,
        record_stored_republish_success,
    },
    record_publication_failure,
};
use crate::infrastructure::storage::resolve_safe_subpath;

pub(super) enum StoredRepublishOutcome {
    Republished,
    Unchanged,
    Skipped,
}

/// Re-renders a published menu with a pending draft from its stored snapshot while the caller
/// already holds the establishment's publication lock.
pub(super) async fn republish_stored_locked(
    pool: &SqlitePool,
    config: &Config,
    est_id: &str,
) -> AppResult<StoredRepublishOutcome> {
    let started = Instant::now();
    let Some(state) = load_republish_state(pool, est_id).await? else {
        return Ok(StoredRepublishOutcome::Skipped);
    };
    if !state.is_published || !state.has_unpublished_changes {
        return Ok(StoredRepublishOutcome::Skipped);
    }
    let Some(snap_row) = state.snapshot else {
        tracing::info!(establishment_id = %est_id, "stored republish skipped: no snapshot");
        return Ok(StoredRepublishOutcome::Skipped);
    };
    if snap_row.publication_version != state.published_version
        || snap_row.schema_version != SNAPSHOT_SCHEMA_VERSION
    {
        tracing::info!(
            establishment_id = %est_id,
            stored_version = snap_row.publication_version,
            published_version = state.published_version,
            schema_version = snap_row.schema_version,
            "stored republish skipped: snapshot version or schema mismatch"
        );
        return Ok(StoredRepublishOutcome::Skipped);
    }

    let attempted_version = state.published_version + 1;
    let res: AppResult<(bool, usize, usize)> = (|| {
        let snapshot = decode_snapshot(&snap_row.payload_json)?;
        let slug = Slug::validate_existing(&snapshot.establishment.slug)?;
        let index_path =
            resolve_safe_subpath(&config.published_dir(), slug.as_str())?.join("index.html");
        let old_index = std::fs::read(&index_path).ok();

        let (html_bytes, asset_count) = write_static_snapshot_with_media_and_canonical(
            config,
            &snapshot,
            state.canonical_origin.as_deref(),
            |filename| load_media_with_vault(config, est_id, slug.as_str(), filename),
        )?;
        let new_index = std::fs::read(&index_path)?;
        let changed = old_index.as_deref() != Some(new_index.as_slice());
        Ok((changed, html_bytes, asset_count))
    })();

    let elapsed_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    let now = Utc::now().to_rfc3339();
    match res {
        Ok((false, _, _)) => Ok(StoredRepublishOutcome::Unchanged),
        Ok((true, html_bytes, asset_count)) => {
            let recorded = record_stored_republish_success(
                pool,
                est_id,
                state.published_version,
                attempted_version,
                html_bytes as i64,
                asset_count as i64,
                elapsed_ms,
                &now,
            )
            .await?;
            Ok(if recorded {
                StoredRepublishOutcome::Republished
            } else {
                StoredRepublishOutcome::Skipped
            })
        }
        Err(err) => {
            tracing::error!(
                establishment_id = %est_id,
                error = %err,
                "stored menu republication failed; previous snapshot preserved"
            );
            let _ = record_publication_failure(
                pool,
                est_id,
                attempted_version,
                &err.to_string(),
                elapsed_ms,
                &now,
            )
            .await;
            Err(AppError::Internal(format!("publication failed: {err}")))
        }
    }
}
