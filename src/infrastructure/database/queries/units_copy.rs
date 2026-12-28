//! Menu copy across owned units inside one `BEGIN IMMEDIATE` transaction (ADR-019).

use std::collections::HashMap;

use sqlx::{Row, SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::audit;
use super::units_copy_guard::{claim_copy_key, ensure_copy_fits};
use crate::domain::audit::{Actor, AuditAction, AuditScope, NewAuditEntry};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub struct MenuCopy<'a> {
    pub source_est_id: &'a str,
    pub target_est_id: &'a str,
    pub account_id: &'a str,
    /// One-time key of the submitted form.
    pub idempotency_key: &'a str,
    pub now: &'a str,
    /// Keys older than this are forgotten.
    pub keys_expired_before: &'a str,
}

/// Copies categories, products (without media assets), variations, add-on groups, add-on options,
/// and product-group links from the source into the target.
/// Requires `account_id` to hold `owner` membership on BOTH establishments.
/// Returns `false` without copying when the same form was already submitted.
pub async fn copy_menu_between_units(pool: &SqlitePool, copy: MenuCopy<'_>) -> AppResult<bool> {
    let MenuCopy {
        source_est_id,
        target_est_id,
        account_id,
        now,
        ..
    } = copy;
    if source_est_id == target_est_id {
        return Err(AppError::Validation("units.error.same_unit"));
    }
    let mut tx = begin_immediate(pool).await?;
    for est_id in [source_est_id, target_est_id] {
        let is_owner: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM establishment_members
             WHERE account_id = ? AND establishment_id = ? AND member_role = 'owner')",
        )
        .bind(account_id)
        .bind(est_id)
        .fetch_one(&mut *tx)
        .await?;
        if !is_owner {
            return Err(AppError::Forbidden("error.permission_denied"));
        }
    }

    if !claim_copy_key(
        &mut tx,
        account_id,
        copy.idempotency_key,
        source_est_id,
        target_est_id,
        now,
        copy.keys_expired_before,
    )
    .await?
    {
        return Ok(false);
    }
    ensure_copy_fits(&mut tx, source_est_id, target_est_id).await?;

    let cat_map = copy_categories(&mut tx, source_est_id, target_est_id, now).await?;
    let prod_map = copy_products(&mut tx, source_est_id, target_est_id, &cat_map, now).await?;
    copy_half_and_half(&mut tx, source_est_id, target_est_id, &prod_map).await?;
    copy_variations(&mut tx, source_est_id, target_est_id, &prod_map).await?;
    let group_map = copy_addon_groups(&mut tx, source_est_id, target_est_id).await?;
    copy_addon_options(&mut tx, source_est_id, target_est_id, &group_map).await?;
    copy_product_group_links(&mut tx, source_est_id, target_est_id, &prod_map, &group_map).await?;

    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(target_est_id)
    .execute(&mut *tx)
    .await?;

    if !prod_map.is_empty() {
        audit::append_in(
            &mut tx,
            AuditScope::with_actor(target_est_id, Actor::member(account_id)),
            NewAuditEntry::new(AuditAction::ProductCreated)
                .quantity(prod_map.len() as i64)
                .details(serde_json::json!({ "source": "unit_copy" })),
        )
        .await?;
    }

    tx.commit().await?;
    Ok(true)
}

async fn copy_categories(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
    now: &str,
) -> AppResult<HashMap<String, String>> {
    let base_pos: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) FROM categories WHERE establishment_id = ?",
    )
    .bind(target)
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query(
        "SELECT id, name, name_en, name_es, description, description_en, description_es,
                position, is_visible
         FROM categories WHERE establishment_id = ? ORDER BY position ASC, id ASC",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for (idx, r) in rows.iter().enumerate() {
        let old_id: String = r.get("id");
        let new_id = Uuid::now_v7().to_string();
        let next_pos = base_pos + (idx as i64) + 1;
        sqlx::query(
            "INSERT INTO categories (
                id, establishment_id, name, name_en, name_es,
                description, description_en, description_es,
                position, is_visible, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id)
        .bind(target)
        .bind(r.get::<String, _>("name"))
        .bind(r.get::<String, _>("name_en"))
        .bind(r.get::<String, _>("name_es"))
        .bind(r.get::<String, _>("description"))
        .bind(r.get::<String, _>("description_en"))
        .bind(r.get::<String, _>("description_es"))
        .bind(next_pos)
        .bind(r.get::<i64, _>("is_visible"))
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        map.insert(old_id, new_id);
    }
    Ok(map)
}

async fn copy_products(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
    cat_map: &HashMap<String, String>,
    now: &str,
) -> AppResult<HashMap<String, String>> {
    let rows = sqlx::query(
        "SELECT id, category_id, name, name_en, name_es, description, description_en,
                description_es, price_centavos, position, is_available, is_visible
         FROM products WHERE establishment_id = ?
         ORDER BY category_id ASC, position ASC, id ASC",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for r in rows {
        let old_id: String = r.get("id");
        let old_cat: String = r.get("category_id");
        let Some(new_cat) = cat_map.get(&old_cat) else {
            continue;
        };
        let new_id = Uuid::now_v7().to_string();
        // image_asset_id is intentionally NULL so units never share media files or rows.
        sqlx::query(
            "INSERT INTO products (
                id, establishment_id, category_id, name, name_en, name_es,
                description, description_en, description_es, price_centavos,
                image_asset_id, position, is_available, is_visible, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id)
        .bind(target)
        .bind(new_cat)
        .bind(r.get::<String, _>("name"))
        .bind(r.get::<String, _>("name_en"))
        .bind(r.get::<String, _>("name_es"))
        .bind(r.get::<String, _>("description"))
        .bind(r.get::<String, _>("description_en"))
        .bind(r.get::<String, _>("description_es"))
        .bind(r.get::<i64, _>("price_centavos"))
        .bind(r.get::<i64, _>("position"))
        .bind(r.get::<i64, _>("is_available"))
        .bind(r.get::<i64, _>("is_visible"))
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        map.insert(old_id, new_id);
    }
    Ok(map)
}

