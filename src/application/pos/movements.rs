//! Drawer withdrawals (sangria) and supplies (suprimento), and the rule that cash leaving a
//! drawer never exceeds what it holds.

use chrono::Utc;
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use super::access::{
    authorize_existing_op, require_operator, resolve_manager_approval, session_started_on,
};
use crate::application::entitlements::Enforcement;
use crate::domain::commerce::state_machine::CashSessionState;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::amounts::check_amount;
use crate::domain::pos::{CashMovementKind, normalize_idempotency_key, normalize_label};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{pos_movements, pos_sessions, pos_settings};
use crate::infrastructure::security::PasswordService;

pub struct RegisterMovementInput<'a> {
    pub establishment_id: &'a str,
    pub session_id: &'a str,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub idempotency_key: &'a str,
    pub kind: CashMovementKind,
    pub amount_centavos: i64,
    pub reason: &'a str,
    pub password_approval: bool,
    pub approver_email: Option<&'a str>,
    pub approver_password: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredMovement {
    pub id: String,
    pub replayed: bool,
}

/// Registers a supply or withdrawal. The same idempotency key with the same session, kind and
/// amount returns the first movement and writes nothing.
pub async fn register_movement(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    passwords: &PasswordService,
    input: RegisterMovementInput<'_>,
) -> AppResult<RegisteredMovement> {
    if !matches!(
        input.kind,
        CashMovementKind::Supply | CashMovementKind::Withdrawal
    ) {
        return Err(AppError::Validation("pos.error.invalid_movement_kind"));
    }
    if input.amount_centavos <= 0 {
        return Err(AppError::Validation("pos.error.invalid_amount"));
    }
    check_amount(input.amount_centavos).map_err(AppError::Validation)?;
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key).map_err(AppError::Validation)?;
    let reason = normalize_label(input.reason, 200, "pos.error.reason_required")
        .map_err(AppError::Validation)?;

    let session_meta = pos_sessions::get(pool, input.establishment_id, input.session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    authorize_existing_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosCashMovementRegister,
        session_started_on(&session_meta)?,
    )
    .await?;

    // Check manager approval before acquiring the SQLite write lock so Argon2id never blocks writers.
    let settings = pos_settings::get_or_default(pool, input.establishment_id).await?;
    let approved_by = if input.kind == CashMovementKind::Withdrawal
        && input.amount_centavos > settings.withdrawal_approval_threshold_centavos
    {
        Some(
            resolve_manager_approval(
                pool,
                catalog,
                enforcement,
                passwords,
                input.establishment_id,
                input.actor_account_id,
                if input.password_approval {
                    MemberRole::Cashier
                } else {
                    input.actor_role
                },
                input.approver_email,
                input.approver_password,
                "pos.error.withdrawal_approval_required",
            )
            .await?,
        )
    } else {
        None
    };

    let now_str = Utc::now().to_rfc3339();
    let movement_id = Uuid::now_v7().to_string();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    // A retry is answered before the state of the drawer, which may have changed since.
    if let Some(first) =
        pos_movements::find_by_idempotency_in(&mut tx, input.establishment_id, idempotency_key)
            .await?
    {
        if first.cash_session_id != input.session_id
            || first.kind != input.kind.as_str()
            || first.amount_centavos != input.amount_centavos
        {
            return Err(AppError::Conflict("pos.error.idempotency_mismatch"));
        }
        return Ok(RegisteredMovement {
            id: first.id,
            replayed: true,
        });
    }
    let session = pos_sessions::get(&mut *tx, input.establishment_id, input.session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if session.state != CashSessionState::Open.as_str() {
        return Err(AppError::Conflict("pos.error.session_not_open"));
    }
    let operator =
        require_operator(&mut *tx, input.establishment_id, input.actor_account_id).await?;

    if input.kind == CashMovementKind::Withdrawal {
        ensure_cash_available_in(
            &mut tx,
            input.establishment_id,
            input.session_id,
            input.amount_centavos,
        )
        .await?;
    }

    pos_movements::insert_in(
        &mut tx,
        pos_movements::NewCashMovement {
            id: &movement_id,
            establishment_id: input.establishment_id,
            cash_session_id: input.session_id,
            operator_id: &operator.id,
            kind: input.kind.as_str(),
            amount_centavos: input.amount_centavos,
            gross_centavos: input.amount_centavos,
            change_centavos: 0,
            reason: &reason,
            approved_by_account_id: approved_by.as_deref(),
            reference_kind: None,
            reference_id: None,
            idempotency_key: Some(idempotency_key),
            created_at: &now_str,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(RegisteredMovement {
        id: movement_id,
        replayed: false,
    })
}

/// Refuses cash leaving the drawer beyond the expected amount. The caller holds the write
/// lock, so concurrent withdrawals and refunds cannot both pass.
pub(super) async fn ensure_cash_available_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    amount_centavos: i64,
) -> AppResult<()> {
    if amount_centavos > expected_cash_in(tx, establishment_id, session_id).await? {
        return Err(AppError::Conflict("pos.error.insufficient_cash"));
    }
    Ok(())
}

pub(super) async fn expected_cash_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<i64> {
    pos_movements::summarize_session(&mut **tx, establishment_id, session_id)
        .await?
        .expected_cash_centavos()
        .map_err(AppError::Validation)
}
