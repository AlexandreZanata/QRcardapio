//! Stripe Payment Links: owner actions that only exist without a Stripe API key.

use axum::extract::{Form, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;

use crate::app::AppState;
use crate::application::billing;
use crate::error::AppResult;
use crate::http::handlers::billing::{authorize_mutation, billing_environment};
use crate::http::handlers::dashboard::CsrfForm;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::responses::with_flash_redirect;
use crate::infrastructure::asaas::BILLING_PATH;

/// Closes the unpaid Payment Link so the owner can choose another billing cycle.
pub async fn discard(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    billing_environment(&state)?;
    authorize_mutation(&state, &tenant).await?;
    let discarded =
        billing::discard_link_checkout(&state.pool, &state.billing, &tenant.establishment.id)
            .await?;
    Ok(with_flash_redirect(
        jar,
        BILLING_PATH,
        !discarded,
        if discarded {
            "billing.checkout_discarded"
        } else {
            "billing.status_verifying"
        },
        state.config.cookie_secure,
    ))
}
