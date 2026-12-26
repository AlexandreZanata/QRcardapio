//! Access resolution for QR Tables dashboard links and feature gating.

use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;
use crate::infrastructure::database::queries::tables;

#[derive(Debug, Clone, Default)]
pub struct TablesStaffAccess {
    pub board: bool,
    pub settings: bool,
}

pub async fn staff_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<TablesStaffAccess> {
    let settings = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSettingsManage,
        billing_now().date_naive(),
    )
    .await?
    .is_ok();

    if catalog
        .capability_lifecycle(Capability::TablesSessionManage)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(TablesStaffAccess {
            board: false,
            settings: false,
        });
    }

    let today = billing_now().date_naive();
    let can_open = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSessionOpen,
        today,
    )
    .await?
    .is_ok();
    let can_close = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesBillClose,
        today,
    )
    .await?
    .is_ok();
    let has_tables = !tables::list_tables(pool, establishment_id)
        .await?
        .is_empty();
    Ok(TablesStaffAccess {
        // Open bills can still be settled after the grant ends, so the roles that close them keep
        // the board; every action keeps its own check.
        board: can_open
            || can_close
            || (has_tables && (settings || Operation::TablesBillClose.permits(role))),
        settings,
    })
}
