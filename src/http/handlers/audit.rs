//! Owner-only audit history handler (`GET /dashboard/audit`, `audit.view`).

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;

use super::authorize_tenant;
use crate::app::AppState;
use crate::application::audit::{AuditPageFilter, load_page};
use crate::domain::account::AccountRole;
use crate::domain::entitlements::Operation;
use crate::error::AppResult;
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::rendering::audit::{
    AuditTemplate, build_action_options, build_actor_options, group_entries_by_day,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize, Default)]
pub struct AuditQueryParams {
    #[serde(rename = "type")]
    pub action: Option<String>,
    pub person: Option<String>,
    pub before: Option<String>,
}

pub async fn audit_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<AuditQueryParams>,
) -> AppResult<Response> {
    authorize_tenant(&state, &tenant, Operation::ViewAudit).await?;

    let data = load_page(
        &state.pool,
        &tenant.establishment.id,
        AuditPageFilter {
            action: query.action.as_deref(),
            person: query.person.as_deref(),
            before: query.before.as_deref(),
        },
    )
    .await?;

    let selected_action_str = data
        .selected_action
        .map(|a| a.as_str().to_owned())
        .unwrap_or_default();
    let selected_person_str = data.selected_person.clone().unwrap_or_default();
    let has_filters = !selected_action_str.is_empty() || !selected_person_str.is_empty();

    let older_url = data.next_cursor.as_ref().map(|cursor| {
        let mut params = Vec::new();
        if !selected_action_str.is_empty() {
            params.push(format!("type={}", url_encode(&selected_action_str)));
        }
        if !selected_person_str.is_empty() {
            params.push(format!("person={}", url_encode(&selected_person_str)));
        }
        params.push(format!("before={}", url_encode(&cursor.encode())));
        format!("/dashboard/audit?{}", params.join("&"))
    });

    let me = &tenant.auth.account.id;
    let tpl = AuditTemplate {
        page: PageMeta::new(locale, "audit.page_title", None).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "settings",
        csrf_token: tenant.auth.csrf_token,
        action_options: build_action_options(locale, data.selected_action),
        actor_options: build_actor_options(
            &data.actors,
            data.selected_person.as_deref(),
            me,
            locale,
        ),
        days: group_entries_by_day(&data.rows, &data.time_zone, me, locale),
        selected_action: selected_action_str,
        selected_person: selected_person_str,
        has_filters,
        older_url,
    };
    render_html(&tpl, StatusCode::OK)
}

fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}
