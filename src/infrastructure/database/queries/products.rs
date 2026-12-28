use sqlx::{Row, SqliteConnection, SqlitePool};

use super::audit;
use super::establishments::public_menu_state_in;
use super::mappers::row_to_product;
use crate::domain::audit::{AuditAction, AuditScope, NewAuditEntry};
use crate::domain::product::Product;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub async fn list_products_for_est(pool: &SqlitePool, est_id: &str) -> AppResult<Vec<Product>> {
    let rows = sqlx::query(
        "SELECT * FROM products
         WHERE establishment_id = ?
         ORDER BY category_id ASC, position ASC, id ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_product).collect())
}

pub async fn find_product_for_est(
    pool: &SqlitePool,
    est_id: &str,
    prod_id: &str,
) -> AppResult<Option<Product>> {
    let row = sqlx::query("SELECT * FROM products WHERE id = ? AND establishment_id = ?")
        .bind(prod_id)
        .bind(est_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| row_to_product(&r)))
}

pub async fn insert_product(pool: &SqlitePool, prod: &Product) -> AppResult<()> {
    insert_product_with_scope(pool, AuditScope::system(&prod.establishment_id), prod).await
}

pub async fn insert_product_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod: &Product,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    insert_product_in(&mut tx, prod).await?;
    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(&prod.updated_at)
    .bind(&prod.establishment_id)
    .execute(&mut *tx)
    .await?;
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::ProductCreated).subject("product", &prod.id),
    )
    .await?;

    tx.commit().await?;
    Ok(())
}

