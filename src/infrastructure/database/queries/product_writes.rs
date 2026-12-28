//! Writes of one product, each with its photo and its audit row in one transaction.

use sqlx::SqlitePool;

use super::audit;
use super::establishments::mark_menu_draft_changed;
use super::media::{delete_media_asset_in, insert_replacement_in, take_media_asset_in};
use super::products::{insert_product_in, write_product_availability_in};
use crate::domain::audit::{AuditAction, AuditScope, NewAuditEntry};
use crate::domain::product::Product;
use crate::domain::publication::MediaAsset;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

/// What a save does with the photo of the product.
#[derive(Debug, Clone, Copy)]
pub enum PhotoChange<'a> {
    Keep,
    Remove,
    Replace(&'a MediaAsset),
}

/// Inserts `prod`, and the photo that it points to, at the end of its category.
pub async fn insert_product_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod: &Product,
    photo: Option<&MediaAsset>,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    if let Some(photo) = photo {
        insert_replacement_in(&mut tx, photo, None).await?;
    }
    insert_product_in(&mut tx, prod).await?;
    mark_menu_draft_changed(&mut tx, &prod.establishment_id, &prod.updated_at).await?;
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::ProductCreated).subject("product", &prod.id),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Saves the texts, price, category and switches of `prod`. The photo that is replaced is the one
/// of this moment, not the one the form showed. Returns the photo that lost its place: remove its
/// files.
pub async fn update_product_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod: &Product,
    photo: PhotoChange<'_>,
) -> AppResult<Option<MediaAsset>> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let category: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM categories WHERE id = ? AND establishment_id = ?")
            .bind(&prod.category_id)
            .bind(est_id)
            .fetch_optional(&mut *tx)
            .await?;
    if category.is_none() {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    let current: Option<(i64, bool, Option<String>)> = sqlx::query_as(
        "SELECT price_centavos, is_available, image_asset_id
         FROM products WHERE id = ? AND establishment_id = ?",
    )
    .bind(&prod.id)
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((old_price, old_available, old_photo_id)) = current else {
        return Err(AppError::NotFound("error.not_found"));
    };

    let (photo_id, replaced) = match photo {
        PhotoChange::Keep => (old_photo_id, None),
        PhotoChange::Remove => (
            None,
            take_media_asset_in(&mut tx, est_id, old_photo_id.as_deref()).await?,
        ),
        PhotoChange::Replace(new) => (
            Some(new.id.clone()),
            insert_replacement_in(&mut tx, new, old_photo_id.as_deref()).await?,
        ),
    };
    sqlx::query(
        "UPDATE products
         SET category_id = ?, name = ?, name_en = ?, name_es = ?,
             description = ?, description_en = ?, description_es = ?,
             price_centavos = ?, image_asset_id = ?,
             is_available = ?, is_visible = ?, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(&prod.category_id)
    .bind(&prod.name)
    .bind(&prod.name_en)
    .bind(&prod.name_es)
    .bind(&prod.description)
    .bind(&prod.description_en)
    .bind(&prod.description_es)
    .bind(prod.price_centavos)
    .bind(photo_id)
    .bind(prod.is_available)
    .bind(prod.is_visible)
    .bind(&prod.updated_at)
    .bind(&prod.id)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;
    if let Some(old) = &replaced {
        delete_media_asset_in(&mut tx, est_id, &old.id).await?;
    }

    mark_menu_draft_changed(&mut tx, est_id, &prod.updated_at).await?;
    audit::append_product_diff_in(
        &mut tx,
        scope,
        audit::ProductDiff {
            subject_kind: "product",
            subject_id: &prod.id,
            old_price,
            new_price: prod.price_centavos,
            old_available,
            new_available: prod.is_available,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(replaced)
}

pub async fn toggle_product_availability_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod_id: &str,
    now: &str,
) -> AppResult<Option<bool>> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT is_available FROM products WHERE id = ? AND establishment_id = ?",
    )
    .bind(prod_id)
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(curr) = current else {
        return Ok(None);
    };
    let next = i64::from(curr == 0);
    write_product_availability_in(&mut tx, est_id, prod_id, next, now).await?;
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::ProductAvailability)
            .subject("product", prod_id)
            .details(serde_json::json!({ "available": next == 1 })),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(next == 1))
}

/// Deletes a product and the row of its photo, which is returned: remove its files.
pub async fn delete_product_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod_id: &str,
    now: &str,
) -> AppResult<Option<MediaAsset>> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let current: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT name, image_asset_id FROM products WHERE id = ? AND establishment_id = ?",
    )
    .bind(prod_id)
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((name, photo_id)) = current else {
        return Err(AppError::NotFound("error.not_found"));
    };
    sqlx::query("DELETE FROM products WHERE id = ? AND establishment_id = ?")
        .bind(prod_id)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
    let photo = take_media_asset_in(&mut tx, est_id, photo_id.as_deref()).await?;
    mark_menu_draft_changed(&mut tx, est_id, now).await?;
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::ProductRemoved)
            .subject("product", prod_id)
            .removed_name(&name),
    )
    .await?;
    tx.commit().await?;
    Ok(photo)
}
