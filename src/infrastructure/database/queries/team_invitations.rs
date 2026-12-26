//! SQLite queries for link-based member invitations (ADR-022).
//! Only SHA-256 hashes of invitation tokens are stored in the database.

use sqlx::{SqliteExecutor, SqlitePool};

use super::team::{append_role_event_in, write_membership_in};
use super::team_access::{find_member_role_in, require_actor_can_manage_in};
use super::team_couriers::check_courier_linkable_in;
use super::{entitlements, session_units};
use crate::domain::entitlements::{MemberRole, OperationalStatus};
use crate::domain::team::{
    AcceptanceEffect, InvitableRole, MAX_PENDING_INVITATIONS, MemberChangeAction,
    evaluate_acceptance,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PendingInvitationRow {
    pub id: String,
    pub role: String,
    pub label: String,
    pub courier_id: Option<String>,
    pub courier_name: Option<String>,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UnlinkedCourierRow {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PublicInvitationRow {
    pub id: String,
    pub establishment_id: String,
    pub establishment_name: String,
    pub role: String,
    pub courier_id: Option<String>,
    pub courier_is_active: Option<i64>,
    pub courier_account_id: Option<String>,
}

pub struct NewInvitation<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub token_hash: &'a str,
    pub role: InvitableRole,
    pub label: &'a str,
    pub courier_id: Option<&'a str>,
    pub created_by_account_id: &'a str,
    pub created_at: &'a str,
    pub expires_at: &'a str,
}

pub struct AcceptInvitation<'a> {
    pub token_hash: &'a str,
    pub account_id: &'a str,
    pub session_id: &'a str,
    pub new_csrf_token: &'a str,
    pub now: &'a str,
}

pub enum AcceptOutcome {
    Accepted {
        establishment_id: String,
        role: MemberRole,
    },
    Invalid,
    SuspendedSecurity,
    AlreadyHigherRole,
    AlreadyMember,
    CourierUnavailable,
}

pub async fn list_pending(
    pool: &SqlitePool,
    establishment_id: &str,
    now: &str,
) -> AppResult<Vec<PendingInvitationRow>> {
    Ok(sqlx::query_as(
        "SELECT i.id, i.role, i.label, i.courier_id, c.display_name AS courier_name,
                i.created_at, i.expires_at
         FROM member_invitations i
         LEFT JOIN fleet_couriers c
           ON c.id = i.courier_id AND c.establishment_id = i.establishment_id
         WHERE i.establishment_id = ?1
           AND i.accepted_at IS NULL
           AND i.revoked_at IS NULL
           AND i.expires_at > ?2
         ORDER BY i.created_at DESC",
    )
    .bind(establishment_id)
    .bind(now)
    .fetch_all(pool)
    .await?)
}

pub async fn list_unlinked_couriers(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<UnlinkedCourierRow>> {
    Ok(sqlx::query_as(
        "SELECT id, display_name
         FROM fleet_couriers
         WHERE establishment_id = ? AND is_active = 1 AND account_id IS NULL
         ORDER BY display_name ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn create_invitation(pool: &SqlitePool, input: NewInvitation<'_>) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    require_actor_can_manage_in(
        &mut tx,
        input.establishment_id,
        input.created_by_account_id,
        input.role.into_member_role(),
    )
    .await?;
    let pending_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM member_invitations
         WHERE establishment_id = ?1
           AND accepted_at IS NULL
           AND revoked_at IS NULL
           AND expires_at > ?2",
    )
    .bind(input.establishment_id)
    .bind(input.created_at)
    .fetch_one(&mut *tx)
    .await?;
    if pending_count >= MAX_PENDING_INVITATIONS {
        return Err(AppError::Validation("team.error.invite_limit_reached"));
    }

    if input.role == InvitableRole::Courier {
        let Some(cid) = input.courier_id else {
            return Err(AppError::Validation("team.error.courier_required"));
        };
        let row: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT is_active, account_id FROM fleet_couriers
             WHERE establishment_id = ? AND id = ?",
        )
        .bind(input.establishment_id)
        .bind(cid)
        .fetch_optional(&mut *tx)
        .await?;
        match row {
            Some((1, None)) => {}
            _ => return Err(AppError::Conflict("team.error.courier_unavailable")),
        }
    }

    sqlx::query(
        "INSERT INTO member_invitations (
            id, establishment_id, token_hash, role, label, courier_id,
            created_by_account_id, created_at, expires_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.token_hash)
    .bind(input.role.as_str())
    .bind(input.label)
    .bind(input.courier_id)
    .bind(input.created_by_account_id)
    .bind(input.created_at)
    .bind(input.expires_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn revoke_invitation(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    invitation_id: &str,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT role, accepted_at, revoked_at FROM member_invitations
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(invitation_id)
    .bind(establishment_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((role_raw, accepted_at, revoked_at)) = row else {
        return Err(AppError::NotFound("error.not_found"));
    };
    let role = InvitableRole::parse(&role_raw)
        .ok_or_else(|| AppError::Internal("invalid stored invitation role".into()))?;
    require_actor_can_manage_in(
        &mut tx,
        establishment_id,
        actor_account_id,
        role.into_member_role(),
    )
    .await?;
    if accepted_at.is_some() {
        return Err(AppError::Conflict("team.error.invite_already_accepted"));
    }
    if revoked_at.is_none() {
        sqlx::query(
            "UPDATE member_invitations SET revoked_at = ?1
             WHERE id = ?2 AND establishment_id = ?3 AND accepted_at IS NULL AND revoked_at IS NULL",
        )
        .bind(now)
        .bind(invitation_id)
        .bind(establishment_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn find_pending_by_hash<'e>(
    executor: impl SqliteExecutor<'e>,
    token_hash: &str,
    now: &str,
) -> AppResult<Option<PublicInvitationRow>> {
    Ok(sqlx::query_as(
        "SELECT i.id, i.establishment_id, e.name AS establishment_name, i.role,
                i.courier_id, c.is_active AS courier_is_active, c.account_id AS courier_account_id
         FROM member_invitations i
         INNER JOIN establishments e ON e.id = i.establishment_id
         LEFT JOIN fleet_couriers c
           ON c.id = i.courier_id AND c.establishment_id = i.establishment_id
         WHERE i.token_hash = ?1
           AND i.accepted_at IS NULL
           AND i.revoked_at IS NULL
           AND i.expires_at > ?2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(executor)
    .await?)
}

pub async fn current_member_role(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Option<(MemberRole, Option<String>)>> {
    let mut tx = pool.begin().await?;
    let role = find_member_role_in(&mut tx, establishment_id, account_id).await?;
    tx.commit().await?;
    Ok(role)
}

pub async fn accept_invitation(
    pool: &SqlitePool,
    input: AcceptInvitation<'_>,
) -> AppResult<AcceptOutcome> {
    let mut tx = begin_immediate(pool).await?;
    let Some(inv) = find_pending_by_hash(&mut *tx, input.token_hash, input.now).await? else {
        return Ok(AcceptOutcome::Invalid);
    };
    let status = entitlements::operational_status(&mut *tx, &inv.establishment_id).await?;
    if status == OperationalStatus::SuspendedSecurity.as_str() {
        return Ok(AcceptOutcome::SuspendedSecurity);
    }

    let invited_role = InvitableRole::parse(&inv.role)
        .ok_or_else(|| AppError::Internal("invalid stored invitation role".into()))?;
    let existing = find_member_role_in(&mut tx, &inv.establishment_id, input.account_id).await?;
    let (existing_role, existing_courier) = match existing {
        Some((role, cid)) => (Some(role), cid),
        None => (None, None),
    };
    let effect = evaluate_acceptance(
        existing_role,
        existing_courier.as_deref(),
        invited_role,
        inv.courier_id.as_deref(),
    );
    let action = match effect {
        AcceptanceEffect::AlreadyHigherRole => return Ok(AcceptOutcome::AlreadyHigherRole),
        AcceptanceEffect::AlreadyMember => return Ok(AcceptOutcome::AlreadyMember),
        AcceptanceEffect::Join => MemberChangeAction::Joined,
        AcceptanceEffect::ChangeRole => MemberChangeAction::Changed,
    };

    if invited_role == InvitableRole::Courier {
        let Some(cid) = inv.courier_id.as_deref() else {
            return Ok(AcceptOutcome::CourierUnavailable);
        };
        if !check_courier_linkable_in(&mut tx, &inv.establishment_id, cid, input.account_id).await?
        {
            return Ok(AcceptOutcome::CourierUnavailable);
        }
    }

    let marked = sqlx::query(
        "UPDATE member_invitations
         SET accepted_at = ?1, accepted_by_account_id = ?2
         WHERE id = ?3 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > ?1",
    )
    .bind(input.now)
    .bind(input.account_id)
    .bind(&inv.id)
    .execute(&mut *tx)
    .await?;
    if marked.rows_affected() != 1 {
        return Ok(AcceptOutcome::Invalid);
    }

    write_membership_in(
        &mut tx,
        &inv.establishment_id,
        input.account_id,
        invited_role,
        inv.courier_id.as_deref(),
        input.now,
    )
    .await?;
    session_units::activate(
        &mut tx,
        input.session_id,
        &inv.establishment_id,
        input.new_csrf_token,
        input.now,
    )
    .await?;
    append_role_event_in(
        &mut tx,
        &inv.establishment_id,
        input.account_id,
        input.account_id,
        action,
        invited_role.into_member_role(),
    )
    .await?;
    tx.commit().await?;

    Ok(AcceptOutcome::Accepted {
        establishment_id: inv.establishment_id,
        role: invited_role.into_member_role(),
    })
}

/// Removes invitations accepted, revoked, or expired before `cutoff_iso`.
pub async fn cleanup_old_invitations(pool: &SqlitePool, cutoff_iso: &str) -> AppResult<u64> {
    let res = sqlx::query(
        "DELETE FROM member_invitations
         WHERE (accepted_at IS NOT NULL AND accepted_at <= ?1)
            OR (revoked_at IS NOT NULL AND revoked_at <= ?1)
            OR (expires_at <= ?1)",
    )
    .bind(cutoff_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
