//! Name, address of the menu, texts, color, links and logo of an establishment, with the audit row of
//! what really changed.

use sqlx::{SqliteConnection, SqlitePool};

use super::audit;
use super::mappers::row_to_establishment;
use super::media::{delete_media_asset_in, insert_replacement_in, take_media_asset_in};
use crate::domain::audit::{AuditAction, AuditScope, NewAuditEntry};
use crate::domain::establishment::Establishment;
use crate::domain::publication::MediaAsset;
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[allow(clippy::too_many_arguments)]
pub async fn update_establishment_profile_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    slug: &str,
    name: &str,
    description: &str,
    description_en: &str,
    description_es: &str,
    accent_color: &str,
    google_maps_url: Option<Option<&str>>,
    google_review_url: Option<Option<&str>>,
    now: &str,
) -> AppResult<Option<Establishment>> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let old = establishment_in(&mut tx, est_id).await?;
    let row = sqlx::query(
        "UPDATE establishments
         SET slug = ?, name = ?, description = ?, description_en = ?, description_es = ?,
             accent_color = ?,
             google_maps_url = CASE WHEN ? THEN ? ELSE google_maps_url END,
             google_review_url = CASE WHEN ? THEN ? ELSE google_review_url END,
             has_unpublished_changes = 1, updated_at = ?
         WHERE id = ? AND (
             (published_version = 0 AND NOT EXISTS (
                 SELECT 1 FROM storefronts s WHERE s.establishment_id = establishments.id AND s.published_version > 0
             ))
             OR slug = ?
         )
         RETURNING *",
    )
    .bind(slug)
    .bind(name)
    .bind(description)
    .bind(description_en)
    .bind(description_es)
    .bind(accent_color)
    .bind(google_maps_url.is_some())
    .bind(google_maps_url.flatten())
    .bind(google_review_url.is_some())
    .bind(google_review_url.flatten())
    .bind(now)
    .bind(est_id)
    .bind(slug)
    .fetch_optional(&mut *tx)
    .await?;
    let (Some(old), Some(row)) = (old, row) else {
        return Ok(None);
    };
    let updated = row_to_establishment(&row);
    append_profile_diff_in(&mut tx, scope, &old, &updated).await?;
    tx.commit().await?;
    Ok(Some(updated))
}

pub(super) async fn establishment_in(
    conn: &mut SqliteConnection,
    est_id: &str,
) -> AppResult<Option<Establishment>> {
    Ok(sqlx::query("SELECT * FROM establishments WHERE id = ?")
        .bind(est_id)
        .fetch_optional(conn)
        .await?
        .map(|row| row_to_establishment(&row)))
}

/// Records the settings that differ between the two rows, and nothing when they are equal.
pub(super) async fn append_profile_diff_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    old: &Establishment,
    new: &Establishment,
) -> AppResult<()> {
    let texts = |est: &Establishment| {
        [
            est.description.clone(),
            est.description_en.clone(),
            est.description_es.clone(),
        ]
    };
    let fields: Vec<&str> = [
        ("name", old.name != new.name),
        ("slug", old.slug != new.slug),
        ("description", texts(old) != texts(new)),
        ("accent_color", old.accent_color != new.accent_color),
        (
            "google_maps_url",
            old.google_maps_url != new.google_maps_url,
        ),
        (
            "google_review_url",
            old.google_review_url != new.google_review_url,
        ),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect();
    if fields.is_empty() {
        return Ok(());
    }
    append_settings_in(conn, scope, &fields).await
}

async fn append_settings_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    fields: &[&str],
) -> AppResult<()> {
    audit::append_in(
        conn,
        scope,
        NewAuditEntry::new(AuditAction::SettingsChanged)
            .details(serde_json::json!({ "fields": fields })),
    )
    .await
}

/// Stores `logo` in place of the present logo, or removes it when `None`. Returns the logo that lost
/// its place: remove its files.
pub async fn set_logo_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    logo: Option<&MediaAsset>,
    now: &str,
) -> AppResult<Option<MediaAsset>> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let old_id: Option<String> =
        sqlx::query_scalar("SELECT logo_asset_id FROM establishments WHERE id = ?")
            .bind(est_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
    let replaced = match logo {
        Some(logo) => insert_replacement_in(&mut tx, logo, old_id.as_deref()).await?,
        None => take_media_asset_in(&mut tx, est_id, old_id.as_deref()).await?,
    };
    sqlx::query(
        "UPDATE establishments
         SET logo_asset_id = ?, has_unpublished_changes = 1, updated_at = ?
         WHERE id = ?",
    )
    .bind(logo.map(|logo| &logo.id))
    .bind(now)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;
    if let Some(old) = &replaced {
        delete_media_asset_in(&mut tx, est_id, &old.id).await?;
    }
    if logo.is_some() || old_id.is_some() {
        append_settings_in(&mut tx, scope, &["logo"]).await?;
    }
    tx.commit().await?;
    Ok(replaced)
}
