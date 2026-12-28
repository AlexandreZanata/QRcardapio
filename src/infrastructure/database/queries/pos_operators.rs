//! Persistence for POS operators bound 1:1 to establishment members.

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosOperator {
    pub id: String,
    pub establishment_id: String,
    pub account_id: String,
    pub display_code: String,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PosOperatorView {
    pub id: String,
    pub account_id: String,
    pub email: String,
    pub member_role: String,
    pub display_code: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EligibleMember {
    pub account_id: String,
    pub email: String,
    pub member_role: String,
}

pub async fn get_by_id<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
) -> AppResult<Option<PosOperator>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, account_id, display_code, is_active, created_at, updated_at
         FROM pos_operators WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}

pub async fn get_by_account<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<PosOperator>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, account_id, display_code, is_active, created_at, updated_at
         FROM pos_operators WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn current_role<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(
             (SELECT m.member_role FROM establishment_members m
              WHERE m.establishment_id = ?1 AND m.account_id = ?2 LIMIT 1),
             (SELECT r.member_role FROM establishment_member_roles r
              WHERE r.establishment_id = ?1 AND r.account_id = ?2 LIMIT 1)
         )",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_optional(executor)
    .await?
    .flatten())
}

/// Active operators of this establishment who have a PIN and a POS role.
/// Exposes only id and display code (never e-mail).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PinOperatorChoice {
    pub id: String,
    pub display_code: String,
}

pub async fn list_pin_operators<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PinOperatorChoice>> {
    Ok(sqlx::query_as(
        "SELECT o.id, o.display_code
         FROM pos_operators o
         JOIN pos_operator_pins p
             ON p.establishment_id = o.establishment_id AND p.operator_id = o.id
         WHERE o.establishment_id = ?1
           AND o.is_active = 1
           AND COALESCE(
               (SELECT m.member_role FROM establishment_members m
                WHERE m.establishment_id = o.establishment_id AND m.account_id = o.account_id LIMIT 1),
               (SELECT r.member_role FROM establishment_member_roles r
                WHERE r.establishment_id = o.establishment_id AND r.account_id = o.account_id LIMIT 1),
               ''
           ) IN ('owner', 'manager', 'cashier')
         ORDER BY o.display_code ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<PosOperatorView>> {
    Ok(sqlx::query_as(
        "SELECT o.id, o.account_id, a.email,
                COALESCE(
                    (SELECT m.member_role FROM establishment_members m
                     WHERE m.establishment_id = o.establishment_id AND m.account_id = o.account_id LIMIT 1),
                    (SELECT r.member_role FROM establishment_member_roles r
                     WHERE r.establishment_id = o.establishment_id AND r.account_id = o.account_id LIMIT 1),
                    ''
                ) AS member_role,
                o.display_code, o.is_active
         FROM pos_operators o
         JOIN accounts a ON a.id = o.account_id
         WHERE o.establishment_id = ?
         ORDER BY o.is_active DESC, o.display_code ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_eligible_members<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<EligibleMember>> {
    Ok(sqlx::query_as(
        "SELECT a.id AS account_id, a.email, roles.member_role
         FROM (
             SELECT establishment_id, account_id, member_role FROM establishment_members
             WHERE establishment_id = ?1 AND member_role IN ('owner', 'manager')
             UNION
             SELECT establishment_id, account_id, member_role FROM establishment_member_roles
             WHERE establishment_id = ?1 AND member_role IN ('owner', 'manager', 'cashier')
         ) roles
         JOIN accounts a ON a.id = roles.account_id
         ORDER BY a.email ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn member_has_pos_role<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM establishment_members
             WHERE establishment_id = ?1 AND account_id = ?2 AND member_role IN ('owner', 'manager')
             UNION ALL
             SELECT 1 FROM establishment_member_roles
             WHERE establishment_id = ?1 AND account_id = ?2 AND member_role IN ('owner', 'manager', 'cashier')
         )",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_one(executor)
    .await?)
}

pub async fn member_approver_role<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    email: &str,
) -> AppResult<Option<(String, String, String)>> {
    // Returns (account_id, password_hash, role) for an owner/manager of THIS establishment.
    Ok(sqlx::query_as(
        "SELECT a.id, a.password_hash, roles.member_role
         FROM accounts a
         JOIN (
             SELECT establishment_id, account_id, member_role, 0 AS prio FROM establishment_members
             WHERE establishment_id = ?1 AND member_role IN ('owner', 'manager')
             UNION ALL
             SELECT establishment_id, account_id, member_role, 1 AS prio FROM establishment_member_roles
             WHERE establishment_id = ?1 AND member_role IN ('owner', 'manager')
         ) roles ON roles.account_id = a.id
         WHERE a.email = ?2
         ORDER BY roles.prio ASC
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(email)
    .fetch_optional(executor)
    .await?)
}

pub async fn upsert_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    establishment_id: &str,
    account_id: &str,
    display_code: &str,
    now: &str,
) -> AppResult<PosOperator> {
    Ok(sqlx::query_as(
        "INSERT INTO pos_operators (id, establishment_id, account_id, display_code, is_active, created_at, updated_at)
         VALUES (?, ?, ?, ?, 1, ?, ?)
         ON CONFLICT (establishment_id, account_id) DO UPDATE SET
            display_code = excluded.display_code,
            is_active = 1,
            updated_at = excluded.updated_at
         RETURNING id, establishment_id, account_id, display_code, is_active, created_at, updated_at",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(account_id)
    .bind(display_code)
    .bind(now)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn toggle_active<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    id: &str,
    now: &str,
) -> AppResult<Option<bool>> {
    Ok(sqlx::query_scalar(
        "UPDATE pos_operators SET is_active = CASE WHEN is_active = 1 THEN 0 ELSE 1 END, updated_at = ?
         WHERE establishment_id = ? AND id = ?
         RETURNING is_active",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(id)
    .fetch_optional(executor)
    .await?)
}
