//! Cash session lifecycle: opening, `open -> counting`, and `counting -> open`.

use chrono::Utc;
use serde_json::json;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::access::{authorize_op, member_to_actor, require_operator};
use super::setup::map_unique_conflict;
use crate::application::entitlements::Enforcement;
use crate::domain::commerce::order::business_date;
use crate::domain::commerce::state_machine::{CashSessionState, Machine, can_transition};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::pos::CashMovementKind;
use crate::domain::pos::amounts::check_amount;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    domain_events, pos_movements, pos_registers, pos_sessions,
};
use crate::infrastructure::events::dispatcher::notify_committed;

pub struct OpenSessionInput<'a> {
    pub establishment_id: &'a str,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub cash_register_id: &'a str,
    pub opening_float_centavos: i64,
}

pub async fn open_session(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: OpenSessionInput<'_>,
) -> AppResult<pos_sessions::PosCashSession> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosCashRegisterOpen,
    )
    .await?;
    check_amount(input.opening_float_centavos).map_err(AppError::Validation)?;

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let bdate = business_date(now)
        .ok_or(AppError::Validation("commerce.invalid_order_date"))?
        .format("%Y-%m-%d")
        .to_string();
    let session_id = Uuid::now_v7().to_string();

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let register = pos_registers::get(&mut *tx, input.establishment_id, input.cash_register_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if !register.is_active {
        return Err(AppError::Conflict("pos.error.register_inactive"));
    }
    let operator =
        require_operator(&mut *tx, input.establishment_id, input.actor_account_id).await?;

    pos_sessions::insert_in(
        &mut tx,
        pos_sessions::NewCashSession {
            id: &session_id,
            establishment_id: input.establishment_id,
            cash_register_id: &register.id,
            opened_by_operator_id: &operator.id,
            business_date: &bdate,
            opening_float_centavos: input.opening_float_centavos,
            opened_at: &now_str,
        },
    )
    .await
    .map_err(|err| map_unique_conflict(err, "pos.error.register_already_open"))?;

    pos_movements::insert_in(
        &mut tx,
        pos_movements::NewCashMovement {
            id: &Uuid::now_v7().to_string(),
            establishment_id: input.establishment_id,
            cash_session_id: &session_id,
            operator_id: &operator.id,
            kind: CashMovementKind::OpeningFloat.as_str(),
            amount_centavos: input.opening_float_centavos,
            gross_centavos: input.opening_float_centavos,
            change_centavos: 0,
            reason: "opening_float",
            approved_by_account_id: None,
            reference_kind: None,
            reference_id: None,
            idempotency_key: None,
            created_at: &now_str,
        },
    )
    .await?;

    let event = NewEvent::new(
        EventType::CashRegisterOpened,
        input.establishment_id,
        &session_id,
        json!({
            "cash_session_id": session_id,
            "opening_float_centavos": input.opening_float_centavos,
        }),
    )
    .deduplicated(format!("CashRegisterOpened:{session_id}"));
    domain_events::append(&mut tx, &event).await?;

    let created = pos_sessions::get(&mut *tx, input.establishment_id, &session_id)
        .await?
        .ok_or(AppError::Internal("opened cash session missing".into()))?;
    tx.commit().await?;
    notify_committed();
    Ok(created)
}

#[allow(clippy::too_many_arguments)]
pub async fn start_counting(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    expected_version: i64,
    actor_account_id: &str,
    actor_role: MemberRole,
) -> AppResult<pos_sessions::PosCashSession> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        actor_role,
        Operation::PosCashRegisterClose,
    )
    .await?;
    transition_simple(
        pool,
        establishment_id,
        session_id,
        expected_version,
        CashSessionState::Open,
        CashSessionState::Counting,
        actor_account_id,
        actor_role,
        "start_counting",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn reopen_session(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    expected_version: i64,
    actor_account_id: &str,
    actor_role: MemberRole,
    reason: &str,
) -> AppResult<pos_sessions::PosCashSession> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        actor_role,
        Operation::PosCashSessionReopen,
    )
    .await?;
    let clean_reason = reason.trim();
    if clean_reason.chars().count() > 200 {
        return Err(AppError::Validation("pos.error.reason_required"));
    }
    transition_simple(
        pool,
        establishment_id,
        session_id,
        expected_version,
        CashSessionState::Counting,
        CashSessionState::Open,
        actor_account_id,
        actor_role,
        if clean_reason.is_empty() {
            "reopen"
        } else {
            clean_reason
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn transition_simple(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    expected_version: i64,
    from: CashSessionState,
    to: CashSessionState,
    actor_account_id: &str,
    actor_role: MemberRole,
    reason: &str,
) -> AppResult<pos_sessions::PosCashSession> {
    let actor = member_to_actor(actor_role);
    if !can_transition(Machine::CashSession, from.into(), to.into(), actor) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let now_str = Utc::now().to_rfc3339();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let existing = pos_sessions::get(&mut *tx, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if existing.state != from.as_str() || existing.version != expected_version {
        return Err(AppError::Conflict("pos.error.session_state_conflict"));
    }
    let new_ver = pos_sessions::transition_state_in(
        &mut tx,
        establishment_id,
        session_id,
        from.as_str(),
        expected_version,
        to.as_str(),
        &now_str,
    )
    .await?
    .ok_or(AppError::Conflict("pos.error.session_state_conflict"))?;
    pos_sessions::append_transition_in(
        &mut tx,
        establishment_id,
        session_id,
        new_ver,
        from.as_str(),
        to.as_str(),
        actor.as_str(),
        actor_account_id,
        reason,
        &now_str,
    )
    .await?;
    let updated = pos_sessions::get(&mut *tx, establishment_id, session_id)
        .await?
        .ok_or(AppError::Internal(
            "session missing after transition".into(),
        ))?;
    tx.commit().await?;
    Ok(updated)
}
