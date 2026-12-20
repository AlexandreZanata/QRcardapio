//! Access resolution for QR Kitchen dashboard links and feature gating.

use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;

#[derive(Debug, Clone, Default)]
pub struct KitchenStaffAccess {
    pub board: bool,
    pub create: bool,
    pub configure: bool,
}

pub async fn staff_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<KitchenStaffAccess> {
    if catalog
        .capability_lifecycle(Capability::KitchenTicketManage)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(KitchenStaffAccess::default());
    }
    let today = billing_now().date_naive();
    let board = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::KitchenTicketProgress,
        today,
    )
    .await?
    .is_ok();
    let create = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::KitchenTicketCreate,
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
        Operation::KitchenStationConfigure,
        today,
    )
    .await?
    .is_ok();
    Ok(KitchenStaffAccess {
        board: board || create || configure,
        create,
        configure,
    })
}