pub(super) async fn insert_product_in(
    conn: &mut SqliteConnection,
    prod: &Product,
) -> AppResult<()> {
    let cat_exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM categories WHERE id = ? AND establishment_id = ? LIMIT 1",
    )
    .bind(&prod.category_id)
    .bind(&prod.establishment_id)
    .fetch_optional(&mut *conn)
    .await?;

    if cat_exists.is_none() {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    let next_pos: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1
         FROM products WHERE establishment_id = ? AND category_id = ?",
    )
    .bind(&prod.establishment_id)
    .bind(&prod.category_id)
    .fetch_one(&mut *conn)
    .await?;

    sqlx::query(
        "INSERT INTO products (
            id, establishment_id, category_id, name, name_en, name_es,
            description, description_en, description_es, price_centavos,
            image_asset_id, position, is_available, is_visible, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&prod.id)
    .bind(&prod.establishment_id)
    .bind(&prod.category_id)
    .bind(&prod.name)
    .bind(&prod.name_en)
    .bind(&prod.name_es)
    .bind(&prod.description)
    .bind(&prod.description_en)
    .bind(&prod.description_es)
    .bind(prod.price_centavos)
    .bind(&prod.image_asset_id)
    .bind(next_pos)
    .bind(i64::from(prod.is_available))
    .bind(i64::from(prod.is_visible))
    .bind(&prod.created_at)
    .bind(&prod.updated_at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn update_product_for_est(
    pool: &SqlitePool,
    est_id: &str,
    prod_id: &str,
    category_id: &str,
    name: &str,
    name_en: &str,
    name_es: &str,
    description: &str,
    description_en: &str,
    description_es: &str,
    price_centavos: i64,
    image_asset_id: Option<&str>,
    is_available: bool,
    is_visible: bool,
    now: &str,
) -> AppResult<bool> {
    update_product_with_scope(
        pool,
        AuditScope::system(est_id),
        prod_id,
        category_id,
        name,
        name_en,
        name_es,
        description,
        description_en,
        description_es,
        price_centavos,
        image_asset_id,
        is_available,
        is_visible,
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn update_product_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod_id: &str,
    category_id: &str,
    name: &str,
    name_en: &str,
    name_es: &str,
    description: &str,
    description_en: &str,
    description_es: &str,
    price_centavos: i64,
    image_asset_id: Option<&str>,
    is_available: bool,
    is_visible: bool,
    now: &str,
) -> AppResult<bool> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;

    let cat_exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM categories WHERE id = ? AND establishment_id = ? LIMIT 1",
    )
    .bind(category_id)
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;

    if cat_exists.is_none() {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    let previous: Option<(i64, i64)> = sqlx::query_as(
        "SELECT price_centavos, is_available FROM products WHERE id = ? AND establishment_id = ?",
    )
    .bind(prod_id)
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((old_price, old_available)) = previous else {
        return Ok(false);
    };

    let res = sqlx::query(
        "UPDATE products
         SET category_id = ?, name = ?, name_en = ?, name_es = ?,
             description = ?, description_en = ?, description_es = ?,
             price_centavos = ?, image_asset_id = ?,
             is_available = ?, is_visible = ?, updated_at = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(category_id)
    .bind(name)
    .bind(name_en)
    .bind(name_es)
    .bind(description)
    .bind(description_en)
    .bind(description_es)
    .bind(price_centavos)
    .bind(image_asset_id)
    .bind(i64::from(is_available))
    .bind(i64::from(is_visible))
    .bind(now)
    .bind(prod_id)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    if res.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    audit::append_product_diff_in(
        &mut tx,
        scope,
        audit::ProductDiff {
            subject_kind: "product",
            subject_id: prod_id,
            old_price,
            new_price: price_centavos,
            old_available: old_available != 0,
            new_available: is_available,
        },
    )
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Result of setting a product's availability in the draft.
pub struct ProductAvailabilityOutcome {
    pub changed: bool,
    /// The public menu was up to date before this change, so it can be republished alone.
    pub was_clean_published: bool,
    pub post_draft_revision: i64,
}

async fn write_product_availability_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    est_id: &str,
    prod_id: &str,
    next: i64,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE products SET is_available = ?, updated_at = ? WHERE id = ? AND establishment_id = ?",
    )
    .bind(next)
    .bind(now)
    .bind(prod_id)
    .bind(est_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(est_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn toggle_product_availability_for_est(
    pool: &SqlitePool,
    est_id: &str,
    prod_id: &str,
    now: &str,
) -> AppResult<Option<bool>> {
    toggle_product_availability_with_scope(pool, AuditScope::system(est_id), prod_id, now).await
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

/// Sets a product's availability idempotently inside an existing write transaction.
/// Returns `Ok(None)` when the draft no longer has the product.
pub async fn set_product_availability_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    est_id: &str,
    prod_id: &str,
    desired: bool,
    now: &str,
) -> AppResult<Option<ProductAvailabilityOutcome>> {
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT is_available FROM products WHERE id = ? AND establishment_id = ?",
    )
    .bind(prod_id)
    .bind(est_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(current) = current else {
        return Ok(None);
    };
    let changed = (current == 1) != desired;
    let menu = public_menu_state_in(&mut *tx, est_id).await?;
    if changed {
        write_product_availability_in(tx, est_id, prod_id, i64::from(desired), now).await?;
    }
    let post_draft_revision: i64 =
        sqlx::query_scalar("SELECT revision FROM menu_draft_revisions WHERE establishment_id = ?")
            .bind(est_id)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(0);
    Ok(Some(ProductAvailabilityOutcome {
        changed,
        was_clean_published: changed && menu.is_published && !menu.has_unpublished_changes,
        post_draft_revision,
    }))
}

pub async fn delete_product_for_est(
    pool: &SqlitePool,
    est_id: &str,
    prod_id: &str,
    now: &str,
) -> AppResult<bool> {
    delete_product_with_scope(pool, AuditScope::system(est_id), prod_id, now).await
}

pub async fn delete_product_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    prod_id: &str,
    now: &str,
) -> AppResult<bool> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM products WHERE id = ? AND establishment_id = ?")
            .bind(prod_id)
            .bind(est_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(name) = name else {
        return Ok(false);
    };
    let res = sqlx::query("DELETE FROM products WHERE id = ? AND establishment_id = ?")
        .bind(prod_id)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::ProductRemoved)
            .subject("product", prod_id)
            .removed_name(&name),
    )
    .await?;

    tx.commit().await?;
    Ok(true)
}

pub async fn move_product_for_est(
    pool: &SqlitePool,
    est_id: &str,
    prod_id: &str,
    move_up: bool,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let cat_id: Option<String> = sqlx::query_scalar(
        "SELECT category_id FROM products WHERE id = ? AND establishment_id = ?",
    )
    .bind(prod_id)
    .bind(est_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(cat_id) = cat_id else {
        return Ok(false);
    };

    let rows = sqlx::query(
        "SELECT id, position FROM products
         WHERE establishment_id = ? AND category_id = ?
         ORDER BY position ASC, id ASC",
    )
    .bind(est_id)
    .bind(&cat_id)
    .fetch_all(&mut *tx)
    .await?;

    let items: Vec<(String, i64)> = rows
        .iter()
        .map(|r| (r.get::<String, _>("id"), r.get::<i64, _>("position")))
        .collect();

    let Some(idx) = items.iter().position(|(id, _)| id == prod_id) else {
        return Ok(false);
    };
    let swap_idx = if move_up {
        if idx == 0 {
            return Ok(true);
        }
        idx - 1
    } else {
        if idx + 1 >= items.len() {
            return Ok(true);
        }
        idx + 1
    };

    let (id_a, pos_a) = (&items[idx].0, items[idx].1);
    let (id_b, pos_b) = (&items[swap_idx].0, items[swap_idx].1);
    let (new_pos_a, new_pos_b) = if pos_a == pos_b {
        ((swap_idx as i64) + 1, (idx as i64) + 1)
    } else {
        (pos_b, pos_a)
    };

    sqlx::query(
        "UPDATE products SET position = ?, updated_at = ? WHERE id = ? AND establishment_id = ?",
    )
    .bind(new_pos_a)
    .bind(now)
    .bind(id_a)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE products SET position = ?, updated_at = ? WHERE id = ? AND establishment_id = ?",
    )
    .bind(new_pos_b)
    .bind(now)
    .bind(id_b)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(est_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}
