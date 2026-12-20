//! Table session lifecycle use cases with five-dimension entitlement checks.

use chrono::Utc;
use sqlx::SqlitePool;

use crate::application::entitlements::{
    Denial, Enforcement, authorize_existing_with_catalog, authorize_with_catalog,
};
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::{Actor, TableSessionState};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::tables::TableSession;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{table_sessions, table_tabs};

fn member_to_actor(role: MemberRole) -> Actor {
    match role {
        MemberRole::Owner => Actor::Owner,
        MemberRole::Manager => Actor::Manager,
        MemberRole::Cashier => Actor::Cashier,
        MemberRole::Waiter => Actor::Waiter,
        MemberRole::KitchenOperator => Actor::KitchenOperator,
        MemberRole::Courier => Actor::Courier,
    }
}

pub async fn open(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    account_id: &str,
    table_id: &str,
) -> AppResult<(TableSession, String)> {
    let today = billing_now().date_naive();
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionOpen,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    table_sessions::open_session(
        pool,
        establishment_id,
        table_id,
        account_id,
        "Mesa",
        Utc::now(),
    )
    .await
}

pub async fn rotate_code(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    session_id: &str,
) -> AppResult<String> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionManage,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    table_sessions::rotate_join_code(pool, establishment_id, session_id, Utc::now()).await
}

pub async fn move_party(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    session_id: &str,
    target_table_id: &str,
) -> AppResult<()> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionManage,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    table_sessions::move_party_to_table(
        pool,
        establishment_id,
        session_id,
        target_table_id,
        Utc::now(),
    )
    .await
}

pub async fn request_bill_staff(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    account_id: &str,
    session_id: &str,
) -> AppResult<TableSession> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionManage,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    table_sessions::transition_session(
        pool,
        table_sessions::TransitionParams {
            establishment_id,
            session_id,
            to_state: TableSessionState::BillRequested,
            actor: member_to_actor(role),
            actor_account_id: Some(account_id),
            reason: "",
            bill_total_centavos: 0,
            now: Utc::now(),
        },
    )
    .await
}

pub async fn reopen_bill(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    account_id: &str,
    session_id: &str,
) -> AppResult<TableSession> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionManage,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    table_sessions::transition_session(
        pool,
        table_sessions::TransitionParams {
            establishment_id,
            session_id,
            to_state: TableSessionState::Open,
            actor: member_to_actor(role),
            actor_account_id: Some(account_id),
            reason: "",
            bill_total_centavos: 0,
            now: Utc::now(),
        },
    )
    .await
}

/// Closes a session (`open` or `bill_requested` -> `closed`) once settled, or with an
/// explicit owner/manager override reason when a balance remains pending.
#[allow(clippy::too_many_arguments)]
pub async fn close_bill(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    account_id: &str,
    session_id: &str,
    allow_pending_override: bool,
    override_reason: &str,
) -> AppResult<TableSession> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesBillClose,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;

    let balance = table_tabs::compute_session_balance(pool, establishment_id, session_id).await?;
    let trimmed_reason: String = override_reason.trim().chars().take(200).collect();
    if balance.remaining_centavos > 0 {
        let can_override = matches!(role, MemberRole::Owner | MemberRole::Manager);
        if !can_override || !allow_pending_override || trimmed_reason.len() < 3 {
            return Err(AppError::Conflict("error.tables_unsettled_balance"));
        }
    }

    table_sessions::transition_session(
        pool,
        table_sessions::TransitionParams {
            establishment_id,
            session_id,
            to_state: TableSessionState::Closed,
            actor: member_to_actor(role),
            actor_account_id: Some(account_id),
            reason: if balance.remaining_centavos > 0 {
                &trimmed_reason
            } else {
                ""
            },
            bill_total_centavos: balance.items_total_centavos,
            now: Utc::now(),
        },
    )
    .await
}

/// Voids an open session only when it has no active (non-rejected/cancelled) orders.
#[allow(clippy::too_many_arguments)]
pub async fn void_session(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    account_id: &str,
    session_id: &str,
    reason: &str,
) -> AppResult<TableSession> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionManage,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    let balance = table_tabs::compute_session_balance(pool, establishment_id, session_id).await?;
    if balance.active_order_count > 0 || balance.items_total_centavos > 0 {
        return Err(AppError::Conflict("error.tables_void_has_items"));
    }
    let trimmed: String = reason.trim().chars().take(200).collect();
    table_sessions::transition_session(
        pool,
        table_sessions::TransitionParams {
            establishment_id,
            session_id,
            to_state: TableSessionState::Voided,
            actor: member_to_actor(role),
            actor_account_id: Some(account_id),
            reason: &trimmed,
            bill_total_centavos: 0,
            now: Utc::now(),
        },
    )
    .await
}
