//! Owner/manager kitchen station deactivation, reactivation, and deletion handlers.

use axum::Form;
use axum::extract::{Path, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;

use super::devices::{CsrfForm, ensure_configure};
use crate::app::AppState;
use crate::application::kitchen::devices;
use crate::error::AppResult;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;

pub async fn deactivate_station_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    devices::deactivate_station(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        &station_id,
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

pub async fn activate_station_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    devices::activate_station(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        &station_id,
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

pub async fn delete_station_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(station_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    ensure_configure(&state, &tenant).await?;
    devices::delete_station(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        &station_id,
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
