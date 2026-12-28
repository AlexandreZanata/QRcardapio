//! Wrong PINs per signed-in account, operator and day (`pos_pin_daily_failures`).

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

pub async fn count<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    operator_id: &str,
    signed_in_account_id: &str,
    day: &str,
) -> AppResult<i64> {
    let failures: Option<i64> = sqlx::query_scalar(
        "SELECT failures FROM pos_pin_daily_failures
         WHERE establishment_id = ? AND operator_id = ? AND signed_in_account_id = ? AND day = ?",
    )
    .bind(establishment_id)
    .bind(operator_id)
    .bind(signed_in_account_id)
    .bind(day)
    .fetch_optional(executor)
    .await?;
    Ok(failures.unwrap_or(0))
}

/// Adds one wrong PIN, deletes the earlier days of the unit and returns the count of `day`.
pub async fn add_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
    signed_in_account_id: &str,
    day: &str,
) -> AppResult<i64> {
    sqlx::query("DELETE FROM pos_pin_daily_failures WHERE establishment_id = ? AND day < ?")
        .bind(establishment_id)
        .bind(day)
        .execute(&mut **tx)
        .await?;
    Ok(sqlx::query_scalar(
        "INSERT INTO pos_pin_daily_failures (
            establishment_id, operator_id, signed_in_account_id, day, failures
         ) VALUES (?, ?, ?, ?, 1)
         ON CONFLICT DO UPDATE SET failures = failures + 1
         RETURNING failures",
    )
    .bind(establishment_id)
    .bind(operator_id)
    .bind(signed_in_account_id)
    .bind(day)
    .fetch_one(&mut **tx)
    .await?)
}

/// A new PIN makes the wrong guesses at the previous one worthless.
pub async fn clear_operator_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    operator_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM pos_pin_daily_failures WHERE establishment_id = ? AND operator_id = ?",
    )
    .bind(establishment_id)
    .bind(operator_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
