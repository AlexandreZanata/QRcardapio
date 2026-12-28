use std::collections::HashMap;

use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::audit;
use super::mappers::{row_to_category, row_to_establishment, row_to_media, row_to_product};
use super::{menu_options, menu_profiles, menu_snapshots};
use crate::domain::audit::{Actor, AuditAction, AuditScope, NewAuditEntry, OwnedActor};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::publication::{MediaAsset, MenuSnapshot, SnapshotCategory, SnapshotProduct};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

pub async fn load_menu_snapshot(
    pool: &SqlitePool,
    est_id: &str,
    include_hidden: bool,
) -> AppResult<Option<MenuSnapshot>> {
    let mut tx = pool.begin().await?;
    let snapshot = load_menu_snapshot_in(&mut tx, est_id, include_hidden).await?;
    tx.commit().await?;
    Ok(snapshot)
}

pub async fn load_menu_preview(pool: &SqlitePool, est_id: &str) -> AppResult<Option<MenuSnapshot>> {
    let mut tx = pool.begin().await?;
    let snapshot = load_menu_display_snapshot_in(&mut tx, est_id, true).await?;
    tx.commit().await?;
    Ok(snapshot)
}

async fn load_menu_display_snapshot_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    include_hidden: bool,
) -> AppResult<Option<MenuSnapshot>> {
    let mut snapshot = load_menu_snapshot_in(conn, est_id, include_hidden).await?;
    if let Some(snapshot) = &mut snapshot {
        if menu_options::enabled_in(&mut *conn, est_id).await? {
            menu_options::attach_catalog_options(conn, snapshot).await?;
        }
        menu_profiles::attach_place_and_cover_in(conn, snapshot).await?;
    }
    Ok(snapshot)
}

