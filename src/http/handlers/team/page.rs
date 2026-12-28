//! View-model assembly and SSR rendering for `/dashboard/team`.

use axum::http::StatusCode;
use axum::response::Response;

use super::authorize;
use crate::app::AppState;
use crate::application::{fleet, team as service};
use crate::domain::account::AccountRole;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::team::{
    InvitableRole, MAX_PENDING_INVITATIONS, can_manage_role, manageable_roles,
};
use crate::error::AppResult;
use crate::http::middleware::auth::TenantContext;
use crate::i18n::Locale;
use crate::rendering::team::{
    CreatedInviteView, PendingInvitationView, TeamMemberView, TeamTemplate,
};
use crate::rendering::{FlashMessage, PageMeta, render_html};

#[allow(clippy::too_many_arguments)]
pub(super) async fn render_team_page(
    state: &AppState,
    locale: Locale,
    tenant: &TenantContext,
    flash: Option<FlashMessage>,
    selected_role: &str,
    selected_courier_id: &str,
    created_invite: Option<CreatedInviteView>,
    status: StatusCode,
) -> AppResult<Response> {
    let est_id = &tenant.establishment.id;
    let snapshot = service::load_team(&state.pool, est_id).await?;
    let can_manage = authorize(state, tenant, Operation::MembersManage)
        .await
        .is_ok();
    let can_manage_fleet_couriers = fleet::access::staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        est_id,
        tenant.role,
    )
    .await?
    .manage_couriers;
    let can_invite_courier = !snapshot.unlinked_couriers.is_empty();
    let assignable_roles: Vec<String> = manageable_roles(tenant.role)
        .into_iter()
        .filter(|r| *r != InvitableRole::Courier || can_invite_courier)
        .map(|r| r.as_str().to_owned())
        .collect();
    // Default to `waiter` (least-privileged role assignable by both owner and manager) instead of `manager`.
    let selected_role = if assignable_roles.iter().any(|r| r == selected_role) {
        selected_role.to_owned()
    } else if assignable_roles.iter().any(|r| r == "waiter") {
        "waiter".to_owned()
    } else {
        assignable_roles
            .first()
            .cloned()
            .unwrap_or_else(|| "waiter".to_owned())
    };
    let selected_courier_id = if snapshot
        .unlinked_couriers
        .iter()
        .any(|c| c.id == selected_courier_id)
    {
        selected_courier_id.to_owned()
    } else {
        String::new()
    };

    let members = snapshot
        .members
        .into_iter()
        .map(|m| {
            let role_enum = MemberRole::parse(&m.member_role);
            let is_self = m.account_id == tenant.auth.account.id;
            let row_manage = can_manage
                && !is_self
                && role_enum.is_some_and(|r| can_manage_role(tenant.role, r));
            TeamMemberView {
                account_id: m.account_id,
                email: m.email,
                role: m.member_role,
                created_at: m.created_at,
                courier_id: m.courier_id,
                courier_name: m.courier_name,
                is_self,
                can_manage: row_manage,
            }
        })
        .collect();
    let invitations: Vec<PendingInvitationView> = snapshot
        .invitations
        .into_iter()
        .map(|i| {
            let role_enum = InvitableRole::parse(&i.role);
            let can_revoke = can_manage
                && role_enum.is_some_and(|r| can_manage_role(tenant.role, r.into_member_role()));
            PendingInvitationView {
                id: i.id,
                role: i.role,
                label: i.label,
                courier_name: i.courier_name,
                created_at: i.created_at,
                expires_at: i.expires_at,
                can_revoke,
            }
        })
        .collect();
    let pending_count = invitations.len();

    let tpl = TeamTemplate {
        page: PageMeta::new(locale, "team.page_title", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "team",
        csrf_token: tenant.auth.csrf_token.clone(),
        can_manage,
        can_view_audit: Operation::ViewAudit.permits(tenant.role),
        can_invite_courier,
        can_manage_fleet_couriers,
        assignable_roles,
        selected_role,
        selected_courier_id,
        max_pending: MAX_PENDING_INVITATIONS,
        pending_count,
        created_invite,
        members,
        invitations,
        unlinked_couriers: snapshot.unlinked_couriers,
    };
    render_html(&tpl, status)
}
