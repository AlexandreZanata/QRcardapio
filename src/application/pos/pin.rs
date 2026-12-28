//! Operator quick-switch by PIN, lockout persistence, idle checks, and audit events.

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use super::access::{authorize_op, require_operator};
use super::setup::authorize_setup;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::pin::{
    MAX_PIN_ATTEMPTS, OperatorEventKind, PIN_LOCK_MINUTES, is_idle, is_locked, is_pos_role,
    lower_pos_role, parse_utc_timestamp, validate_idle_minutes, validate_pin,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{pos_active_operators, pos_operators, pos_pins};
use crate::infrastructure::security::{PasswordService, generate_token_32};

#[derive(Debug, Clone)]
pub struct PosActor {
    pub account_id: String,
    pub role: MemberRole,
    pub operator_id: String,
    pub operator_code: String,
    pub by_pin: bool,
}

#[derive(Debug, Clone)]
pub enum TerminalState {
    /// No PIN switch is attached to this login session.
    SignedIn { actor: PosActor, idle_minutes: i64 },
    /// A PIN switch is attached and currently valid.
    Active {
        actor: PosActor,
        switch_id: String,
        idle_minutes: i64,
    },
    /// A PIN switch row exists, but cannot be used until someone unlocks it with a valid PIN.
    /// Never falls back to the signed-in account while the switch row exists.
    Locked {
        operator_id: Option<String>,
        operator_code: Option<String>,
        idle_minutes: i64,
    },
}

#[derive(Debug, Clone)]
pub struct SwitchResult {
    pub operator_id: String,
    pub switch_id: String,
    pub token: String,
}

/// Evaluates whether the login session is signed in directly, switched to an active operator,
/// or locked because the active switch expired or became invalid.
pub async fn load_terminal(
    pool: &SqlitePool,
    session_id: &str,
    signed_in_account_id: &str,
    signed_in_role: MemberRole,
    establishment_id: &str,
    now: DateTime<Utc>,
) -> AppResult<TerminalState> {
    let idle_minutes = pos_pins::idle_minutes_or_default(pool, establishment_id).await?;
    let Some(active) = pos_active_operators::get(pool, session_id).await? else {
        let op = pos_operators::get_by_account(pool, establishment_id, signed_in_account_id)
            .await?
            .filter(|o| o.is_active);
        return Ok(TerminalState::SignedIn {
            actor: PosActor {
                account_id: signed_in_account_id.to_owned(),
                role: signed_in_role,
                operator_id: op.as_ref().map(|o| o.id.clone()).unwrap_or_default(),
                operator_code: op
                    .as_ref()
                    .map(|o| o.display_code.clone())
                    .unwrap_or_default(),
                by_pin: false,
            },
            idle_minutes,
        });
    };

    if active.establishment_id != establishment_id {
        return Ok(TerminalState::Locked {
            operator_id: None,
            operator_code: None,
            idle_minutes,
        });
    }
    let Some(op) = pos_operators::get_by_id(pool, establishment_id, &active.operator_id).await?
    else {
        return Ok(TerminalState::Locked {
            operator_id: None,
            operator_code: None,
            idle_minutes,
        });
    };
    let locked = |op: &pos_operators::PosOperator| TerminalState::Locked {
        operator_id: Some(op.id.clone()),
        operator_code: Some(op.display_code.clone()),
        idle_minutes,
    };
    if !op.is_active {
        return Ok(locked(&op));
    }
    if pos_pins::get_pin(pool, establishment_id, &op.id)
        .await?
        .is_none()
    {
        return Ok(locked(&op));
    }
    let Some(op_role) = pos_operators::current_role(pool, establishment_id, &op.account_id)
        .await?
        .and_then(|raw| MemberRole::parse(&raw))
        .filter(|role| is_pos_role(*role))
    else {
        return Ok(locked(&op));
    };
    if is_idle(&active.last_used_at, now, idle_minutes) {
        return Ok(locked(&op));
    }

    Ok(TerminalState::Active {
        actor: PosActor {
            account_id: op.account_id,
            role: lower_pos_role(signed_in_role, op_role),
            operator_id: op.id,
            operator_code: op.display_code,
            by_pin: true,
        },
        switch_id: active.switch_id,
        idle_minutes,
    })
}

/// Refreshes `last_used_at` at most once per minute; ignores failures so GETs never stall.
pub async fn touch_active_operator(
    pool: &SqlitePool,
    session_id: &str,
    switch_id: &str,
    now: DateTime<Utc>,
) {
    let Ok(Some(row)) = pos_active_operators::get(pool, session_id).await else {
        return;
    };
    if row.switch_id != switch_id {
        return;
    }
    let should_touch = parse_utc_timestamp(&row.last_used_at)
        .is_none_or(|last| now.signed_duration_since(last) >= Duration::minutes(1));
    if should_touch {
        let _ = pos_active_operators::touch(pool, session_id, switch_id, &now.to_rfc3339()).await;
    }
}

/// Creates or replaces the signed-in account's own PIN (also clearing any lockout).
/// Refused while this login session has an active PIN switch row.
#[allow(clippy::too_many_arguments)]
pub async fn create_pin(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    passwords: &PasswordService,
    session_id: &str,
    establishment_id: &str,
    signed_in_account_id: &str,
    signed_in_role: MemberRole,
    raw_pin: &str,
    confirm_pin: Option<&str>,
) -> AppResult<()> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        signed_in_role,
        Operation::PosSaleRegister,
    )
    .await?;
    if pos_active_operators::exists_for_session(pool, session_id).await? {
        return Err(AppError::Conflict("pos.error.pin_own_login"));
    }
    let pin = validate_pin(raw_pin).map_err(AppError::Validation)?;
    if let Some(confirm) = confirm_pin
        && confirm != pin
    {
        return Err(AppError::Validation("pos.error.pin_mismatch"));
    }
    let _ = require_operator(pool, establishment_id, signed_in_account_id).await?;
    // Hash outside any database transaction to avoid stalling writers.
    let pin_hash = passwords.hash_password(pin).await?;
    let now = Utc::now().to_rfc3339();

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if pos_active_operators::exists_for_session(&mut *tx, session_id).await? {
        return Err(AppError::Conflict("pos.error.pin_own_login"));
    }
    let operator = require_operator(&mut *tx, establishment_id, signed_in_account_id).await?;
    pos_pins::upsert_pin_in(&mut tx, establishment_id, &operator.id, &pin_hash, &now).await?;
    pos_pins::append_event_in(
        &mut tx,
        &Uuid::now_v7().to_string(),
        establishment_id,
        &operator.id,
        OperatorEventKind::PinCreated.as_str(),
        signed_in_account_id,
        &now,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Clears an operator's PIN (and lockout), locking any terminal currently switched to them.
pub async fn clear_pin(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    signed_in_account_id: &str,
    operator_id: &str,
) -> AppResult<()> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    let now = Utc::now().to_rfc3339();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let operator = pos_operators::get_by_id(&mut *tx, establishment_id, operator_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if pos_pins::delete_pin_in(&mut tx, establishment_id, &operator.id).await? {
        pos_pins::append_event_in(
            &mut tx,
            &Uuid::now_v7().to_string(),
            establishment_id,
            &operator.id,
            OperatorEventKind::PinCleared.as_str(),
            signed_in_account_id,
            &now,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Saves the per-establishment idle lock timeout (5 to 60 minutes).
pub async fn save_idle_minutes(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    idle_minutes: i64,
) -> AppResult<i64> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    let valid = validate_idle_minutes(idle_minutes).map_err(AppError::Validation)?;
    pos_pins::upsert_idle_minutes(pool, establishment_id, valid, &Utc::now().to_rfc3339()).await?;
    Ok(valid)
}

/// Verifies an operator PIN and switches (or unlocks) the active operator of this login session.
/// Check order: role (by caller) -> rate limit (by caller) -> lock -> Argon2 outside tx ->
/// recheck inside tx -> commit failure before returning error.
#[allow(clippy::too_many_arguments)]
pub async fn switch_operator(
    pool: &SqlitePool,
    passwords: &PasswordService,
    session_id: &str,
    csrf_token: &str,
    establishment_id: &str,
    signed_in_account_id: &str,
    operator_id: &str,
    submitted_pin: &str,
    now: DateTime<Utc>,
) -> AppResult<SwitchResult> {
    if submitted_pin.is_empty()
        || submitted_pin.len() > 6
        || !submitted_pin.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(AppError::Validation("pos.error.pin_wrong"));
    }

    let op = pos_operators::get_by_id(pool, establishment_id, operator_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let pin_row = pos_pins::get_pin(pool, establishment_id, &op.id).await?;
    if let Some(row) = &pin_row
        && is_locked(row.locked_until.as_deref(), now)
    {
        return Err(AppError::Conflict("pos.error.pin_locked"));
    }
    let verified_hash = pin_row.as_ref().map(|r| r.pin_hash.clone());
    // Always run Argon2id (with dummy hash when no PIN exists) outside any write transaction.
    let valid = passwords
        .verify_password(submitted_pin, verified_hash.as_deref())
        .await?;

    let now_str = now.to_rfc3339();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let Some(op_tx) = pos_operators::get_by_id(&mut *tx, establishment_id, operator_id).await?
    else {
        return Err(AppError::NotFound("error.not_found"));
    };
    let has_role = pos_operators::current_role(&mut *tx, establishment_id, &op_tx.account_id)
        .await?
        .and_then(|raw| MemberRole::parse(&raw))
        .is_some_and(is_pos_role);
    let Some(pin_tx) = pos_pins::get_pin(&mut *tx, establishment_id, &op_tx.id).await? else {
        return Err(AppError::Validation("pos.error.pin_wrong"));
    };
    if is_locked(pin_tx.locked_until.as_deref(), now) {
        return Err(AppError::Conflict("pos.error.pin_locked"));
    }
    if !op_tx.is_active || !has_role || verified_hash.as_deref() != Some(pin_tx.pin_hash.as_str()) {
        return Err(AppError::Validation("pos.error.pin_wrong"));
    }

    if !valid {
        let reset_window = pin_tx.locked_until.is_some()
            || pin_tx.failed_attempts >= MAX_PIN_ATTEMPTS
            || pin_tx
                .first_failed_at
                .as_deref()
                .and_then(parse_utc_timestamp)
                .is_none_or(|first| {
                    now.signed_duration_since(first) >= Duration::minutes(PIN_LOCK_MINUTES)
                });
        let (attempts, first_failed_at) = if reset_window {
            (1, now_str.clone())
        } else {
            (
                pin_tx.failed_attempts + 1,
                pin_tx.first_failed_at.unwrap_or_else(|| now_str.clone()),
            )
        };
        let locked_until = (attempts >= MAX_PIN_ATTEMPTS)
            .then(|| (now + Duration::minutes(PIN_LOCK_MINUTES)).to_rfc3339());
        pos_pins::update_failures_in(
            &mut tx,
            establishment_id,
            &op_tx.id,
            attempts,
            Some(&first_failed_at),
            locked_until.as_deref(),
            &now_str,
        )
        .await?;
        let just_locked = locked_until.is_some();
        if just_locked {
            pos_pins::append_event_in(
                &mut tx,
                &Uuid::now_v7().to_string(),
                establishment_id,
                &op_tx.id,
                OperatorEventKind::Blocked.as_str(),
                signed_in_account_id,
                &now_str,
            )
            .await?;
        }
        // Commit the failure counter (and lock event) BEFORE returning the error.
        tx.commit().await?;
        return Err(if just_locked {
            AppError::Conflict("pos.error.pin_locked")
        } else {
            AppError::Validation("pos.error.pin_wrong")
        });
    }

    pos_pins::reset_failures_in(&mut tx, establishment_id, &op_tx.id, &now_str).await?;
    let existing = pos_active_operators::get(&mut *tx, session_id).await?;
    let switch_id = match existing {
        Some(row) if row.establishment_id == establishment_id && row.operator_id == op_tx.id => {
            pos_active_operators::touch_in(&mut tx, session_id, &now_str).await?;
            row.switch_id
        }
        _ => {
            let new_switch = generate_token_32()?;
            pos_active_operators::upsert_in(
                &mut tx,
                session_id,
                establishment_id,
                &new_switch,
                &op_tx.id,
                &now_str,
            )
            .await?;
            pos_pins::append_event_in(
                &mut tx,
                &Uuid::now_v7().to_string(),
                establishment_id,
                &op_tx.id,
                OperatorEventKind::Switched.as_str(),
                signed_in_account_id,
                &now_str,
            )
            .await?;
            new_switch
        }
    };
    tx.commit().await?;
    Ok(SwitchResult {
        operator_id: op_tx.id,
        token: format!("{csrf_token}.{switch_id}"),
        switch_id,
    })
}
