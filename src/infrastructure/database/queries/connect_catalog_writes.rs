//! Transactional tenant-scoped draft catalog writes for QR Connect `/api/v1/catalog/*`.

use sqlx::SqliteConnection;

use super::audit;
use super::categories::insert_category_in;
use super::connect_reads::{ApiCategory, ApiProduct, ApiVariation};
use super::establishments::mark_menu_draft_changed;
use super::mappers::{row_to_category, row_to_media, row_to_product};
use super::products::insert_product_in;
use crate::domain::audit::{Actor, AuditAction, AuditScope, NewAuditEntry};
use crate::domain::category::Category;
use crate::domain::product::Product;
use crate::domain::publication::MediaAsset;
use crate::error::{AppError, AppResult};

#[derive(Debug, Default)]
pub struct ProductPatchData<'a> {
    pub category_id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub name_en: Option<&'a str>,
    pub name_es: Option<&'a str>,
    pub description: Option<&'a str>,
    pub description_en: Option<&'a str>,
    pub description_es: Option<&'a str>,
    pub price_centavos: Option<i64>,
    pub is_available: Option<bool>,
}

#[derive(Debug, Default)]
pub struct CategoryPatchData<'a> {
    pub name: Option<&'a str>,
    pub name_en: Option<&'a str>,
    pub name_es: Option<&'a str>,
    pub description: Option<&'a str>,
    pub description_en: Option<&'a str>,
    pub description_es: Option<&'a str>,
    pub is_visible: Option<bool>,
}

pub async fn create_product_in(
    conn: &mut SqliteConnection,
    prod: &Product,
) -> AppResult<ApiProduct> {
    let cat_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM categories WHERE id = ? AND establishment_id = ?)",
    )
    .bind(&prod.category_id)
    .bind(&prod.establishment_id)
    .fetch_one(&mut *conn)
    .await?;
    if !cat_exists {
        return Err(AppError::NotFound("error.not_found"));
    }
    insert_product_in(&mut *conn, prod).await?;
    mark_menu_draft_changed(&mut *conn, &prod.establishment_id, &prod.updated_at).await?;
    audit::append_in(
        conn,
        AuditScope::with_actor(&prod.establishment_id, Actor::integration()),
        NewAuditEntry::new(AuditAction::ProductCreated).subject("product", &prod.id),
    )
    .await?;
    product_detail_in(conn, &prod.establishment_id, &prod.id)
        .await?
        .ok_or_else(|| AppError::Internal("inserted product missing".into()))
}

/// Updates specified product fields without marking the draft or re-reading details, and returns
/// the price and availability before and after, for the history row that the caller writes.
/// Returns `Ok(None)` when the product does not exist in `est_id`, and `Err(NotFound)` when
/// a new `category_id` does not exist in `est_id`.
pub(super) async fn update_product_fields_in<'a>(
    conn: &mut SqliteConnection,
    est_id: &str,
    prod_id: &'a str,
    patch: ProductPatchData<'_>,
    now: &str,
) -> AppResult<Option<audit::ProductDiff<'a>>> {
    let existing = sqlx::query("SELECT * FROM products WHERE id = ? AND establishment_id = ?")
        .bind(prod_id)
        .bind(est_id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|row| row_to_product(&row));
    let Some(existing) = existing else {
        return Ok(None);
    };

    let category_id = patch.category_id.unwrap_or(&existing.category_id);
    if patch.category_id.is_some() {
        let cat_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM categories WHERE id = ? AND establishment_id = ?)",
        )
        .bind(category_id)
        .bind(est_id)
        .fetch_one(&mut *conn)
        .await?;
        if !cat_exists {
            return Err(AppError::NotFound("error.not_found"));
        }
    }

    let new_price = patch.price_centavos.unwrap_or(existing.price_centavos);
    let new_available = patch.is_available.unwrap_or(existing.is_available);
    sqlx::query(
        "UPDATE products
         SET category_id = ?, name = ?, name_en = ?, name_es = ?,
             description = ?, description_en = ?, description_es = ?,
             price_centavos = ?, is_available = ?, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(category_id)
    .bind(patch.name.unwrap_or(&existing.name))
    .bind(patch.name_en.unwrap_or(&existing.name_en))
    .bind(patch.name_es.unwrap_or(&existing.name_es))
    .bind(patch.description.unwrap_or(&existing.description))
    .bind(patch.description_en.unwrap_or(&existing.description_en))
    .bind(patch.description_es.unwrap_or(&existing.description_es))
    .bind(new_price)
    .bind(i64::from(new_available))
    .bind(now)
    .bind(prod_id)
    .bind(est_id)
    .execute(&mut *conn)
    .await?;
    Ok(Some(audit::ProductDiff {
        subject_kind: "product",
        subject_id: prod_id,
        old_price: existing.price_centavos,
        new_price,
        old_available: existing.is_available,
        new_available,
    }))
}

pub async fn patch_product_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    prod_id: &str,
    patch: ProductPatchData<'_>,
    now: &str,
) -> AppResult<Option<ApiProduct>> {
    let Some(diff) = update_product_fields_in(&mut *conn, est_id, prod_id, patch, now).await?
    else {
        return Ok(None);
    };

    mark_menu_draft_changed(&mut *conn, est_id, now).await?;
    audit::append_product_diff_in(
        conn,
        AuditScope::with_actor(est_id, Actor::integration()),
        diff,
    )
    .await?;
    product_detail_in(conn, est_id, prod_id).await
}

