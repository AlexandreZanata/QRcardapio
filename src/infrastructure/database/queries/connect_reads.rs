//! Tenant-scoped, PII-free establishment and catalog reads for QR Connect `/api/v1/*`.

use serde::Serialize;
use sqlx::SqlitePool;

use crate::error::AppResult;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiEstablishment {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub description_en: String,
    pub description_es: String,
    pub accent_color: String,
    pub is_published: bool,
    pub published_version: i64,
    pub last_published_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiCategory {
    pub id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub description: String,
    pub description_en: String,
    pub description_es: String,
    pub position: i64,
    pub is_visible: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RawApiProduct {
    id: String,
    category_id: String,
    name: String,
    name_en: String,
    name_es: String,
    description: String,
    description_en: String,
    description_es: String,
    price_centavos: i64,
    position: i64,
    is_available: bool,
    is_visible: bool,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiVariation {
    pub id: String,
    #[serde(skip_serializing)]
    pub product_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub price_centavos: i64,
    pub position: i64,
    pub is_available: bool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiAddonOption {
    pub id: String,
    #[serde(skip_serializing)]
    pub group_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub price_centavos: i64,
    pub position: i64,
    pub is_available: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RawApiAddonGroup {
    id: String,
    name: String,
    name_en: String,
    name_es: String,
    min_select: i64,
    max_select: i64,
    position: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiAddonGroup {
    pub id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub min_select: i64,
    pub max_select: i64,
    pub position: i64,
    pub options: Vec<ApiAddonOption>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiProduct {
    pub id: String,
    pub category_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub description: String,
    pub description_en: String,
    pub description_es: String,
    pub price_centavos: i64,
    pub position: i64,
    pub is_available: bool,
    pub is_visible: bool,
    pub updated_at: String,
    pub variations: Vec<ApiVariation>,
    pub addon_group_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiCatalogPage {
    pub establishment_id: String,
    pub published_version: i64,
    pub categories: Vec<ApiCategory>,
    pub products: Vec<ApiProduct>,
    pub addon_groups: Vec<ApiAddonGroup>,
    pub next_cursor: Option<String>,
}

pub async fn establishment_profile(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<Option<ApiEstablishment>> {
    Ok(sqlx::query_as(
        "SELECT id, slug, name, description, description_en, description_es,
                accent_color, is_published != 0 AS is_published,
                published_version, last_published_at, updated_at
         FROM establishments
         WHERE id = ?",
    )
    .bind(est_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn catalog_page(
    pool: &SqlitePool,
    est_id: &str,
    cursor: Option<&str>,
    limit: i64,
) -> AppResult<Option<ApiCatalogPage>> {
    let published_version: Option<i64> =
        sqlx::query_scalar("SELECT published_version FROM establishments WHERE id = ?")
            .bind(est_id)
            .fetch_optional(pool)
            .await?;
    let Some(published_version) = published_version else {
        return Ok(None);
    };

    let categories: Vec<ApiCategory> = sqlx::query_as(
        "SELECT id, name, name_en, name_es, description, description_en, description_es,
                position, is_visible != 0 AS is_visible, updated_at
         FROM categories
         WHERE establishment_id = ?
         ORDER BY position ASC, id ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let fetch_limit = limit.saturating_add(1);
    let raw_products: Vec<RawApiProduct> = sqlx::query_as(
        "SELECT id, category_id, name, name_en, name_es, description, description_en,
                description_es, price_centavos, position,
                is_available != 0 AS is_available,
                is_visible != 0 AS is_visible, updated_at
         FROM products
         WHERE establishment_id = ? AND (? IS NULL OR id > ?)
         ORDER BY id ASC
         LIMIT ?",
    )
    .bind(est_id)
    .bind(cursor)
    .bind(cursor)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await?;

    let has_more = raw_products.len() as i64 > limit;
    let slice = if has_more {
        &raw_products[..limit as usize]
    } else {
        &raw_products[..]
    };
    let next_cursor = has_more
        .then(|| slice.last().map(|p| p.id.clone()))
        .flatten();

    let variations: Vec<ApiVariation> = sqlx::query_as(
        "SELECT id, product_id, name, name_en, name_es, price_centavos,
                position, is_available != 0 AS is_available
         FROM product_variations
         WHERE establishment_id = ?
         ORDER BY product_id ASC, position ASC, id ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT product_id, group_id
         FROM product_addon_groups
         WHERE establishment_id = ?
         ORDER BY product_id ASC, position ASC, group_id ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let raw_groups: Vec<RawApiAddonGroup> = sqlx::query_as(
        "SELECT id, name, name_en, name_es, min_select, max_select, position
         FROM addon_groups
         WHERE establishment_id = ?
         ORDER BY position ASC, id ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let options: Vec<ApiAddonOption> = sqlx::query_as(
        "SELECT id, group_id, name, name_en, name_es, price_centavos,
                position, is_available != 0 AS is_available
         FROM addon_options
         WHERE establishment_id = ?
         ORDER BY group_id ASC, position ASC, id ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let products = slice
        .iter()
        .map(|p| ApiProduct {
            id: p.id.clone(),
            category_id: p.category_id.clone(),
            name: p.name.clone(),
            name_en: p.name_en.clone(),
            name_es: p.name_es.clone(),
            description: p.description.clone(),
            description_en: p.description_en.clone(),
            description_es: p.description_es.clone(),
            price_centavos: p.price_centavos,
            position: p.position,
            is_available: p.is_available,
            is_visible: p.is_visible,
            updated_at: p.updated_at.clone(),
            variations: variations
                .iter()
                .filter(|v| v.product_id == p.id)
                .cloned()
                .collect(),
            addon_group_ids: links
                .iter()
                .filter(|(pid, _)| pid == &p.id)
                .map(|(_, gid)| gid.clone())
                .collect(),
        })
        .collect();

    let addon_groups = raw_groups
        .into_iter()
        .map(|g| ApiAddonGroup {
            options: options
                .iter()
                .filter(|o| o.group_id == g.id)
                .cloned()
                .collect(),
            id: g.id,
            name: g.name,
            name_en: g.name_en,
            name_es: g.name_es,
            min_select: g.min_select,
            max_select: g.max_select,
            position: g.position,
        })
        .collect();

    Ok(Some(ApiCatalogPage {
        establishment_id: est_id.to_owned(),
        published_version,
        categories,
        products,
        addon_groups,
        next_cursor,
    }))
}
