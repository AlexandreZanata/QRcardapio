//! Member handler for the kitchen sold-out toggle (`kitchen.product.availability`).

use axum::Form;
use axum::extract::{Path, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::kitchen::availability::{self, AvailabilityContext, AvailabilityRequest};
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;

#[derive(Deserialize)]
pub struct AvailabilityForm {
    pub _csrf: String,
    pub available: String,
    #[serde(default)]
    pub return_to: String,
}

pub(crate) fn parse_available_flag(raw: &str) -> AppResult<bool> {
    match raw.trim() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(AppError::Validation("kitchen.error.invalid_availability")),
    }
}

fn safe_kitchen_return_to(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed == "/dashboard/kitchen/dispatch" {
        return "/dashboard/kitchen/dispatch";
    }
    if let Some(rest) = trimmed.strip_prefix("/dashboard/kitchen/display/")
        && !rest.is_empty()
        && !rest.contains('/')
        && !rest.contains('\\')
        && !rest.contains("..")
        && !rest.contains('?')
        && !rest.contains('#')
    {
        return trimmed;
    }
    "/dashboard/kitchen"
}

pub async fn member_availability_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(product_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<AvailabilityForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::KitchenProductAvailability,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;

    let desired = parse_available_flag(&form.available)?;
    let outcome = availability::set_product_availability(
        AvailabilityContext {
            pool: &state.pool,
            config: &state.config,
            locks: &state.publish_locks,
            revisions: &state.kitchen_revisions,
            catalog: &state.commercial_catalog,
            enforcement: state.billing.enforcement(),
        },
        AvailabilityRequest {
            establishment_id: &tenant.establishment.id,
            product_id: &product_id,
            desired,
            actor: Some(crate::domain::audit::Actor::member(&tenant.auth.account.id)),
        },
    )
    .await?;
    let target = safe_kitchen_return_to(&form.return_to);
    Ok(with_flash_redirect(
        jar,
        target,
        false,
        outcome.flash_key(),
        state.config.cookie_secure,
    ))
}