/// Deletes the product and its media asset row in `conn`. Disk file removal happens after commit.
/// Historical `order_items` store catalog IDs without a foreign key, so they stay untouched.
pub async fn delete_product_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    prod_id: &str,
    now: &str,
) -> AppResult<Option<Option<MediaAsset>>> {
    let existing = sqlx::query("SELECT * FROM products WHERE id = ? AND establishment_id = ?")
        .bind(prod_id)
        .bind(est_id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|row| row_to_product(&row));
    let Some(existing) = existing else {
        return Ok(None);
    };

    let orphaned = match existing.image_asset_id.as_deref() {
        Some(asset_id) => {
            sqlx::query("SELECT * FROM media_assets WHERE id = ? AND establishment_id = ?")
                .bind(asset_id)
                .bind(est_id)
                .fetch_optional(&mut *conn)
                .await?
                .map(|row| row_to_media(&row))
        }
        None => None,
    };

    let res = sqlx::query("DELETE FROM products WHERE id = ? AND establishment_id = ?")
        .bind(prod_id)
        .bind(est_id)
        .execute(&mut *conn)
        .await?;
    if res.rows_affected() == 0 {
        return Ok(None);
    }

    if let Some(asset) = &orphaned {
        sqlx::query("DELETE FROM media_assets WHERE id = ? AND establishment_id = ?")
            .bind(&asset.id)
            .bind(est_id)
            .execute(&mut *conn)
            .await?;
    }
    mark_menu_draft_changed(&mut *conn, est_id, now).await?;
    audit::append_in(
        conn,
        AuditScope::with_actor(est_id, Actor::integration()),
        NewAuditEntry::new(AuditAction::ProductRemoved)
            .subject("product", prod_id)
            .removed_name(&existing.name),
    )
    .await?;
    Ok(Some(orphaned))
}

pub async fn create_category_in(
    conn: &mut SqliteConnection,
    cat: &Category,
) -> AppResult<ApiCategory> {
    insert_category_in(&mut *conn, cat).await?;
    mark_menu_draft_changed(&mut *conn, &cat.establishment_id, &cat.updated_at).await?;
    audit::append_in(
        conn,
        AuditScope::with_actor(&cat.establishment_id, Actor::integration()),
        NewAuditEntry::new(AuditAction::CategoryCreated).subject("category", &cat.id),
    )
    .await?;
    category_detail_in(conn, &cat.establishment_id, &cat.id)
        .await?
        .ok_or_else(|| AppError::Internal("inserted category missing".into()))
}

pub async fn patch_category_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    cat_id: &str,
    patch: CategoryPatchData<'_>,
    now: &str,
) -> AppResult<Option<ApiCategory>> {
    let existing = sqlx::query("SELECT * FROM categories WHERE id = ? AND establishment_id = ?")
        .bind(cat_id)
        .bind(est_id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|row| row_to_category(&row));
    let Some(existing) = existing else {
        return Ok(None);
    };

    sqlx::query(
        "UPDATE categories
         SET name = ?, name_en = ?, name_es = ?,
             description = ?, description_en = ?, description_es = ?,
             is_visible = ?, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(patch.name.unwrap_or(&existing.name))
    .bind(patch.name_en.unwrap_or(&existing.name_en))
    .bind(patch.name_es.unwrap_or(&existing.name_es))
    .bind(patch.description.unwrap_or(&existing.description))
    .bind(patch.description_en.unwrap_or(&existing.description_en))
    .bind(patch.description_es.unwrap_or(&existing.description_es))
    .bind(i64::from(patch.is_visible.unwrap_or(existing.is_visible)))
    .bind(now)
    .bind(cat_id)
    .bind(est_id)
    .execute(&mut *conn)
    .await?;

    mark_menu_draft_changed(&mut *conn, est_id, now).await?;
    category_detail_in(conn, est_id, cat_id).await
}

async fn category_detail_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    cat_id: &str,
) -> AppResult<Option<ApiCategory>> {
    Ok(sqlx::query_as(
        "SELECT id, name, name_en, name_es, description, description_en, description_es,
                position, is_visible != 0 AS is_visible, updated_at
         FROM categories
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(cat_id)
    .bind(est_id)
    .fetch_optional(conn)
    .await?)
}

async fn product_detail_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    prod_id: &str,
) -> AppResult<Option<ApiProduct>> {
    #[derive(sqlx::FromRow)]
    struct RawProduct {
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

    let raw: Option<RawProduct> = sqlx::query_as(
        "SELECT id, category_id, name, name_en, name_es, description, description_en,
                description_es, price_centavos, position,
                is_available != 0 AS is_available,
                is_visible != 0 AS is_visible, updated_at
         FROM products
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(prod_id)
    .bind(est_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(p) = raw else {
        return Ok(None);
    };
    let variations: Vec<ApiVariation> = sqlx::query_as(
        "SELECT id, product_id, name, name_en, name_es, price_centavos,
                position, is_available != 0 AS is_available
         FROM product_variations
         WHERE establishment_id = ? AND product_id = ?
         ORDER BY position ASC, id ASC",
    )
    .bind(est_id)
    .bind(prod_id)
    .fetch_all(&mut *conn)
    .await?;
    let addon_group_ids: Vec<String> = sqlx::query_scalar(
        "SELECT group_id
         FROM product_addon_groups
         WHERE establishment_id = ? AND product_id = ?
         ORDER BY position ASC, group_id ASC",
    )
    .bind(est_id)
    .bind(prod_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(ApiProduct {
        id: p.id,
        category_id: p.category_id,
        name: p.name,
        name_en: p.name_en,
        name_es: p.name_es,
        description: p.description,
        description_en: p.description_en,
        description_es: p.description_es,
        price_centavos: p.price_centavos,
        position: p.position,
        is_available: p.is_available,
        is_visible: p.is_visible,
        updated_at: p.updated_at,
        variations,
        addon_group_ids,
    }))
}
