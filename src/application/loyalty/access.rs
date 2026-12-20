//! Access resolution for QR Loyalty dashboard navigation and gating.

use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;

#[derive(Debug, Clone, Default)]
pub struct LoyaltyStaffAccess {
    pub board: bool,
    pub credit: bool,
    pub debit: bool,
    pub reverse: bool,
    pub configure: bool,
    pub redeem: bool,
    pub export: bool,
}

pub async fn staff_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<LoyaltyStaffAccess> {
    if catalog
        .capability_lifecycle(Capability::LoyaltyPointsManage)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(LoyaltyStaffAccess::default());
    }
    let today = billing_now().date_naive();
    let credit = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::LoyaltyPointsCredit,
        today,
    )
    .await?
    .is_ok();
    let debit = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::LoyaltyPointsDebit,
        today,
    )
    .await?
    .is_ok();
    let reverse = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::LoyaltyPointsReverse,
        today,
    )
    .await?
    .is_ok();
    let configure = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::LoyaltyRewardConfigure,
        today,
    )
    .await?
    .is_ok();
    let redeem = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::LoyaltyRewardRedeem,
        today,
    )
    .await?
    .is_ok();
    let export = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ExportData,
        today,
    )
    .await?
    .is_ok();
    let board = credit || debit || reverse || configure || redeem;
    Ok(LoyaltyStaffAccess {
        board,
        credit,
        debit,
        reverse,
        configure,
        redeem,
        export,
    })
}
