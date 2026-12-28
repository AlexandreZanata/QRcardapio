//! Versioned serde DTO and SQLite storage for the latest published menu snapshot.

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use crate::domain::category::Category;
use crate::domain::commerce::catalog_options::ProductVariation;
use crate::domain::commerce::catalog_snapshot::CatalogAddonGroup;
use crate::domain::establishment::Establishment;
use crate::domain::events::{EventType, NewEvent};
use crate::domain::menu_profile::MenuPlace;
use crate::domain::product::Product;
use crate::domain::publication::{
    MediaAsset, MediaKind, MenuSnapshot, ProductCatalogOptions, SnapshotCategory, SnapshotProduct,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub const SNAPSHOT_SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMenuPayload {
    establishment: StoredEstablishment,
    #[serde(default)]
    logo: Option<StoredMediaAsset>,
    #[serde(default)]
    cover: Option<StoredMediaAsset>,
    #[serde(default)]
    place: Option<MenuPlace>,
    #[serde(default)]
    categories: Vec<StoredCategory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredEstablishment {
    id: String,
    slug: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    description_en: String,
    #[serde(default)]
    description_es: String,
    accent_color: String,
    #[serde(default)]
    logo_asset_id: Option<String>,
    #[serde(default)]
    google_maps_url: Option<String>,
    #[serde(default)]
    google_review_url: Option<String>,
    #[serde(default)]
    is_published: bool,
    #[serde(default)]
    published_version: i64,
    #[serde(default)]
    has_unpublished_changes: bool,
    #[serde(default)]
    last_published_at: Option<String>,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMediaAsset {
    id: String,
    establishment_id: String,
    kind: String,
    content_hash: String,
    mime_type: String,
    width: i64,
    height: i64,
    byte_size: i64,
    filename_large: String,
    filename_thumb: String,
    #[serde(default)]
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCategory {
    id: String,
    establishment_id: String,
    name: String,
    #[serde(default)]
    name_en: String,
    #[serde(default)]
    name_es: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    description_en: String,
    #[serde(default)]
    description_es: String,
    #[serde(default)]
    position: i64,
    #[serde(default = "default_true")]
    is_visible: bool,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    products: Vec<StoredProduct>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredProduct {
    id: String,
    establishment_id: String,
    category_id: String,
    name: String,
    #[serde(default)]
    name_en: String,
    #[serde(default)]
    name_es: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    description_en: String,
    #[serde(default)]
    description_es: String,
    price_centavos: i64,
    #[serde(default)]
    image_asset_id: Option<String>,
    #[serde(default)]
    position: i64,
    #[serde(default = "default_true")]
    is_available: bool,
    #[serde(default = "default_true")]
    is_visible: bool,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    image: Option<StoredMediaAsset>,
    #[serde(default)]
    catalog_options: StoredCatalogOptions,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredCatalogOptions {
    #[serde(default)]
    variations: Vec<ProductVariation>,
    #[serde(default)]
    addon_groups: Vec<CatalogAddonGroup>,
    #[serde(default)]
    half_and_half: bool,
}

fn default_true() -> bool {
    true
}

impl From<&MediaAsset> for StoredMediaAsset {
    fn from(a: &MediaAsset) -> Self {
        Self {
            id: a.id.clone(),
            establishment_id: a.establishment_id.clone(),
            kind: a.kind.as_str().to_owned(),
            content_hash: a.content_hash.clone(),
            mime_type: a.mime_type.clone(),
            width: a.width,
            height: a.height,
            byte_size: a.byte_size,
            filename_large: a.filename_large.clone(),
            filename_thumb: a.filename_thumb.clone(),
            created_at: a.created_at.clone(),
        }
    }
}

impl From<StoredMediaAsset> for MediaAsset {
    fn from(a: StoredMediaAsset) -> Self {
        Self {
            id: a.id,
            establishment_id: a.establishment_id,
            kind: MediaKind::from_db(&a.kind),
            content_hash: a.content_hash,
            mime_type: a.mime_type,
            width: a.width,
            height: a.height,
            byte_size: a.byte_size,
            filename_large: a.filename_large,
            filename_thumb: a.filename_thumb,
            created_at: a.created_at,
        }
    }
}

pub(crate) fn encode_snapshot(snapshot: &MenuSnapshot) -> AppResult<String> {
    let e = &snapshot.establishment;
    let payload = StoredMenuPayload {
        establishment: StoredEstablishment {
            id: e.id.clone(),
            slug: e.slug.clone(),
            name: e.name.clone(),
            description: e.description.clone(),
            description_en: e.description_en.clone(),
            description_es: e.description_es.clone(),
            accent_color: e.accent_color.clone(),
            logo_asset_id: e.logo_asset_id.clone(),
            google_maps_url: e.google_maps_url.clone(),
            google_review_url: e.google_review_url.clone(),
            is_published: e.is_published,
            published_version: e.published_version,
            has_unpublished_changes: e.has_unpublished_changes,
            last_published_at: e.last_published_at.clone(),
            created_at: e.created_at.clone(),
            updated_at: e.updated_at.clone(),
        },
        logo: snapshot.logo.as_ref().map(StoredMediaAsset::from),
        cover: snapshot.cover.as_ref().map(StoredMediaAsset::from),
        place: snapshot.place.clone(),
        categories: snapshot
            .categories
            .iter()
            .map(|sc| StoredCategory {
                id: sc.category.id.clone(),
                establishment_id: sc.category.establishment_id.clone(),
                name: sc.category.name.clone(),
                name_en: sc.category.name_en.clone(),
                name_es: sc.category.name_es.clone(),
                description: sc.category.description.clone(),
                description_en: sc.category.description_en.clone(),
                description_es: sc.category.description_es.clone(),
                position: sc.category.position,
                is_visible: sc.category.is_visible,
                created_at: sc.category.created_at.clone(),
                updated_at: sc.category.updated_at.clone(),
                products: sc
                    .products
                    .iter()
                    .map(|sp| StoredProduct {
                        id: sp.product.id.clone(),
                        establishment_id: sp.product.establishment_id.clone(),
                        category_id: sp.product.category_id.clone(),
                        name: sp.product.name.clone(),
                        name_en: sp.product.name_en.clone(),
                        name_es: sp.product.name_es.clone(),
                        description: sp.product.description.clone(),
                        description_en: sp.product.description_en.clone(),
                        description_es: sp.product.description_es.clone(),
                        price_centavos: sp.product.price_centavos,
                        image_asset_id: sp.product.image_asset_id.clone(),
                        position: sp.product.position,
                        is_available: sp.product.is_available,
                        is_visible: sp.product.is_visible,
                        created_at: sp.product.created_at.clone(),
                        updated_at: sp.product.updated_at.clone(),
                        image: sp.image.as_ref().map(StoredMediaAsset::from),
                        catalog_options: StoredCatalogOptions {
                            variations: sp.catalog_options.variations.clone(),
                            addon_groups: sp.catalog_options.addon_groups.clone(),
                            half_and_half: sp.catalog_options.half_and_half,
                        },
                    })
                    .collect(),
            })
            .collect(),
    };
    serde_json::to_string(&payload)
        .map_err(|err| AppError::Internal(format!("encode menu snapshot: {err}")))
}

pub(crate) fn decode_snapshot(payload_json: &str) -> AppResult<MenuSnapshot> {
    let payload: StoredMenuPayload = serde_json::from_str(payload_json)
        .map_err(|err| AppError::Internal(format!("decode menu snapshot: {err}")))?;
    let e = payload.establishment;
    Ok(MenuSnapshot {
        establishment: Establishment {
            id: e.id,
            slug: e.slug,
            name: e.name,
            description: e.description,
            description_en: e.description_en,
            description_es: e.description_es,
            accent_color: e.accent_color,
            logo_asset_id: e.logo_asset_id,
            google_maps_url: e.google_maps_url,
            google_review_url: e.google_review_url,
            is_published: e.is_published,
            published_version: e.published_version,
            has_unpublished_changes: e.has_unpublished_changes,
            last_published_at: e.last_published_at,
            created_at: e.created_at,
            updated_at: e.updated_at,
        },
        logo: payload.logo.map(Into::into),
        cover: payload.cover.map(Into::into),
        place: payload.place,
        categories: payload
            .categories
            .into_iter()
            .map(|sc| SnapshotCategory {
                category: Category {
                    id: sc.id,
                    establishment_id: sc.establishment_id,
                    name: sc.name,
                    name_en: sc.name_en,
                    name_es: sc.name_es,
                    description: sc.description,
                    description_en: sc.description_en,
                    description_es: sc.description_es,
                    position: sc.position,
                    is_visible: sc.is_visible,
                    created_at: sc.created_at,
                    updated_at: sc.updated_at,
                },
                products: sc
                    .products
                    .into_iter()
                    .map(|sp| SnapshotProduct {
                        product: Product {
                            id: sp.id,
                            establishment_id: sp.establishment_id,
                            category_id: sp.category_id,
                            name: sp.name,
                            name_en: sp.name_en,
                            name_es: sp.name_es,
                            description: sp.description,
                            description_en: sp.description_en,
                            description_es: sp.description_es,
                            price_centavos: sp.price_centavos,
                            image_asset_id: sp.image_asset_id,
                            position: sp.position,
                            is_available: sp.is_available,
                            is_visible: sp.is_visible,
                            created_at: sp.created_at,
                            updated_at: sp.updated_at,
                        },
                        image: sp.image.map(Into::into),
                        choices: Vec::new(),
                        catalog_options: ProductCatalogOptions {
                            variations: sp.catalog_options.variations,
                            addon_groups: sp.catalog_options.addon_groups,
                            half_and_half: sp.catalog_options.half_and_half,
                        },
                    })
                    .collect(),
            })
            .collect(),
    })
}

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
