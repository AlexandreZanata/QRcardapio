use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::stations::{self, StationInput};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::error::AppResult;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::{list_categories_for_est, list_products_for_est};
use crate::rendering::kitchen::{
    KitchenSettingsTemplate, KitchenStaffView, RoutingRuleView, SectorOptionView, StationCardView,
};
use crate::rendering::{PageMeta, render_html};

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
    let est_id = &tenant.establishment.id;
    let sectors = stations::list_sectors(&state.pool, est_id).await?;
    let station_rows = stations::list_stations(&state.pool, est_id).await?;
    let rules = stations::list_routing_rules(&state.pool, est_id).await?;
    let products = list_products_for_est(&state.pool, est_id).await?;
    let categories = list_categories_for_est(&state.pool, est_id).await?;
    let staff = stations::list_staff(&state.pool, est_id).await?;
    let (jar, flash) = take_flash(jar);

    let tpl = KitchenSettingsTemplate {
        page: PageMeta::new(locale, "kitchen.settings.heading", flash),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "kitchen",
        csrf_token: tenant.auth.csrf_token,
        sectors: sectors
            .into_iter()
            .map(|s| SectorOptionView {
                id: s.id,
                name: s.name,
                position: s.position,
            })
            .collect(),
        stations: station_rows
            .into_iter()
            .map(|s| StationCardView {
                id: s.id,
                name: s.name,
                sector_name: s.sector_name,
                is_default: s.is_default != 0,
                delay_warn_minutes: s.delay_warn_minutes,
                delay_critical_minutes: s.delay_critical_minutes,
                queued: 0,
                in_progress: 0,
                ready: 0,
            })
            .collect(),
        rules: rules
            .into_iter()
            .map(|r| {
                let (target_kind_key, target_name) = if r.product_id.is_some() {
                    ("kitchen.routing.product", r.product_name)
                } else {
                    ("kitchen.routing.category", r.category_name)
                };
                RoutingRuleView {
                    id: r.id,
                    station_name: r.station_name,
                    target_kind_key,
                    target_name,
                }
            })
            .collect(),
        products: products.into_iter().map(|p| (p.id, p.name)).collect(),
        categories: categories.into_iter().map(|c| (c.id, c.name)).collect(),
        staff: staff
            .into_iter()
            .map(|s| KitchenStaffView {
                account_id: s.account_id,
                email: s.email,
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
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
    stations::create_station(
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
