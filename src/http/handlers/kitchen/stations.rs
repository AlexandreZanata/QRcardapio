use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::devices::render_settings_page;
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::stations::{self, StationInput};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::error::AppResult;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

#[derive(Deserialize)]
pub struct SectorForm {
    _csrf: String,
    name: String,
    #[serde(default)]
    position: i64,
}

#[derive(Deserialize)]
pub struct StationForm {
    _csrf: String,
    name: String,
    #[serde(default)]
    sector_id: String,
    #[serde(default)]
    is_default: Option<String>,
    #[serde(default = "default_warn")]
    delay_warn_minutes: i64,
    #[serde(default = "default_critical")]
    delay_critical_minutes: i64,
    #[serde(default)]
    position: i64,
}

fn default_warn() -> i64 {
    15
}

fn default_critical() -> i64 {
    25
}

#[derive(Deserialize)]
pub struct RoutingForm {
    _csrf: String,
    station_id: String,
    #[serde(default)]
    product_id: String,
    #[serde(default)]
    category_id: String,
}

#[derive(Deserialize)]
pub struct StaffForm {
    _csrf: String,
    email: String,
}

async fn ensure_configure(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenStationConfigure,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    Ok(())
}

pub async fn settings_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    ensure_configure(&state, &tenant).await?;
    let (jar, flash) = take_flash(jar);
    let page =
        render_settings_page(&state, locale, tenant, flash, None, None, StatusCode::OK).await?;
    Ok(axum::response::IntoResponse::into_response((jar, page)))
}

pub async fn create_sector_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<SectorForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::create_sector(
        &state.pool,
        &tenant.establishment.id,
        &form.name,
        form.position,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn delete_sector_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::delete_sector(&state.pool, &tenant.establishment.id, &id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn create_station_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<StationForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    let station_id = stations::create_station(
        &state.pool,
        StationInput {
            establishment_id: &tenant.establishment.id,
            sector_id: Some(&form.sector_id),
            name: &form.name,
            is_default: form.is_default.is_some(),
            delay_warn_minutes: form.delay_warn_minutes,
            delay_critical_minutes: form.delay_critical_minutes,
            position: form.position,
        },
    )
    .await?;
    state
        .kitchen_revisions
        .set(&tenant.establishment.id, &station_id, 1);
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn set_default_station_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::set_default_station(&state.pool, &tenant.establishment.id, &id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn create_routing_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<RoutingForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::upsert_routing_rule(
        &state.pool,
        &tenant.establishment.id,
        &form.station_id,
        Some(&form.product_id),
        Some(&form.category_id),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn delete_routing_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::delete_routing_rule(&state.pool, &tenant.establishment.id, &id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn assign_staff_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<StaffForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::assign_kitchen_operator(&state.pool, &tenant.establishment.id, &form.email).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}

pub async fn remove_staff_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(account_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    stations::remove_kitchen_operator(&state.pool, &tenant.establishment.id, &account_id).await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard/kitchen/settings",
        false,
        "kitchen.flash.saved",
        state.config.cookie_secure,
    ))
}
