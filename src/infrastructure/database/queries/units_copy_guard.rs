//! Limits and one-time keys of the menu copy between units (ADR-019).

use sqlx::SqliteConnection;

use crate::error::{AppError, AppResult};

/// Upper bound of menu rows (categories, products, variations, add-ons and links) in the target
/// after a copy. It bounds how long one copy can hold the only SQLite write lock.
pub const MAX_MENU_ROWS_AFTER_COPY: i64 = 5_000;

/// Counts menu rows belonging to one establishment inside the caller's transaction.
pub(super) async fn count_menu_rows(
    tx: &mut SqliteConnection,
    establishment_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM categories WHERE establishment_id = ?1)
              + (SELECT COUNT(*) FROM products WHERE establishment_id = ?1)
              + (SELECT COUNT(*) FROM product_variations WHERE establishment_id = ?1)
              + (SELECT COUNT(*) FROM addon_groups WHERE establishment_id = ?1)
              + (SELECT COUNT(*) FROM addon_options WHERE establishment_id = ?1)
              + (SELECT COUNT(*) FROM product_addon_groups WHERE establishment_id = ?1)
              + (SELECT COUNT(*) FROM product_half_and_half WHERE establishment_id = ?1)",
    )
    .bind(establishment_id)
    .fetch_one(&mut *tx)
    .await?)
}

/// Counts source and target inside the copy transaction and refuses a copy above the limit.
pub(super) async fn ensure_copy_fits(
    tx: &mut SqliteConnection,
    source: &str,
    target: &str,
) -> AppResult<()> {
    let source_rows = count_menu_rows(tx, source).await?;
    let target_rows = if source == target {
        0
    } else {
        count_menu_rows(tx, target).await?
    };
    if source_rows.saturating_add(target_rows) > MAX_MENU_ROWS_AFTER_COPY {
        return Err(AppError::Validation("units.error.copy_too_large"));
    }
    Ok(())
}

/// Uses the key of a rendered form. Returns `false` when this same copy was already made with it.
pub(super) async fn claim_copy_key(
    tx: &mut SqliteConnection,
    account_id: &str,
    idempotency_key: &str,
    source: &str,
    target: &str,
    now: &str,
    expired_before: &str,
) -> AppResult<bool> {
    sqlx::query("DELETE FROM unit_menu_copies WHERE account_id = ? AND created_at < ?")
        .bind(account_id)
        .bind(expired_before)
        .execute(&mut *tx)
        .await?;
    let claimed = sqlx::query(
        "INSERT INTO unit_menu_copies (
            account_id, idempotency_key, source_establishment_id, target_establishment_id, created_at
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(account_id)
    .bind(idempotency_key)
    .bind(source)
    .bind(target)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    Ok(claimed.rows_affected() == 1)
}