pub(super) async fn load_menu_snapshot_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    include_hidden: bool,
) -> AppResult<Option<MenuSnapshot>> {
    let est_row = sqlx::query("SELECT * FROM establishments WHERE id = ?")
        .bind(est_id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(est_row) = est_row else {
        return Ok(None);
    };
    let establishment = row_to_establishment(&est_row);

    let media_rows = sqlx::query("SELECT * FROM media_assets WHERE establishment_id = ?")
        .bind(est_id)
        .fetch_all(&mut *conn)
        .await?;
    let mut media_map: HashMap<String, MediaAsset> = media_rows
        .iter()
        .map(|r| {
            let m = row_to_media(r);
            (m.id.clone(), m)
        })
        .collect();

    let logo = establishment
        .logo_asset_id
        .as_ref()
        .and_then(|id| media_map.get(id).cloned());

    let cat_rows = if include_hidden {
        sqlx::query(
            "SELECT * FROM categories WHERE establishment_id = ? ORDER BY position ASC, id ASC",
        )
        .bind(est_id)
        .fetch_all(&mut *conn)
        .await?
    } else {
        sqlx::query(
            "SELECT * FROM categories WHERE establishment_id = ? AND is_visible = 1 ORDER BY position ASC, id ASC",
        )
        .bind(est_id)
        .fetch_all(&mut *conn)
        .await?
    };

    let prod_rows = if include_hidden {
        sqlx::query(
            "SELECT * FROM products WHERE establishment_id = ? ORDER BY position ASC, id ASC",
        )
        .bind(est_id)
        .fetch_all(&mut *conn)
        .await?
    } else {
        sqlx::query(
            "SELECT * FROM products WHERE establishment_id = ? AND is_visible = 1 ORDER BY position ASC, id ASC",
        )
        .bind(est_id)
        .fetch_all(&mut *conn)
        .await?
    };

    let mut products_by_cat: HashMap<String, Vec<SnapshotProduct>> = HashMap::new();
    for r in &prod_rows {
        let product = row_to_product(r);
        let image = product
            .image_asset_id
            .as_ref()
            .and_then(|id| media_map.get(id).cloned());
        products_by_cat
            .entry(product.category_id.clone())
            .or_default()
            .push(SnapshotProduct {
                product,
                image,
                choices: Vec::new(),
                catalog_options: Default::default(),
            });
    }
    media_map.clear();

    let categories = cat_rows
        .iter()
        .map(|r| {
            let category = row_to_category(r);
            let products = products_by_cat.remove(&category.id).unwrap_or_default();
            SnapshotCategory { category, products }
        })
        .collect();

    Ok(Some(MenuSnapshot {
        establishment,
        logo,
        cover: None,
        place: None,
        categories,
    }))
}

pub struct MenuPublicationSource {
    pub snapshot: MenuSnapshot,
    draft_revision: i64,
    actor: Option<OwnedActor>,
}

impl MenuPublicationSource {
    pub(crate) fn draft_revision(&self) -> i64 {
        self.draft_revision
    }

    pub fn with_actor(mut self, actor: Option<Actor<'_>>) -> Self {
        self.actor = actor.map(Actor::to_owned);
        self
    }
}

pub async fn capture_menu_publication(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<Option<MenuPublicationSource>> {
    let mut tx = pool.begin().await?;
    let snapshot = load_menu_display_snapshot_in(&mut tx, est_id, false).await?;
    let draft_revision =
        sqlx::query_scalar("SELECT revision FROM menu_draft_revisions WHERE establishment_id = ?")
            .bind(est_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(0);
    tx.commit().await?;
    Ok(snapshot.map(|snapshot| MenuPublicationSource {
        snapshot,
        draft_revision,
        actor: None,
    }))
}

pub async fn record_publication_success(
    pool: &SqlitePool,
    source: &MenuPublicationSource,
    new_version: i64,
    html_bytes: i64,
    asset_count: i64,
    duration_ms: i64,
    now: &str,
) -> AppResult<()> {
    let est_id = &source.snapshot.establishment.id;
    let payload_json = menu_snapshots::encode_snapshot(&source.snapshot)?;
    let mut tx = begin_immediate(pool).await?;
    sqlx::query(
        "UPDATE establishments
         SET is_published = 1, published_version = ?,
             has_unpublished_changes = COALESCE((
                 SELECT revision FROM menu_draft_revisions WHERE establishment_id = establishments.id
             ), 0) <> ?,
             last_published_at = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(new_version)
    .bind(source.draft_revision)
    .bind(now)
    .bind(now)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO publications (id, establishment_id, version, status, html_bytes, asset_count, duration_ms, error_message, published_at)
         VALUES (?, ?, ?, 'published', ?, ?, ?, NULL, ?)",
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

    menu_snapshots::upsert_in(&mut tx, est_id, new_version, &payload_json, now).await?;

    let event = NewEvent::new(
        EventType::CatalogPublished,
        est_id,
        est_id,
        serde_json::json!({
            "channel": "menu",
            "publication_version": new_version,
            "html_bytes": html_bytes,
            "asset_count": asset_count,
        }),
    )
    .deduplicated(format!("CatalogPublished:menu:{est_id}:{new_version}"));
    super::domain_events::append(&mut tx, &event).await?;

    let scope = match source.actor.as_ref() {
        Some(actor) => AuditScope::with_actor(est_id, actor.as_actor()),
        None => AuditScope::system(est_id),
    };
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::MenuPublished)
            .subject("menu", est_id)
            .details(serde_json::json!({ "version": new_version })),
    )
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn record_publication_failure(
    pool: &SqlitePool,
    est_id: &str,
    attempted_version: i64,
    error_message: &str,
    duration_ms: i64,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO publications (id, establishment_id, version, status, html_bytes, asset_count, duration_ms, error_message, published_at)
         VALUES (?, ?, ?, 'failed', 0, 0, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(attempted_version)
    .bind(duration_ms)
    .bind(error_message)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_unpublish(
    pool: &SqlitePool,
    est_id: &str,
    current_version: i64,
    now: &str,
) -> AppResult<()> {
    record_unpublish_with_actor(pool, est_id, current_version, None, now).await
}

pub async fn record_unpublish_with_actor(
    pool: &SqlitePool,
    est_id: &str,
    current_version: i64,
    actor: Option<Actor<'_>>,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let was_online: Option<bool> =
        sqlx::query_scalar("SELECT is_published FROM establishments WHERE id = ?")
            .bind(est_id)
            .fetch_optional(&mut *tx)
            .await?;
    sqlx::query(
        "UPDATE establishments
         SET is_published = 0, has_unpublished_changes = 1, updated_at = ?
         WHERE id = ?",
    )
    .bind(now)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO publications (id, establishment_id, version, status, html_bytes, asset_count, duration_ms, error_message, published_at)
         VALUES (?, ?, ?, 'unpublished', 0, 0, 0, NULL, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(current_version)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    menu_snapshots::delete_in(&mut tx, est_id).await?;
    let scope = match actor {
        Some(a) => AuditScope::with_actor(est_id, a),
        None => AuditScope::system(est_id),
    };
    // A second click, or a menu that was never online, changes nothing for the public.
    if was_online == Some(true) {
        audit::append_in(
            &mut tx,
            scope,
            NewAuditEntry::new(AuditAction::MenuUnpublished)
                .subject("menu", est_id)
                .details(serde_json::json!({ "version": current_version })),
        )
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub struct PublishedMenuSitemapRow {
    pub slug: String,
    pub lastmod: String,
}

pub async fn list_published_establishment_ids(pool: &SqlitePool) -> AppResult<Vec<String>> {
    let ids = sqlx::query_scalar("SELECT id FROM establishments WHERE is_published = 1")
        .fetch_all(pool)
        .await?;
    Ok(ids)
}

pub async fn list_published_menus_for_sitemap(
    pool: &SqlitePool,
    limit: i64,
) -> AppResult<Vec<PublishedMenuSitemapRow>> {
    let rows = sqlx::query(
        "SELECT slug, COALESCE(last_published_at, updated_at) AS lastmod
         FROM establishments
         WHERE is_published = 1
         ORDER BY COALESCE(last_published_at, updated_at) DESC, id ASC
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;

    use sqlx::Row;
    Ok(rows
        .into_iter()
        .map(|row| PublishedMenuSitemapRow {
            slug: row.get("slug"),
            lastmod: row.get("lastmod"),
        })
        .collect())
}
