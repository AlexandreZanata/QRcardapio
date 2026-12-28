//! Live role of a team member, read inside the transaction that changes the team (ADR-022).

use sqlx::{Sqlite, SqliteExecutor, Transaction};

use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::team::can_manage_role;
use crate::error::{AppError, AppResult};

/// Returns the live role of an account in an establishment across both membership tables.
pub async fn member_role<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<MemberRole>> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT member_role FROM (
             SELECT member_role, 0 AS priority
             FROM establishment_members
             WHERE establishment_id = ?1 AND account_id = ?2
             UNION ALL
             SELECT member_role, 1 AS priority
             FROM establishment_member_roles
             WHERE establishment_id = ?1 AND account_id = ?2
         )
         ORDER BY priority ASC
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_optional(executor)
    .await?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let role = MemberRole::parse(&raw)
        .ok_or_else(|| AppError::Internal("invalid stored member_role".into()))?;
    Ok(Some(role))
}

pub(super) async fn find_member_role_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<(MemberRole, Option<String>)>> {
    let Some(role) = member_role(&mut **tx, establishment_id, account_id).await? else {
        return Ok(None);
    };
    let courier_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM fleet_couriers
         WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(Some((role, courier_id)))
}

pub(super) async fn require_actor_can_manage_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    actor_account_id: &str,
    target_role: MemberRole,
) -> AppResult<MemberRole> {
    let Some((live_role, _)) = find_member_role_in(tx, establishment_id, actor_account_id).await?
    else {
        return Err(AppError::Forbidden("error.permission_denied"));
    };
    if !Operation::MembersManage.permits(live_role) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    if !can_manage_role(live_role, target_role) {
        return Err(AppError::Forbidden("team.error.cannot_manage_role"));
    }
    Ok(live_role)
}
