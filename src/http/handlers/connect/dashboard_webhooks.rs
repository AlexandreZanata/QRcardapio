//! Dashboard POST handlers for QR Connect outbound webhook endpoints.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum_extra::extract::CookieJar;
use chrono::Utc;

use super::dashboard::{PAGE_PATH, form_id, render_credentials_page};
use crate::app::AppState;
use crate::application::connect::access::staff_access;
use crate::application::connect::webhooks::{self, CreateWebhookInput};
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;
use crate::rendering::FlashMessage;
use crate::rendering::connect::OneTimeSecretView;

pub async fn create_webhook_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    let label = first_value(&pairs, "label").unwrap_or_default();
    let url = first_value(&pairs, "url").unwrap_or_default();
    let event_types: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "event_types")
        .map(|(_, v)| v.clone())
        .collect();

    match webhooks::create_endpoint(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        state.connect_webhook_key.as_ref(),
        state.connect_resolver.as_ref(),
        false,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        CreateWebhookInput {
            form_id: form_id(&pairs),
            label: &label,
            url: &url,
            event_types: &event_types,
        },
        Utc::now(),
    )
    .await
    {
        Ok(created) => {
            let one_time = OneTimeSecretView {
                heading_key: "connect.secret.webhook_once",
                label: created.label,
                secret: created.signing_secret,
            };
            render_credentials_page(
                &state,
                locale,
                &tenant,
                Some(FlashMessage {
                    is_error: false,
                    key: "connect.flash.webhook_created".to_owned(),
                }),
                Some(one_time),
                StatusCode::CREATED,
            )
            .await
        }
        Err(err @ AppError::Validation(_))
        | Err(err @ AppError::Conflict(_))
        | Err(err @ AppError::Unavailable(_)) => Ok(with_flash_redirect(
            jar,
            PAGE_PATH,
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn rotate_webhook_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Path(endpoint_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    // Versions start at 1, so a form without one never matches.
    let expected_version = first_value(&pairs, "secret_version")
        .and_then(|raw| raw.parse().ok())
        .unwrap_or_default();
    match webhooks::rotate_secret(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        state.connect_webhook_key.as_ref(),
        &tenant.establishment.id,
        tenant.role,
        &endpoint_id,
        expected_version,
        Utc::now(),
    )
    .await
    {
        Ok(rotated) => {
            let one_time = OneTimeSecretView {
                heading_key: "connect.secret.webhook_rotated",
                label: rotated.label,
                secret: rotated.signing_secret,
            };
            render_credentials_page(
                &state,
                locale,
                &tenant,
                Some(FlashMessage {
                    is_error: false,
                    key: "connect.flash.webhook_rotated".to_owned(),
                }),
                Some(one_time),
                StatusCode::OK,
            )
            .await
        }
        Err(err @ AppError::Conflict(_)) | Err(err @ AppError::Unavailable(_)) => {
            Ok(with_flash_redirect(
                jar,
                PAGE_PATH,
                true,
                err.i18n_key(),
                state.config.cookie_secure,
            ))
        }
        Err(err) => Err(err),
    }
}

pub async fn enable_webhook_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(endpoint_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    match webhooks::enable_endpoint(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        state.connect_webhook_key.as_ref(),
        state.connect_resolver.as_ref(),
        false,
        &tenant.establishment.id,
        tenant.role,
        &endpoint_id,
        Utc::now(),
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            PAGE_PATH,
            false,
            "connect.flash.webhook_enabled",
            state.config.cookie_secure,
        )),
        Err(err @ AppError::Validation(_)) | Err(err @ AppError::Unavailable(_)) => {
            Ok(with_flash_redirect(
                jar,
                PAGE_PATH,
                true,
                err.i18n_key(),
                state.config.cookie_secure,
            ))
        }
        Err(err) => Err(err),
    }
}

pub async fn disable_webhook_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(endpoint_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    webhooks::disable_endpoint(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &endpoint_id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        false,
        "connect.flash.webhook_disabled",
        state.config.cookie_secure,
    ))
}

pub async fn delete_webhook_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(endpoint_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    webhooks::delete_endpoint(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &endpoint_id,
        Utc::now(),
    )
    .await?;
    // Without the module, the page closes with its last integration.
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        if access.linked {
            PAGE_PATH
        } else {
            "/dashboard"
        },
        false,
        "connect.flash.webhook_deleted",
        state.config.cookie_secure,
    ))
}
