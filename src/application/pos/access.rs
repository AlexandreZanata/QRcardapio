//! Access resolution, lifecycle gate, and server-side manager re-authentication for QR POS.

use chrono::NaiveDate;
use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};

use crate::application::entitlements::{
    Denial, Enforcement, authorize_existing_with_catalog, authorize_with_catalog,
};
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::Actor;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::pos_operators::{self, PosOperator};
use crate::infrastructure::database::queries::pos_sessions::{self, PosCashSession};
use crate::infrastructure::security::PasswordService;

#[derive(Debug, Clone, Default)]
pub struct PosStaffAccess {
    pub board: bool,
    pub register_sale: bool,
    pub open_session: bool,
    pub register_movement: bool,
    pub close_session: bool,
    pub reopen_session: bool,
    pub cancel_sale: bool,
    pub refund_sale: bool,
    pub approve_discount: bool,
    pub adjust_stock: bool,
    pub export: bool,
}

pub fn module_grants_allowed(catalog: &CommercialCatalog) -> bool {
    catalog
        .capability_lifecycle(Capability::PosSaleCreate)
        .grants()
        != GrantPolicy::Never
}

pub fn ensure_module_available(catalog: &CommercialCatalog) -> AppResult<()> {
    if module_grants_allowed(catalog) {
        Ok(())
    } else {
        Err(AppError::Forbidden("error.module_unavailable"))
    }
}

pub async fn authorize_op(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    operation: Operation,
) -> AppResult<()> {
    ensure_module_available(catalog)?;
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        operation,
        billing_now().date_naive(),
    )
    .await?
    .map(|_| ())
    .map_err(Denial::into_error)
}

pub async fn authorize_existing_op(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    operation: Operation,
    started_on: NaiveDate,
) -> AppResult<()> {
    ensure_module_available(catalog)?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        operation,
        started_on,
        billing_now().date_naive(),
    )
    .await?
    .map(|_| ())
    .map_err(Denial::into_error)
}

pub async fn staff_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<PosStaffAccess> {
    if !module_grants_allowed(catalog) {
        return Ok(PosStaffAccess::default());
    }
    let today = billing_now().date_naive();
    let check = |op| {
        let pool = pool.clone();
        let catalog = catalog.clone();
        let est_id = establishment_id.to_owned();
        async move {
            Ok::<bool, AppError>(
                authorize_with_catalog(&pool, &catalog, enforcement, &est_id, role, op, today)
                    .await?
                    .is_ok(),
            )
        }
    };
    let register_sale = check(Operation::PosSaleRegister).await?;
    let open_session = check(Operation::PosCashRegisterOpen).await?;
    let register_movement = check(Operation::PosCashMovementRegister).await?;
    let close_session = check(Operation::PosCashRegisterClose).await?;
    let reopen_session = check(Operation::PosCashSessionReopen).await?;
    let cancel_sale = check(Operation::PosSaleCancel).await?;
    let refund_sale = check(Operation::PosSaleRefund).await?;
    let approve_discount = check(Operation::PosDiscountApprove).await?;
    let adjust_stock = check(Operation::PosStockAdjust).await?;
    let export = check(Operation::ExportData).await?;

    // The operations that finish old work need no capability, so by themselves they say
    // nothing about the module. They open the panel only where there is work to finish.
    let holds_module = register_sale || open_session || register_movement || adjust_stock;
    let finishes = close_session || reopen_session || cancel_sale || refund_sale;
    let board = holds_module || (finishes && pos_sessions::has_any(pool, establishment_id).await?);

    Ok(PosStaffAccess {
        board,
        register_sale,
        open_session,
        register_movement,
        close_session,
        reopen_session,
        cancel_sale,
        refund_sale,
        approve_discount,
        adjust_stock,
        export,
    })
}

/// Whether the role may still move cash in a session. Unlike `staff_access`, this counts a
/// session opened before the module expired.
pub async fn may_move_cash(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    session: &PosCashSession,
    role: MemberRole,
) -> AppResult<bool> {
    match authorize_existing_op(
        pool,
        catalog,
        enforcement,
        &session.establishment_id,
        role,
        Operation::PosCashMovementRegister,
        session_started_on(session)?,
    )
    .await
    {
        Ok(()) => Ok(true),
        Err(AppError::Forbidden(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn session_started_on(session: &PosCashSession) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(&session.business_date, "%Y-%m-%d")
        .map_err(|_| AppError::Internal("invalid stored session business_date".into()))
}

/// Active operator profile of the signed-in member. Drawer movements are always attributed
/// to the person who made them.
pub(super) async fn require_operator<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<PosOperator> {
    pos_operators::get_by_account(executor, establishment_id, account_id)
        .await?
        .filter(|operator| operator.is_active)
        .ok_or(AppError::Validation("pos.error.operator_required"))
}

pub const fn member_to_actor(role: MemberRole) -> Actor {
    match role {
        MemberRole::Owner => Actor::Owner,
        MemberRole::Manager => Actor::Manager,
        MemberRole::Cashier => Actor::Cashier,
        MemberRole::Waiter => Actor::Waiter,
        MemberRole::KitchenOperator => Actor::KitchenOperator,
        MemberRole::Courier => Actor::Courier,
    }
}

/// Exact current role of `account_id` inside the establishment for the order/payment ledger,
/// which validates `has_member_role(est, account, actor)`. Permission stays gated by the
/// effective (lower) role via `authorize_op`.
pub(super) async fn ledger_actor_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Actor> {
    let role = pos_operators::current_role(&mut **tx, establishment_id, account_id)
        .await?
        .and_then(|raw| MemberRole::parse(&raw))
        .ok_or(AppError::Forbidden("error.forbidden"))?;
    Ok(member_to_actor(role))
}

/// Resolves manager/owner approval for restricted actions (discount above threshold,
/// 100% discount, withdrawal above threshold). Never trusts a client-supplied flag.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_manager_approval(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    passwords: &PasswordService,
    establishment_id: &str,
    actor_account_id: &str,
    actor_role: MemberRole,
    approver_email: Option<&str>,
    approver_password: Option<&str>,
    err_key: &'static str,
) -> AppResult<String> {
    if Operation::PosDiscountApprove.permits(actor_role) {
        authorize_op(
            pool,
            catalog,
            enforcement,
            establishment_id,
            actor_role,
            Operation::PosDiscountApprove,
        )
        .await?;
        return Ok(actor_account_id.to_owned());
    }

    let email = approver_email
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(AppError::Forbidden(err_key))?;
    let approver = pos_operators::member_approver_role(pool, establishment_id, email).await?;
    // A Google sign-up has no password to check. Only an owner or manager of this
    // establishment gets this answer, so it says nothing about any other e-mail.
    if approver
        .as_ref()
        .is_some_and(|(_, hash, _)| hash.is_empty())
    {
        return Err(AppError::Forbidden("pos.error.approver_without_password"));
    }
    let password = approver_password
        .filter(|s| !s.is_empty())
        .ok_or(AppError::Forbidden(err_key))?;

    // An unknown approver costs the same Argon2id check as a wrong password.
    let stored_hash = approver.as_ref().map(|(_, hash, _)| hash.as_str());
    let valid = passwords.verify_password(password, stored_hash).await?;
    let Some((approver_id, _, role)) = approver.filter(|_| valid) else {
        return Err(AppError::Forbidden(err_key));
    };
    let approver_role = MemberRole::parse(&role).ok_or(AppError::Forbidden(err_key))?;
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        approver_role,
        Operation::PosDiscountApprove,
    )
    .await?;
    Ok(approver_id)
}
