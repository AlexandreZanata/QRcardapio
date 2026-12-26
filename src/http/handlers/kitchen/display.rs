use axum::Form;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::display_view::{
    StationBoardPartialParams, can_toggle_availability, member_to_actor, render_board_page,
    render_member_display_page, render_station_board_partial,
};
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::tickets::{self, ManualTicketInput, TransitionItemInput};
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::PreparationState;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct ManualTicketForm {
    _csrf: String,
    station_id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    notes: String,
    item_name: String,
    #[serde(default = "default_qty")]
    quantity: i64,
    #[serde(default)]
    item_notes: String,
    #[serde(default)]
    priority: i64,
}

fn default_qty() -> i64 {
    1
}

#[derive(Deserialize)]
pub struct TransitionItemForm {
    _csrf: String,
    to: String,
    version: i64,
}

async fn ensure_progress(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenTicketProgress,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

async fn ensure_create(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenTicketCreate,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

pub async fn board_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    render_board_page(&state, locale, tenant, jar).await
}

pub async fn display_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    ensure_progress(&state, &tenant).await?;
    render_member_display_page(&state, locale, tenant, &station_id, jar).await
}

/// Conditional polling endpoint: returns `304 Not Modified` from memory when unchanged.
pub async fn display_board_partial(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    headers: HeaderMap,
) -> AppResult<Response> {
    ensure_progress(&state, &tenant).await?;
    let est_id = tenant.establishment.id.clone();
    let can_avail = can_toggle_availability(&state, &est_id, tenant.role).await?;
    render_station_board_partial(
        &state,
        locale,
        &headers,
        StationBoardPartialParams {
            establishment_id: est_id,
            station_id: station_id.clone(),
            actor: member_to_actor(tenant.role),
            include_cancel: true,
            can_avail,
            csrf_token: tenant.auth.csrf_token,
            action_prefix: "/dashboard/kitchen",
            return_to: format!("/dashboard/kitchen/display/{station_id}"),
        },
    )
    .await
}

pub async fn create_ticket_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ManualTicketForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_create(&state, &tenant).await?;
    tickets::create_manual_ticket(
        &state.pool,
        &state.kitchen_revisions,
        ManualTicketInput {
            establishment_id: &tenant.establishment.id,
            station_id: &form.station_id,
            label: &form.label,
            notes: &form.notes,
            item_name: &form.item_name,
            quantity: form.quantity,
            item_notes: &form.item_notes,
            priority: form.priority,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &format!("/dashboard/kitchen/display/{}", form.station_id),
        false,
        "kitchen.flash.ticket_created",
        state.config.cookie_secure,
    ))
}

pub async fn transition_item_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(item_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<TransitionItemForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_progress(&state, &tenant).await?;
    let to_state: PreparationState = form
        .to
        .parse()
        .map_err(|_| AppError::Validation("kitchen.error.state_conflict"))?;
    let station_id = tickets::transition_item(
        &state.pool,
        &state.kitchen_revisions,
        TransitionItemInput {
            establishment_id: &tenant.establishment.id,
            item_id: &item_id,
            to_state,
            expected_version: form.version,
            actor: member_to_actor(tenant.role),
            actor_account_id: Some(&tenant.auth.account.id),
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &format!("/dashboard/kitchen/display/{station_id}"),
        false,
        "kitchen.flash.item_updated",
        state.config.cookie_secure,
    ))
}

pub async fn acknowledge_alert_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(alert_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_progress(&state, &tenant).await?;
    let station_id = tickets::acknowledge_alert(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        &alert_id,
        &tenant.auth.account.id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        &format!("/dashboard/kitchen/display/{station_id}"),
        false,
        "kitchen.flash.alert_ack",
        state.config.cookie_secure,
    ))
}
