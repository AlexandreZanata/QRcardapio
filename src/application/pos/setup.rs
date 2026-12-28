//! Setup use cases for QR POS settings, operators, and cash registers.

use chrono::Utc;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::access::authorize_op;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::amounts::check_amount;
use crate::domain::pos::{
    MAX_DISCOUNT_BPS, PrinterWidth, normalize_label, normalize_operator_code,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    pos_active_operators,
    pos_operators::{self, PosOperator},
    pos_registers::{self, PosCashRegister},
    pos_sessions,
    pos_settings::{self, PosSettings},
};
use crate::infrastructure::database::{begin_immediate, commerce_writes};

/// Settings, operators and registers belong to owners and managers. `pos.discount.approve`
/// has no capability, so the module must also be held, unless there is a history to look
/// after: someone who left is still deactivated after the module ended.
pub(super) async fn authorize_setup(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
) -> AppResult<()> {
    let authorize = |operation| {
        authorize_op(
            pool,
            catalog,
            enforcement,
            establishment_id,
            actor_role,
            operation,
        )
    };
    authorize(Operation::PosDiscountApprove).await?;
    if pos_sessions::has_any(pool, establishment_id).await? {
        return Ok(());
    }
    authorize(Operation::PosCashRegisterOpen).await
}

#[allow(clippy::too_many_arguments)]
pub async fn save_settings(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    discount_approval_threshold_bps: i64,
    withdrawal_approval_threshold_centavos: i64,
    default_printer_width: &str,
) -> AppResult<PosSettings> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    if !(0..=MAX_DISCOUNT_BPS).contains(&discount_approval_threshold_bps) {
        return Err(AppError::Validation("pos.error.invalid_threshold"));
    }
    check_amount(withdrawal_approval_threshold_centavos).map_err(AppError::Validation)?;
    let width = PrinterWidth::parse(default_printer_width)
        .ok_or(AppError::Validation("pos.error.invalid_printer_width"))?;
    let now = Utc::now().to_rfc3339();
    pos_settings::upsert(
        pool,
        establishment_id,
        discount_approval_threshold_bps,
        withdrawal_approval_threshold_centavos,
        width.as_str(),
        &now,
    )
    .await
}

pub async fn upsert_operator(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    account_id: &str,
    display_code: &str,
) -> AppResult<PosOperator> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    let code = normalize_operator_code(display_code).map_err(AppError::Validation)?;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let eligible =
        pos_operators::member_has_pos_role(&mut *tx, establishment_id, account_id).await?;
    if !eligible {
        return Err(AppError::NotFound("error.not_found"));
    }
    let operator = pos_operators::upsert_in(
        &mut tx,
        &Uuid::now_v7().to_string(),
        establishment_id,
        account_id,
        &code,
        &now,
    )
    .await
    .map_err(|err| map_unique_conflict(err, "pos.error.operator_code_taken"))?;
    tx.commit().await?;
    Ok(operator)
}

pub async fn toggle_operator(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    operator_id: &str,
) -> AppResult<bool> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    let now = Utc::now().to_rfc3339();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let is_active = pos_operators::toggle_active(&mut *tx, establishment_id, operator_id, &now)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if !is_active {
        pos_active_operators::lock_terminals_of_operator_in(&mut tx, establishment_id, operator_id)
            .await?;
    }
    tx.commit().await?;
    Ok(is_active)
}

pub async fn create_register(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    name: &str,
) -> AppResult<PosCashRegister> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    let clean_name = normalize_label(name, 60, "pos.error.invalid_register_name")
        .map_err(AppError::Validation)?;
    let now = Utc::now().to_rfc3339();
    pos_registers::insert(
        pool,
        &Uuid::now_v7().to_string(),
        establishment_id,
        &clean_name,
        &now,
    )
    .await
    .map_err(|err| map_unique_conflict(err, "pos.error.register_name_taken"))
}

pub async fn toggle_register(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    register_id: &str,
) -> AppResult<bool> {
    authorize_setup(pool, catalog, enforcement, establishment_id, actor_role).await?;
    let now = Utc::now().to_rfc3339();
    pos_registers::toggle_active(pool, establishment_id, register_id, &now)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}

pub(super) fn map_unique_conflict(err: AppError, conflict_key: &'static str) -> AppError {
    if let AppError::Database(sqlx::Error::Database(db_err)) = &err
        && db_err.message().contains("UNIQUE constraint")
    {
        return AppError::Conflict(conflict_key);
    }
    err
}
