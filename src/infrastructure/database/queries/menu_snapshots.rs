//! SQLite storage for the latest published menu snapshot.

use serde_json::json;
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use crate::domain::events::{EventType, NewEvent};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

mod stored_format;

pub(crate) use stored_format::decode_snapshot;
pub(super) use stored_format::encode_snapshot;

pub const SNAPSHOT_SCHEMA_VERSION: i64 = 1;

pub(super) async fn upsert_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    version: i64,
    payload_json: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO menu_publication_snapshots (
            establishment_id, publication_version, schema_version, payload_json, created_at
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
            publication_version = excluded.publication_version,
            schema_version = excluded.schema_version,
            payload_json = excluded.payload_json,
            created_at = excluded.created_at",
    )
    .bind(est_id)
    .bind(version)
    .bind(SNAPSHOT_SCHEMA_VERSION)
    .bind(payload_json)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn delete_in(conn: &mut SqliteConnection, est_id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM menu_publication_snapshots WHERE establishment_id = ?")
        .bind(est_id)
        .execute(conn)
        .await?;
    Ok(())
}

pub struct StoredSnapshotRow {
    pub publication_version: i64,
    pub schema_version: i64,
    pub payload_json: String,
}

pub struct StoredRepublishState {
    pub is_published: bool,
    pub has_unpublished_changes: bool,
    pub published_version: i64,
    pub snapshot: Option<StoredSnapshotRow>,
    pub canonical_origin: Option<String>,
}

/// Loads establishment publication state, stored snapshot, and saved canonical origin in one
/// consistent read transaction.
pub async fn load_republish_state(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<Option<StoredRepublishState>> {
    let mut tx = pool.begin().await?;
    let est: Option<(bool, bool, i64)> = sqlx::query_as(
        "SELECT is_published, has_unpublished_changes, published_version
         FROM establishments WHERE id = ?",
    )
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((is_published, has_unpublished_changes, published_version)) = est else {
        tx.commit().await?;
        return Ok(None);
    };
    let snap: Option<(i64, i64, String)> = sqlx::query_as(
        "SELECT publication_version, schema_version, payload_json
         FROM menu_publication_snapshots WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;
    let canonical_origin: Option<String> = sqlx::query_scalar(
        "SELECT origin FROM published_canonical_origins WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(StoredRepublishState {
        is_published,
        has_unpublished_changes,
        published_version,
        snapshot: snap.map(|(publication_version, schema_version, payload_json)| {
            StoredSnapshotRow {
                publication_version,
                schema_version,
                payload_json,
            }
        }),
        canonical_origin,
    }))
}

/// Records a system republication rendered from the stored snapshot.
/// Never touches `has_unpublished_changes` or `updated_at`, so `track_menu_draft_edits` does not
/// fire and pending draft revisions stay intact.
#[allow(clippy::too_many_arguments)]
pub async fn record_stored_republish_success(
    pool: &SqlitePool,
    est_id: &str,
    expected_version: i64,
    new_version: i64,
    html_bytes: i64,
    asset_count: i64,
    duration_ms: i64,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let updated_est = sqlx::query(
        "UPDATE establishments
         SET published_version = ?, last_published_at = ?
         WHERE id = ? AND is_published = 1 AND published_version = ?",
    )
    .bind(new_version)
    .bind(now)
    .bind(est_id)
    .bind(expected_version)
    .execute(&mut *tx)
    .await?;
    if updated_est.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }

    let updated_snap = sqlx::query(
        "UPDATE menu_publication_snapshots
         SET publication_version = ?, created_at = ?
         WHERE establishment_id = ? AND publication_version = ?",
    )
    .bind(new_version)
    .bind(now)
    .bind(est_id)
    .bind(expected_version)
    .execute(&mut *tx)
    .await?;
    if updated_snap.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO publications (
            id, establishment_id, version, status, html_bytes, asset_count, duration_ms, error_message, published_at
         ) VALUES (?, ?, ?, 'published', ?, ?, ?, NULL, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(new_version)
    .bind(html_bytes)
    .bind(asset_count)
    .bind(duration_ms)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let event = NewEvent::new(
        EventType::CatalogPublished,
        est_id,
        est_id,
        json!({
            "channel": "menu",
            "publication_version": new_version,
            "html_bytes": html_bytes,
            "asset_count": asset_count,
        }),
    )
    .deduplicated(format!("CatalogPublished:menu:{est_id}:{new_version}"));
    super::domain_events::append(&mut tx, &event).await?;

    tx.commit().await?;
    Ok(true)
}
