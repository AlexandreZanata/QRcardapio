//! HTTP handlers for multi-unit management (ADR-019).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use crate::app::AppState;
use crate::application::establishments::CreateEstablishmentInput;
use crate::application::units as service;
use crate::domain::account::AccountRole;
use crate::domain::entitlements::MemberRole;
use crate::domain::establishment::AccentColor;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{AuthContext, TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::middleware::security_headers::no_store;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::rendering::units::{UnitCardView, UnitsTemplate};
use crate::rendering::{PageMeta, render_html};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/dashboard/units", get(units_page).post(add_unit_submit))
        .route("/dashboard/units/switch", post(switch_unit_submit))
        .route("/dashboard/units/copy-menu", post(copy_menu_submit))
        .layer(axum::middleware::from_fn(no_store))
}

#[derive(Deserialize)]
pub struct SwitchUnitForm {
    _csrf: String,
    establishment_id: String,
}

#[derive(Deserialize)]
pub struct AddUnitForm {
    _csrf: String,
    name: String,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    accent_color: String,
}

#[derive(Deserialize)]
pub struct CopyMenuForm {
    _csrf: String,
    source_establishment_id: String,
    target_establishment_id: String,
    #[serde(default)]
    idempotency_key: String,
}

/// Creating a unit and copying a menu hold the write lock and leave permanent rows.
fn check_change_rate(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    state
        .rate_limiters
        .unit_changes_account
        .check_key(&tenant.auth.account.id)
        .map_err(|_| AppError::RateLimited)
}

pub async fn units_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let rows = service::list_units(&state.pool, &tenant.auth.account.id).await?;
    let owned_units: Vec<UnitCardView> = rows
        .iter()
        .filter(|r| r.role == "owner")
        .map(|r| map_unit(r, &tenant.establishment.id))
        .collect();
    let can_add_unit = tenant.role == MemberRole::Owner || !owned_units.is_empty();
    let can_copy_menu = owned_units.len() >= 2;
    let units = rows
        .iter()
        .map(|r| map_unit(r, &tenant.establishment.id))
        .collect();
    let (jar, flash) = take_flash(jar);
    let tpl = UnitsTemplate {
        page: PageMeta::new(locale, "units.page_title", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "units",
        csrf_token: tenant.auth.csrf_token,
        default_accent_color: AccentColor::DEFAULT_HEX,
        can_add_unit,
        can_copy_menu,
        copy_key: Uuid::new_v4().to_string(),
        units,
        owned_units,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

fn map_unit(
    r: &crate::infrastructure::database::queries::units::UnitSummaryRow,
    active_id: &str,
) -> UnitCardView {
    UnitCardView {
        id: r.id.clone(),
        slug: r.slug.clone(),
        name: r.name.clone(),
        role: r.role.clone(),
        is_active: r.id == active_id,
        is_published: r.is_published,
        has_unpublished_changes: r.has_unpublished_changes,
        published_version: r.published_version,
        category_count: r.category_count,
        product_count: r.product_count,
    }
}

pub async fn switch_unit_submit(
    State(state): State<AppState>,
    auth: AuthContext,
    jar: CookieJar,
    Form(form): Form<SwitchUnitForm>,
) -> AppResult<Response> {
    verify_csrf(&auth, &form._csrf)?;
    service::switch_unit(
        &state.pool,
        &auth.session_id,
        &auth.account.id,
        &form.establishment_id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        "/dashboard",
        false,
        "units.flash.switched",
        state.config.cookie_secure,
    ))
}

pub async fn add_unit_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<AddUnitForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    check_change_rate(&state, &tenant)?;
    match service::add_unit(
        &state.pool,
        &tenant.auth.session_id,
        &tenant.auth.account.id,
        CreateEstablishmentInput {
            name: &form.name,
            slug: &form.slug,
            description: &form.description,
            accent_color: &form.accent_color,
        },
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/units",
            false,
            "units.flash.created",
            state.config.cookie_secure,
        )),
        Err(AppError::Forbidden(k)) => Err(AppError::Forbidden(k)),
        Err(err) if err.status_code().is_client_error() => Ok(with_flash_redirect(
            jar,
            "/dashboard/units",
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn copy_menu_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CopyMenuForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    check_change_rate(&state, &tenant)?;
    match service::copy_menu(
        &state.pool,
        &form.source_establishment_id,
        &form.target_establishment_id,
        &tenant.auth.account.id,
        &form.idempotency_key,
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            "/dashboard/units",
            false,
            "units.flash.menu_copied",
            state.config.cookie_secure,
        )),
        Err(AppError::Forbidden(k)) => Err(AppError::Forbidden(k)),
        Err(err) if err.status_code().is_client_error() => Ok(with_flash_redirect(
            jar,
            "/dashboard/units",
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}
