//! Access resolution for QR Connect dashboard navigation and gating.

use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;
use crate::infrastructure::database::queries::connect_credentials::has_integrations;

#[derive(Debug, Clone, Default)]
pub struct ConnectStaffAccess {
    pub view: bool,
    /// Whether the overview links to the page: Connect can be set up, or something exists to see.
    pub linked: bool,
    pub issue: bool,
    pub revoke: bool,
    pub configure_webhook: bool,
    pub disable_webhook: bool,
}

pub async fn staff_access(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<ConnectStaffAccess> {
    if catalog
        .capability_lifecycle(Capability::ConnectApiUse)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(ConnectStaffAccess::default());
    }
    let today = billing_now().date_naive();
    let check = |op| {
        authorize_with_catalog(
            pool,
            catalog,
            enforcement,
            establishment_id,
            role,
            op,
            today,
        )
    };
    let view = check(Operation::ConnectIntegrationsView).await?.is_ok();
    let issue = check(Operation::ConnectCredentialIssue).await?.is_ok();
    let revoke = check(Operation::ConnectCredentialRevoke).await?.is_ok();
    let configure_webhook = check(Operation::ConnectWebhookConfigure).await?.is_ok();
    let disable_webhook = check(Operation::ConnectWebhookDisable).await?.is_ok();
    let linked =
        view && (issue || configure_webhook || has_integrations(pool, establishment_id).await?);
    Ok(ConnectStaffAccess {
        view,
        linked,
        issue,
        revoke,
        configure_webhook,
        disable_webhook,
    })
}

pub fn module_is_available(catalog: &CommercialCatalog) -> bool {
    catalog
        .capability_lifecycle(Capability::ConnectApiUse)
        .grants()
        != GrantPolicy::Never
}