async fn copy_half_and_half(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
    prod_map: &HashMap<String, String>,
) -> AppResult<()> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT product_id FROM product_half_and_half WHERE establishment_id = ?",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;
    for old_prod in rows {
        let Some(new_prod) = prod_map.get(&old_prod) else {
            continue;
        };
        sqlx::query(
            "INSERT INTO product_half_and_half (establishment_id, product_id)
             VALUES (?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(target)
        .bind(new_prod)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn copy_variations(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
    prod_map: &HashMap<String, String>,
) -> AppResult<()> {
    let rows = sqlx::query(
        "SELECT product_id, name, name_en, name_es, price_centavos, position, is_available
         FROM product_variations WHERE establishment_id = ?
         ORDER BY product_id ASC, position ASC, id ASC",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;

    for r in rows {
        let old_prod: String = r.get("product_id");
        let Some(new_prod) = prod_map.get(&old_prod) else {
            continue;
        };
        sqlx::query(
            "INSERT INTO product_variations (
                id, establishment_id, product_id, name, name_en, name_es,
                price_centavos, position, is_available
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(target)
        .bind(new_prod)
        .bind(r.get::<String, _>("name"))
        .bind(r.get::<String, _>("name_en"))
        .bind(r.get::<String, _>("name_es"))
        .bind(r.get::<i64, _>("price_centavos"))
        .bind(r.get::<i64, _>("position"))
        .bind(r.get::<i64, _>("is_available"))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn copy_addon_groups(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
) -> AppResult<HashMap<String, String>> {
    let base_pos: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) FROM addon_groups WHERE establishment_id = ?",
    )
    .bind(target)
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query(
        "SELECT id, name, name_en, name_es, min_select, max_select, position
         FROM addon_groups WHERE establishment_id = ?
         ORDER BY position ASC, id ASC",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for (idx, r) in rows.iter().enumerate() {
        let old_id: String = r.get("id");
        let new_id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO addon_groups (
                id, establishment_id, name, name_en, name_es, min_select, max_select, position
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id)
        .bind(target)
        .bind(r.get::<String, _>("name"))
        .bind(r.get::<String, _>("name_en"))
        .bind(r.get::<String, _>("name_es"))
        .bind(r.get::<i64, _>("min_select"))
        .bind(r.get::<i64, _>("max_select"))
        .bind(base_pos + (idx as i64) + 1)
        .execute(&mut *tx)
        .await?;
        map.insert(old_id, new_id);
    }
    Ok(map)
}

async fn copy_addon_options(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
    group_map: &HashMap<String, String>,
) -> AppResult<()> {
    let rows = sqlx::query(
        "SELECT group_id, name, name_en, name_es, price_centavos, position, max_quantity, is_available
         FROM addon_options WHERE establishment_id = ?
         ORDER BY group_id ASC, position ASC, id ASC",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;

    for r in rows {
        let old_group: String = r.get("group_id");
        let Some(new_group) = group_map.get(&old_group) else {
            continue;
        };
        sqlx::query(
            "INSERT INTO addon_options (
                id, establishment_id, group_id, name, name_en, name_es,
                price_centavos, position, max_quantity, is_available
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(target)
        .bind(new_group)
        .bind(r.get::<String, _>("name"))
        .bind(r.get::<String, _>("name_en"))
        .bind(r.get::<String, _>("name_es"))
        .bind(r.get::<i64, _>("price_centavos"))
        .bind(r.get::<i64, _>("position"))
        .bind(r.get::<i64, _>("max_quantity"))
        .bind(r.get::<i64, _>("is_available"))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn copy_product_group_links(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
    prod_map: &HashMap<String, String>,
    group_map: &HashMap<String, String>,
) -> AppResult<()> {
    let rows = sqlx::query(
        "SELECT product_id, group_id, position
         FROM product_addon_groups WHERE establishment_id = ?
         ORDER BY product_id ASC, position ASC, group_id ASC",
    )
    .bind(source)
    .fetch_all(&mut *tx)
    .await?;

    for r in rows {
        let old_prod: String = r.get("product_id");
        let old_group: String = r.get("group_id");
        let (Some(new_prod), Some(new_group)) =
            (prod_map.get(&old_prod), group_map.get(&old_group))
        else {
            continue;
        };
        sqlx::query(
            "INSERT INTO product_addon_groups (establishment_id, product_id, group_id, position)
             VALUES (?, ?, ?, ?)",
        )
        .bind(target)
        .bind(new_prod)
        .bind(new_group)
        .bind(r.get::<i64, _>("position"))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}
