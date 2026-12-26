//! SQLite queries for establishment team membership, role changes, and removal (ADR-022).
//!
//! Every write maintains the invariant that an account holds at most one row across
//! `establishment_members` and `establishment_member_roles` for a given establishment.

use std::collections::HashSet;

use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::domain_events;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::team::{InvitableRole, MemberChangeAction, can_manage_role};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TeamMemberRow {
    pub account_id: String,
    pub email: String,
    pub member_role: String,
    pub created_at: String,
    pub courier_id: Option<String>,
    pub courier_name: Option<String>,
}

/// Lists every member of `establishment_id`, preferring `establishment_members` on legacy ties.
pub async fn list_members(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<TeamMemberRow>> {
    let rows: Vec<TeamMemberRow> = sqlx::query_as(
        "SELECT m.account_id, a.email, m.member_role, m.created_at,
                c.id AS courier_id, c.display_name AS courier_name
         FROM (
             SELECT account_id, member_role, created_at, 0 AS priority
             FROM establishment_members
             WHERE establishment_id = ?1
             UNION ALL
             SELECT account_id, member_role, created_at, 1 AS priority
             FROM establishment_member_roles
             WHERE establishment_id = ?1
         ) m
         INNER JOIN accounts a ON a.id = m.account_id
         LEFT JOIN fleet_couriers c
           ON c.establishment_id = ?1 AND c.account_id = m.account_id
         ORDER BY m.priority ASC,
                  CASE m.member_role
                      WHEN 'owner' THEN 0
                      WHEN 'manager' THEN 1
                      WHEN 'cashier' THEN 2
                      WHEN 'waiter' THEN 3
                      WHEN 'kitchen_operator' THEN 4
                      ELSE 5
                  END ASC,
                  a.email ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?;

    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .filter(|row| seen.insert(row.account_id.clone()))
        .collect())
}

pub(super) async fn find_member_role_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<(MemberRole, Option<String>)>> {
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
    .fetch_optional(&mut **tx)
    .await?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let role = MemberRole::parse(&raw)
        .ok_or_else(|| AppError::Internal("invalid stored member_role".into()))?;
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

pub(super) async fn check_courier_linkable_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    courier_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT is_active, account_id FROM fleet_couriers
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(matches!(row, Some((1, None)))
        || matches!(row, Some((1, Some(ref owner))) if owner == account_id))
}

/// Writes the account's single role row across both membership tables and updates courier links.
/// Deleting from `establishment_members` keeps the QR Connect revocation trigger and MCP FK cascade active.
pub(super) async fn write_membership_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
    role: InvitableRole,
    courier_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    if role.is_manager() {
        sqlx::query(
            "DELETE FROM establishment_member_roles
             WHERE establishment_id = ? AND account_id = ?",
        )
        .bind(establishment_id)
        .bind(account_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
             VALUES (?, ?, 'manager', ?)
             ON CONFLICT(establishment_id, account_id) DO UPDATE SET member_role = 'manager'
             WHERE establishment_members.member_role <> 'owner'",
        )
        .bind(establishment_id)
        .bind(account_id)
        .bind(now)
        .execute(&mut **tx)
        .await?;
        unlink_couriers_in(tx, establishment_id, account_id, None, now).await?;
        return Ok(());
    }

    // Demoting a manager deletes from `establishment_members`, revoking Connect keys and MCP grants.
    sqlx::query(
        "DELETE FROM establishment_members
         WHERE establishment_id = ? AND account_id = ? AND member_role <> 'owner'",
    )
    .bind(establishment_id)
    .bind(account_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO establishment_member_roles (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(establishment_id, account_id) DO UPDATE SET member_role = excluded.member_role",
    )
    .bind(establishment_id)
    .bind(account_id)
    .bind(role.as_str())
    .bind(now)
    .execute(&mut **tx)
    .await?;

    if role == InvitableRole::Courier {
        let cid = courier_id.ok_or(AppError::Validation("team.error.courier_required"))?;
        unlink_couriers_in(tx, establishment_id, account_id, Some(cid), now).await?;
        let linked = sqlx::query(
            "UPDATE fleet_couriers
             SET account_id = ?1, updated_at = ?2
             WHERE establishment_id = ?3 AND id = ?4 AND is_active = 1
               AND (account_id IS NULL OR account_id = ?1)",
        )
        .bind(account_id)
        .bind(now)
        .bind(establishment_id)
        .bind(cid)
        .execute(&mut **tx)
        .await?;
        if linked.rows_affected() != 1 {
            return Err(AppError::Conflict("team.error.courier_unavailable"));
        }
    } else {
        unlink_couriers_in(tx, establishment_id, account_id, None, now).await?;
    }
    Ok(())
}

async fn unlink_couriers_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
    keep_courier_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    // Clear location opt-in before unlinking so the next person linked to the profile starts opted out.
    sqlx::query(
        "UPDATE fleet_courier_location_consents
         SET opted_in = 0, updated_at = ?1
         WHERE establishment_id = ?2
           AND opted_in = 1
           AND courier_id IN (
               SELECT id FROM fleet_couriers
               WHERE establishment_id = ?2 AND account_id = ?3
                 AND (?4 IS NULL OR id <> ?4)
           )",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(account_id)
    .bind(keep_courier_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "UPDATE fleet_couriers
         SET account_id = NULL, updated_at = ?1
         WHERE establishment_id = ?2 AND account_id = ?3
           AND (?4 IS NULL OR id <> ?4)",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(account_id)
    .bind(keep_courier_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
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

async fn revoke_created_invitations_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    creator_account_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE member_invitations
         SET revoked_at = ?1
         WHERE establishment_id = ?2
           AND created_by_account_id = ?3
           AND accepted_at IS NULL
           AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(creator_account_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn append_role_event_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    member_account_id: &str,
    actor_account_id: &str,
    action: MemberChangeAction,
    role: MemberRole,
) -> AppResult<()> {
    let event = NewEvent::new(
        EventType::MemberRoleChanged,
        establishment_id,
        member_account_id,
        json!({
            "member_account_id": member_account_id,
            "actor_account_id": actor_account_id,
            "action": action.as_str(),
            "role": role.as_str(),
        }),
    );
    domain_events::append(tx, &event).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn change_member_role(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    target_account_id: &str,
    new_role: InvitableRole,
    courier_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    if actor_account_id == target_account_id {
        return Err(AppError::Forbidden("team.error.cannot_modify_self"));
    }
    let mut tx = begin_immediate(pool).await?;
    require_actor_can_manage_in(
        &mut tx,
        establishment_id,
        actor_account_id,
        new_role.into_member_role(),
    )
    .await?;
    let Some((current_role, current_courier_id)) =
        find_member_role_in(&mut tx, establishment_id, target_account_id).await?
    else {
        return Err(AppError::NotFound("error.not_found"));
    };
    require_actor_can_manage_in(&mut tx, establishment_id, actor_account_id, current_role).await?;

    let trimmed_courier = courier_id.map(str::trim).filter(|s| !s.is_empty());
    let unchanged_courier = current_role == MemberRole::Courier
        && new_role == InvitableRole::Courier
        && (trimmed_courier.is_none() || current_courier_id.as_deref() == trimmed_courier);
    if unchanged_courier {
        tx.commit().await?;
        return Ok(());
    }
    if new_role == InvitableRole::Courier {
        let Some(cid) = trimmed_courier else {
            return Err(AppError::Validation("team.error.courier_required"));
        };
        if !check_courier_linkable_in(&mut tx, establishment_id, cid, target_account_id).await? {
            return Err(AppError::Conflict("team.error.courier_unavailable"));
        }
    }

    let unchanged = current_role == new_role.into_member_role()
        && (new_role != InvitableRole::Courier || current_courier_id.as_deref() == trimmed_courier);
    if unchanged {
        tx.commit().await?;
        return Ok(());
    }

    write_membership_in(
        &mut tx,
        establishment_id,
        target_account_id,
        new_role,
        trimmed_courier,
        now,
    )
    .await?;
    if current_role == MemberRole::Manager && !new_role.is_manager() {
        revoke_created_invitations_in(&mut tx, establishment_id, target_account_id, now).await?;
    }
    append_role_event_in(
        &mut tx,
        establishment_id,
        target_account_id,
        actor_account_id,
        MemberChangeAction::Changed,
        new_role.into_member_role(),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn remove_member(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    target_account_id: &str,
    now: &str,
) -> AppResult<()> {
    if actor_account_id == target_account_id {
        return Err(AppError::Forbidden("team.error.cannot_modify_self"));
    }
    let mut tx = begin_immediate(pool).await?;
    let Some((live_actor_role, _)) =
        find_member_role_in(&mut tx, establishment_id, actor_account_id).await?
    else {
        return Err(AppError::Forbidden("error.permission_denied"));
    };
    if !Operation::MembersManage.permits(live_actor_role) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let Some((current_role, _)) =
        find_member_role_in(&mut tx, establishment_id, target_account_id).await?
    else {
        return Err(AppError::NotFound("error.not_found"));
    };
    if !can_manage_role(live_actor_role, current_role) {
        return Err(AppError::Forbidden("team.error.cannot_manage_role"));
    }

    sqlx::query(
        "DELETE FROM establishment_members
         WHERE establishment_id = ? AND account_id = ? AND member_role <> 'owner'",
    )
    .bind(establishment_id)
    .bind(target_account_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM establishment_member_roles
         WHERE establishment_id = ? AND account_id = ?",
    )
    .bind(establishment_id)
    .bind(target_account_id)
    .execute(&mut *tx)
    .await?;
    unlink_couriers_in(&mut tx, establishment_id, target_account_id, None, now).await?;
    revoke_created_invitations_in(&mut tx, establishment_id, target_account_id, now).await?;
    append_role_event_in(
        &mut tx,
        establishment_id,
        target_account_id,
        actor_account_id,
        MemberChangeAction::Removed,
        current_role,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
