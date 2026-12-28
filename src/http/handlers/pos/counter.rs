//! Counter screen: new sale, cash sessions, recent sales, and setup.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use super::catalog_options::sellable_options;
use super::map_sale_view;
use crate::app::AppState;
use crate::application::pos::access::staff_access;
use crate::domain::account::AccountRole;
use crate::domain::entitlements::MemberRole;
use crate::domain::product::format_price_input;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::infrastructure::database::queries::{
    pos_operators, pos_registers, pos_sales, pos_session_pages, pos_sessions, pos_settings,
};
use crate::rendering::pos::{
    PosCounterTemplate, PosEligibleMemberView, PosOperatorRowView, PosRegisterView,
    PosSessionCardView,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct CounterQuery {
    #[serde(default)]
    q: String,
    sessions_page: Option<String>,
}

pub async fn counter_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<CounterQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }

    let settings = pos_settings::get_or_default(&state.pool, &est.id).await?;
    let registers_db = pos_registers::list(&state.pool, &est.id).await?;
    let operators_db = pos_operators::list(&state.pool, &est.id).await?;
    let eligible_db = pos_operators::list_eligible_members(&state.pool, &est.id).await?;
    let open_db = pos_sessions::list_open(&state.pool, &est.id).await?;
    let sessions_page = query.sessions_page.and_then(|page| page.parse().ok());
    let sessions =
        pos_session_pages::list_page(&state.pool, &est.id, sessions_page.unwrap_or(1)).await?;
    let has_actor_operator =
        pos_operators::get_by_account(&state.pool, &est.id, &tenant.auth.account.id)
            .await?
            .is_some_and(|op| op.is_active);
    let recent_sales_db = pos_sales::list_recent(&state.pool, &est.id, 20).await?;

    let sellable = sellable_options(&state, &est.id, &query.q).await?;

    let (jar, flash) = take_flash(jar);
    let tpl = PosCounterTemplate {
        page: PageMeta::new(locale, "pos.counter.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "pos",
        csrf_token: tenant.auth.csrf_token,
        needs_manager_auth: !matches!(tenant.role, MemberRole::Owner | MemberRole::Manager),
        access,
        discount_threshold: format_price_input(settings.discount_approval_threshold_bps),
        withdrawal_threshold: format_price_input(settings.withdrawal_approval_threshold_centavos),
        default_printer_width: settings.default_printer_width,
        has_actor_operator,
        registers: registers_db
            .into_iter()
            .map(|r| PosRegisterView {
                id: r.id,
                name: r.name,
                is_active: r.is_active,
            })
            .collect(),
        operators: operators_db
            .into_iter()
            .map(|o| PosOperatorRowView {
                id: o.id,
                email: o.email,
                member_role: o.member_role,
                display_code: o.display_code,
                is_active: o.is_active,
            })
            .collect(),
        eligible_members: eligible_db
            .into_iter()
            .map(|m| PosEligibleMemberView {
                account_id: m.account_id,
                email: m.email,
                member_role: m.member_role,
            })
            .collect(),
        open_sessions: open_db.into_iter().map(map_session_card).collect(),
        previous_sessions: (sessions.current > 1).then(|| sessions.current - 1),
        next_sessions: (sessions.current < sessions.pages).then(|| sessions.current + 1),
        recent_sessions: sessions.rows.into_iter().map(map_session_card).collect(),
        products: sellable.products,
        half_options: sellable.half_options,
        addon_groups: sellable.addon_groups,
        catalog_json: sellable.catalog_json,
        recent_sales: recent_sales_db
            .into_iter()
            .map(|s| map_sale_view(s, tenant.role))
            .collect(),
        search_query: query.q,
        idempotency_seed: Uuid::now_v7().to_string(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub(super) fn map_session_card(s: pos_sessions::PosCashSession) -> PosSessionCardView {
    PosSessionCardView {
        id: s.id,
        register_name: s.register_name,
        opened_by_code: s.opened_by_code,
        state_key: format!("pos.session_state.{}", s.state),
        state: s.state,
        version: s.version,
        business_date: s.business_date,
        opening_float_centavos: s.opening_float_centavos,
        opened_at: s.opened_at,
    }
}
