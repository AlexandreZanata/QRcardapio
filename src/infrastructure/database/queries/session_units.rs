//! Active unit of a signed-in session (ADR-019).
//!
//! Forms carry no tenant id, so every change of the active unit also rotates the session's CSRF
//! token: a page rendered for another unit can no longer submit anything.

use sqlx::{Row, SqliteConnection, SqlitePool};

use super::establishments::find_membership_for_account;
use super::mappers::row_to_establishment;
use crate::domain::establishment::Establishment;
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone)]
pub enum ActiveUnit {
    Member(Box<Establishment>, String),
    /// The account left the unit this session was working on.
    Lost,
    /// The account belongs to no establishment.
    None,
}

/// Resolves the active establishment of a session, validating membership on every call.
/// The first call of a session records the unit it resolved, so a later change is noticed.
pub async fn find_active_unit(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
    now: &str,
) -> AppResult<ActiveUnit> {
    if let Some((est, role)) = selected_membership(pool, session_id, account_id).await? {
        return Ok(ActiveUnit::Member(Box::new(est), role));
    }
    let Some((first, role)) = find_membership_for_account(pool, account_id).await? else {
        return Ok(ActiveUnit::None);
    };
    let recorded = sqlx::query(
        "INSERT INTO session_active_units (session_id, establishment_id, updated_at)
         SELECT id, ?2, ?3 FROM sessions WHERE id = ?1
         ON CONFLICT(session_id) DO NOTHING",
    )
    .bind(session_id)
    .bind(&first.id)
    .bind(now)
    .execute(pool)
    .await?;
    if recorded.rows_affected() == 1 {
        return Ok(ActiveUnit::Member(Box::new(first), role));
    }
    // A unit was already recorded: by a parallel request just now, or before access was lost.
    Ok(
        match selected_membership(pool, session_id, account_id).await? {
            Some((est, role)) => ActiveUnit::Member(Box::new(est), role),
            None => ActiveUnit::Lost,
        },
    )
}

async fn selected_membership(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
) -> AppResult<Option<(Establishment, String)>> {
    let row = sqlx::query(
        "SELECT e.*, m.member_role AS membership_role
         FROM session_active_units sau
         INNER JOIN establishments e ON e.id = sau.establishment_id
         INNER JOIN (
             SELECT establishment_id, member_role, 0 AS priority
             FROM establishment_members
             WHERE account_id = ?2
             UNION ALL
             SELECT establishment_id, member_role, 1 AS priority
             FROM establishment_member_roles
             WHERE account_id = ?2
         ) m ON m.establishment_id = e.id
         WHERE sau.session_id = ?1
         ORDER BY m.priority ASC
         LIMIT 1",
    )
    .bind(session_id)
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| (row_to_establishment(&row), row.get("membership_role"))))
}

/// Forgets a unit the account left. Does nothing when a parallel request already did it.
pub async fn forget_lost_unit(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
    new_csrf_token: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let removed = sqlx::query(
        "DELETE FROM session_active_units
         WHERE session_id = ?1
           AND establishment_id NOT IN (
               SELECT establishment_id FROM establishment_members WHERE account_id = ?2
               UNION
               SELECT establishment_id FROM establishment_member_roles WHERE account_id = ?2
           )",
    )
    .bind(session_id)
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() == 1 {
        rotate_csrf_token(&mut tx, session_id, new_csrf_token).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Switches the session's active unit after verifying membership in the same transaction.
/// Returns `Ok(None)` if the account is not a member of `establishment_id`.
pub async fn set_active_unit(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
    establishment_id: &str,
    new_csrf_token: &str,
    now: &str,
) -> AppResult<Option<String>> {
    let mut tx = begin_immediate(pool).await?;
    let role: Option<String> = sqlx::query_scalar(
        "SELECT member_role FROM (
             SELECT member_role, 0 AS priority
             FROM establishment_members
             WHERE account_id = ?1 AND establishment_id = ?2
             UNION ALL
             SELECT member_role, 1 AS priority
             FROM establishment_member_roles
             WHERE account_id = ?1 AND establishment_id = ?2
         )
         ORDER BY priority ASC
         LIMIT 1",
    )
    .bind(account_id)
    .bind(establishment_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(role) = role else {
        return Ok(None);
    };
    activate(&mut tx, session_id, establishment_id, new_csrf_token, now).await?;
    tx.commit().await?;
    Ok(Some(role))
}

/// Records the unit and rotates the CSRF token inside the caller's transaction.
pub(super) async fn activate(
    tx: &mut SqliteConnection,
    session_id: &str,
    establishment_id: &str,
    new_csrf_token: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO session_active_units (session_id, establishment_id, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT(session_id) DO UPDATE SET
             establishment_id = excluded.establishment_id,
             updated_at = excluded.updated_at",
    )
    .bind(session_id)
    .bind(establishment_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    rotate_csrf_token(tx, session_id, new_csrf_token).await
}

/// Moves the session to the establishment the account just created, unless it is already there.
///
/// A first sign-up has no other unit on any open page, so its token stays valid and a repeated
/// submit of the onboarding form is answered like the first one.
pub(super) async fn activate_created(
    tx: &mut SqliteConnection,
    session_id: &str,
    account_id: &str,
    establishment_id: &str,
    new_csrf_token: &str,
    now: &str,
) -> AppResult<()> {
    let elsewhere: bool = sqlx::query_scalar(
        "SELECT COALESCE(
             (SELECT establishment_id <> ?3 FROM session_active_units WHERE session_id = ?1),
             EXISTS (SELECT 1 FROM establishment_members
                     WHERE account_id = ?2 AND establishment_id <> ?3)
             OR EXISTS (SELECT 1 FROM establishment_member_roles
                        WHERE account_id = ?2 AND establishment_id <> ?3)
         )",
    )
    .bind(session_id)
    .bind(account_id)
    .bind(establishment_id)
    .fetch_one(&mut *tx)
    .await?;
    if elsewhere {
        activate(tx, session_id, establishment_id, new_csrf_token, now).await?;
    }
    Ok(())
}

async fn rotate_csrf_token(
    tx: &mut SqliteConnection,
    session_id: &str,
    new_csrf_token: &str,
) -> AppResult<()> {
    sqlx::query("UPDATE sessions SET csrf_token = ? WHERE id = ?")
        .bind(new_csrf_token)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
