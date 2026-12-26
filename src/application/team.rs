//! Use cases for establishment team management and link invitations (ADR-022).

use chrono::{Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::entitlements::Enforcement;
use crate::application::{fleet, kitchen, pos, tables};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::MemberRole;
use crate::domain::team::{
    AcceptanceEffect, INVITE_RETENTION_DAYS, INVITE_TTL_DAYS, InvitableRole, can_manage_role,
    evaluate_acceptance, is_valid_invite_token, validate_label,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::team::{self, TeamMemberRow};
use crate::infrastructure::database::queries::team_invitations::{
    self, AcceptInvitation, AcceptOutcome, NewInvitation, PendingInvitationRow, UnlinkedCourierRow,
};
use crate::infrastructure::security::{generate_token_32, sha256_hex};

pub struct TeamSnapshot {
    pub members: Vec<TeamMemberRow>,
    pub invitations: Vec<PendingInvitationRow>,
    pub unlinked_couriers: Vec<UnlinkedCourierRow>,
}

pub struct CreatedInvitation {
    pub id: String,
    pub raw_token: String,
    pub role: InvitableRole,
    pub label: String,
    pub expires_at: String,
}

pub enum InvitePreview {
    Invalid,
    Valid {
        establishment_name: String,
        role: InvitableRole,
        existing_role: Option<MemberRole>,
        effect: AcceptanceEffect,
        courier_unavailable: bool,
    },
}

pub async fn load_team(pool: &SqlitePool, establishment_id: &str) -> AppResult<TeamSnapshot> {
    let now = Utc::now().to_rfc3339();
    let members = team::list_members(pool, establishment_id).await?;
    let invitations = team_invitations::list_pending(pool, establishment_id, &now).await?;
    let unlinked_couriers =
        team_invitations::list_unlinked_couriers(pool, establishment_id).await?;
    Ok(TeamSnapshot {
        members,
        invitations,
        unlinked_couriers,
    })
}

pub async fn create_invitation(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    actor_role: MemberRole,
    role_raw: &str,
    label_raw: &str,
    courier_id_raw: Option<&str>,
) -> AppResult<CreatedInvitation> {
    let role = InvitableRole::parse(role_raw.trim())
        .ok_or(AppError::Validation("team.error.invalid_role"))?;
    if !can_manage_role(actor_role, role.into_member_role()) {
        return Err(AppError::Forbidden("team.error.cannot_manage_role"));
    }
    let label = validate_label(label_raw)?;
    let trimmed_courier = courier_id_raw.map(str::trim).filter(|s| !s.is_empty());
    let courier_id = if role == InvitableRole::Courier {
        let cid = trimmed_courier.ok_or(AppError::Validation("team.error.courier_required"))?;
        Some(cid)
    } else if trimmed_courier.is_some() {
        return Err(AppError::Validation("team.error.courier_only_role"));
    } else {
        None
    };

    let raw_token = generate_token_32()?;
    let token_hash = sha256_hex(&raw_token);
    let id = Uuid::now_v7().to_string();
    let now_dt = Utc::now();
    let now = now_dt.to_rfc3339();
    let expires_at = (now_dt + Duration::days(INVITE_TTL_DAYS)).to_rfc3339();

    team_invitations::create_invitation(
        pool,
        NewInvitation {
            id: &id,
            establishment_id,
            token_hash: &token_hash,
            role,
            label: &label,
            courier_id,
            created_by_account_id: actor_account_id,
            created_at: &now,
            expires_at: &expires_at,
        },
    )
    .await?;

    Ok(CreatedInvitation {
        id,
        raw_token,
        role,
        label,
        expires_at,
    })
}

pub async fn revoke_invitation(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    invitation_id: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    team_invitations::revoke_invitation(
        pool,
        establishment_id,
        actor_account_id,
        invitation_id,
        &now,
    )
    .await
}

pub async fn load_invite_preview(
    pool: &SqlitePool,
    raw_token: &str,
    signed_in_account_id: Option<&str>,
) -> AppResult<InvitePreview> {
    if !is_valid_invite_token(raw_token) {
        return Ok(InvitePreview::Invalid);
    }
    let now = Utc::now().to_rfc3339();
    let token_hash = sha256_hex(raw_token);
    let Some(row) = team_invitations::find_pending_by_hash(pool, &token_hash, &now).await? else {
        return Ok(InvitePreview::Invalid);
    };
    let role = InvitableRole::parse(&row.role)
        .ok_or_else(|| AppError::Internal("invalid stored invitation role".into()))?;
    let (existing_role, existing_courier) = match signed_in_account_id {
        Some(acc_id) => {
            match team_invitations::current_member_role(pool, &row.establishment_id, acc_id).await?
            {
                Some((r, cid)) => (Some(r), cid),
                None => (None, None),
            }
        }
        None => (None, None),
    };
    let effect = evaluate_acceptance(
        existing_role,
        existing_courier.as_deref(),
        role,
        row.courier_id.as_deref(),
    );
    let courier_unavailable = role == InvitableRole::Courier
        && (row.courier_is_active != Some(1)
            || match (row.courier_account_id.as_deref(), signed_in_account_id) {
                (None, _) => false,
                (Some(owner), Some(acc)) => owner != acc,
                (Some(_), None) => true,
            });
    Ok(InvitePreview::Valid {
        establishment_name: row.establishment_name,
        role,
        existing_role,
        effect,
        courier_unavailable,
    })
}

pub async fn accept_invitation(
    pool: &SqlitePool,
    raw_token: &str,
    account_id: &str,
    session_id: &str,
) -> AppResult<AcceptOutcome> {
    if !is_valid_invite_token(raw_token) {
        return Ok(AcceptOutcome::Invalid);
    }
    let now = Utc::now().to_rfc3339();
    let token_hash = sha256_hex(raw_token);
    let new_csrf_token = generate_token_32()?;
    team_invitations::accept_invitation(
        pool,
        AcceptInvitation {
            token_hash: &token_hash,
            account_id,
            session_id,
            new_csrf_token: &new_csrf_token,
            now: &now,
        },
    )
    .await
}

pub async fn change_member_role(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    _actor_role: MemberRole,
    target_account_id: &str,
    new_role_raw: &str,
    courier_id_raw: Option<&str>,
) -> AppResult<()> {
    let new_role = InvitableRole::parse(new_role_raw.trim())
        .ok_or(AppError::Validation("team.error.invalid_role"))?;
    let now = Utc::now().to_rfc3339();
    team::change_member_role(
        pool,
        establishment_id,
        actor_account_id,
        target_account_id,
        new_role,
        courier_id_raw,
        &now,
    )
    .await
}

pub async fn remove_member(
    pool: &SqlitePool,
    establishment_id: &str,
    actor_account_id: &str,
    _actor_role: MemberRole,
    target_account_id: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    team::remove_member(
        pool,
        establishment_id,
        actor_account_id,
        target_account_id,
        &now,
    )
    .await
}

/// Chooses the landing page after accepting an invitation without creating redirect loops.
pub async fn role_start_path(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<&'static str> {
    match role {
        MemberRole::Owner | MemberRole::Manager => Ok("/dashboard"),
        MemberRole::Waiter => {
            if tables::access::staff_access(pool, catalog, enforcement, establishment_id, role)
                .await?
                .board
            {
                Ok("/dashboard/tables")
            } else {
                Ok("/dashboard")
            }
        }
        MemberRole::Cashier => {
            if pos::access::staff_access(pool, catalog, enforcement, establishment_id, role)
                .await?
                .board
            {
                Ok("/dashboard/pos")
            } else if tables::access::staff_access(
                pool,
                catalog,
                enforcement,
                establishment_id,
                role,
            )
            .await?
            .board
            {
                Ok("/dashboard/tables")
            } else {
                Ok("/dashboard")
            }
        }
        MemberRole::KitchenOperator => {
            if kitchen::access::staff_access(pool, catalog, enforcement, establishment_id, role)
                .await?
                .board
            {
                Ok("/dashboard/kitchen")
            } else {
                Ok("/dashboard")
            }
        }
        MemberRole::Courier => {
            if fleet::access::staff_access(pool, catalog, enforcement, establishment_id, role)
                .await?
                .courier_pwa
            {
                Ok("/courier")
            } else {
                Ok("/dashboard")
            }
        }
    }
}

pub async fn cleanup_old_invitations(pool: &SqlitePool) -> AppResult<u64> {
    let cutoff = (Utc::now() - Duration::days(INVITE_RETENTION_DAYS)).to_rfc3339();
    team_invitations::cleanup_old_invitations(pool, &cutoff).await
}
