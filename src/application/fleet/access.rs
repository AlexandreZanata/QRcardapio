//! Access resolution for QR Fleet dashboard links and courier PWA gating.

use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;

#[derive(Debug, Clone, Default)]
pub struct FleetStaffAccess {
    pub board: bool,
    pub register: bool,
    pub assign: bool,
    pub manage_couriers: bool,
    pub courier_pwa: bool,
}

pub async fn staff_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<FleetStaffAccess> {
    if catalog
        .capability_lifecycle(Capability::FleetDeliveryCreate)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(FleetStaffAccess::default());
    }
    let today = billing_now().date_naive();
    let register = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::FleetDeliveryRegister,
        today,
    )
    .await?
    .is_ok();
    let assign = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::FleetDeliveryAssign,
        today,
    )
    .await?
    .is_ok();
    let manage_couriers = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::FleetCourierManage,
        today,
    )
    .await?
    .is_ok();
    let complete = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::FleetDeliveryComplete,
        today,
    )
    .await?
    .is_ok();
    let is_manager = matches!(role, MemberRole::Owner | MemberRole::Manager);
    Ok(FleetStaffAccess {
        board: is_manager && (register || assign || manage_couriers || complete),
        register,
        assign,
        manage_couriers,
        courier_pwa: role == MemberRole::Courier && complete,
    })
}
