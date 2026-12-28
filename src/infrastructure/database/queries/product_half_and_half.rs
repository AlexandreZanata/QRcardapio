//! SQLite queries for per-product half-and-half flags and establishment pricing rule.

use std::collections::HashSet;

use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool};

use crate::domain::commerce::half_and_half::HalfAndHalfPricingRule;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub async fn is_enabled<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    product_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM product_half_and_half
            WHERE establishment_id = ? AND product_id = ?
        )",
    )
    .bind(est_id)
    .bind(product_id)
    .fetch_one(executor)
    .await?)
}

pub(super) async fn list_ids_in(
    conn: &mut SqliteConnection,
    est_id: &str,
) -> AppResult<HashSet<String>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT product_id FROM product_half_and_half WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().collect())
}

pub async fn set_enabled(
    pool: &SqlitePool,
    est_id: &str,
    product_id: &str,
    enabled: bool,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM products WHERE establishment_id = ? AND id = ?)",
    )
    .bind(est_id)
    .bind(product_id)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Err(AppError::NotFound("error.not_found"));
    }
    let affected = if enabled {
        sqlx::query(
            "INSERT INTO product_half_and_half (establishment_id, product_id)
             VALUES (?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(est_id)
        .bind(product_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    } else {
        sqlx::query(
            "DELETE FROM product_half_and_half WHERE establishment_id = ? AND product_id = ?",
        )
        .bind(est_id)
        .bind(product_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    };
    if affected != 0 {
        sqlx::query(
            "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
        )
        .bind(now)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE storefronts SET has_unpublished_changes = 1, updated_at = ? WHERE establishment_id = ?",
        )
        .bind(now)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn get_pricing_rule<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<HalfAndHalfPricingRule> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT pricing_rule FROM half_and_half_settings WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(executor)
    .await?;
    match raw {
        None => Ok(HalfAndHalfPricingRule::default()),
        Some(value) => HalfAndHalfPricingRule::parse(&value)
            .ok_or_else(|| AppError::Internal("invalid half_and_half pricing_rule".into())),
    }
}

pub async fn set_pricing_rule_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    rule: HalfAndHalfPricingRule,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO half_and_half_settings (establishment_id, pricing_rule, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
            pricing_rule = excluded.pricing_rule,
            updated_at = excluded.updated_at",
    )
    .bind(est_id)
    .bind(rule.as_str())
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// Updates the pricing rule and marks establishment and storefront unpublished when changed.
pub async fn set_pricing_rule_and_mark_dirty(
    pool: &SqlitePool,
    est_id: &str,
    rule: HalfAndHalfPricingRule,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let current = get_pricing_rule(&mut *tx, est_id).await?;
    if current != rule {
        set_pricing_rule_in(&mut tx, est_id, rule, now).await?;
        sqlx::query(
            "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
        )
        .bind(now)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE storefronts SET has_unpublished_changes = 1, updated_at = ? WHERE establishment_id = ?",
        )
        .bind(now)
        .bind(est_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
