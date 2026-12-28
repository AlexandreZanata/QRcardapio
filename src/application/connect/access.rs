//! Access resolution for QR Connect dashboard navigation and gating.

use sqlx::SqlitePool;

use crate::application::entitlements::{
    Enforcement, authorize_with_catalog, resolve_capability_with_catalog,
};
use crate::domain::billing::billing_now;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::AppResult;
use crate::infrastructure::database::queries::connect_automations::has_automations;
use crate::infrastructure::database::queries::connect_credentials::has_integrations;
use crate::infrastructure::database::queries::connect_external_orders::has_external_orders;

#[derive(Debug, Clone, Default)]
pub struct ConnectStaffAccess {
    pub view: bool,
    /// Whether the credentials page opens: the establishment holds Connect, or has integrations from before.
    pub linked: bool,
    /// Whether the external orders page opens: role permits progress and Connect is active or past external orders exist.
    pub orders_linked: bool,
    /// Whether the automations page opens: view and Connect active or existing automations remain.
    pub automations_linked: bool,
    pub issue: bool,
    pub revoke: bool,
    pub configure_webhook: bool,
    pub disable_webhook: bool,
    pub manage_automations: bool,
    pub disable_automations: bool,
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
    let manage_automations = check(Operation::ConnectAutomationManage).await?.is_ok();
    let disable_automations = check(Operation::ConnectAutomationDisable).await?.is_ok();
    let entitled = resolve_capability_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        Capability::ConnectApiUse,
        today,
    )
    .await?
    .is_allowed();
    let linked = view && (entitled || has_integrations(pool, establishment_id).await?);
    let orders_linked = Operation::ConnectOrderProgress.permits(role)
        && (entitled || has_external_orders(pool, establishment_id).await?);
    let automations_linked = view && (entitled || has_automations(pool, establishment_id).await?);
    Ok(ConnectStaffAccess {
        view,
        linked,
        orders_linked,
        automations_linked,
        issue,
        revoke,
        configure_webhook,
        disable_webhook,
        manage_automations,
        disable_automations,
    })
}

pub fn module_is_available(catalog: &CommercialCatalog) -> bool {
    catalog
        .capability_lifecycle(Capability::ConnectApiUse)
        .grants()
        != GrantPolicy::Never
}
