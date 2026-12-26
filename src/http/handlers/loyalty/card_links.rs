use axum::Form;
use axum::extract::{Path, State};
use axum::http::HeaderValue;
use axum::http::header::{CACHE_CONTROL, HeaderName, REFERRER_POLICY};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::board::render_wallet_page;
use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::loyalty::card as card_app;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;
use crate::rendering::FlashMessage;
use crate::rendering::loyalty::IssuedCardLinkView;
use crate::seo::normalized_base_url;

const X_ROBOTS_TAG: HeaderName = HeaderName::from_static("x-robots-tag");

#[derive(Deserialize)]
pub struct CardLinkForm {
    _csrf: String,
}

pub async fn create_card_link_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(wallet_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CardLinkForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyPointsCredit,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let back = format!("/dashboard/loyalty/wallets/{wallet_id}");
    match card_app::create_card_link(
        &state.pool,
        &tenant.establishment.id,
        &wallet_id,
        &tenant.auth.account.id,
    )
    .await
    {
        Ok(issued) => {
            let base = normalized_base_url(&state.config.public_base_url);
            let url = format!("{base}/f/{}", issued.raw_token);
            let qr_svg = crate::qr::generate_inline_svg(&url)?;
            let mut response = render_wallet_page(
                &state,
                locale,
                tenant,
                &wallet_id,
                None,
                Some(IssuedCardLinkView { url, qr_svg }),
                Some(FlashMessage {
                    is_error: false,
                    key: "loyalty_card.flash.link_created".to_owned(),
                }),
                jar,
            )
            .await?;
            let headers = response.headers_mut();
            headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
            headers.insert(X_ROBOTS_TAG, HeaderValue::from_static("noindex, nofollow"));
            Ok(response)
        }
        Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            &back,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn revoke_card_link_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(wallet_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CardLinkForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let today = billing_now().date_naive();
    let credit = authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyPointsCredit,
        today,
    )
    .await?;
    if credit.is_err() {
        authorize_with_catalog(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &tenant.establishment.id,
            tenant.role,
            Operation::LoyaltyPointsReverse,
            today,
        )
        .await?
        .map_err(|d| d.into_error())?;
    }

    let back = format!("/dashboard/loyalty/wallets/{wallet_id}");
    card_app::revoke_card_link(&state.pool, &tenant.establishment.id, &wallet_id).await?;
    Ok(with_flash_redirect(
        jar,
        &back,
        false,
        "loyalty_card.flash.link_revoked",
        state.config.cookie_secure,
    ))
}
