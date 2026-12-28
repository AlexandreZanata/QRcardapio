//! Dashboard SSR handlers for QR Connect credentials page and credential mutations.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::app::AppState;
use crate::application::connect::access::{module_is_available, staff_access};
use crate::application::connect::credentials::{self, IssueCredentialInput};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_date;
use crate::domain::connect::{ConnectScope, WEBHOOK_EVENTS};
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Locale;
use crate::infrastructure::connect::webhook_origin;
use crate::infrastructure::database::queries::{
    connect_credentials, connect_deliveries, connect_logs, connect_webhooks,
};
use crate::rendering::connect::{
    ConnectCredentialsTemplate, CredentialView, DeliveryLogView, EventOptionView,
    OneTimeSecretView, RequestLogView, ScopeOptionView, WebhookEndpointView,
};
use crate::rendering::{FlashMessage, PageMeta, render_html};

pub(super) const PAGE_PATH: &str = "/dashboard/integrations/credentials";

pub async fn credentials_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    if !module_is_available(&state.commercial_catalog) {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    // `view` survives expiry, so alone it would also open the page to those who never had the module.
    if !access.linked {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let (jar, flash) = take_flash(jar);
    let html =
        render_credentials_page(&state, locale, &tenant, flash, None, StatusCode::OK).await?;
    Ok((jar, html).into_response())
}

pub async fn issue_credential_submit(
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
    let expires_on = first_value(&pairs, "expires_on");
    let scopes: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "scopes")
        .map(|(_, v)| v.clone())
        .collect();

    match credentials::issue_credential(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        IssueCredentialInput {
            form_id: form_id(&pairs),
            label: &label,
            scopes: &scopes,
            expires_on: expires_on.as_deref(),
        },
        Utc::now(),
    )
    .await
    {
        Ok(issued) => {
            let one_time = OneTimeSecretView {
                heading_key: "connect.secret.credential_once",
                label: issued.label,
                secret: issued.plaintext_secret,
            };
            render_credentials_page(
                &state,
                locale,
                &tenant,
                Some(FlashMessage {
                    is_error: false,
                    key: "connect.flash.credential_issued".to_owned(),
                }),
                Some(one_time),
                StatusCode::CREATED,
            )
            .await
        }
        Err(err @ AppError::Validation(_)) | Err(err @ AppError::Conflict(_)) => {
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

/// The hidden id of a creation form. A page opened before it existed sends none.
pub(super) fn form_id(pairs: &[(String, String)]) -> Option<Uuid> {
    first_value(pairs, "form_id").and_then(|raw| Uuid::parse_str(&raw).ok())
}

pub async fn revoke_credential_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(credential_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    credentials::revoke_credential(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        &credential_id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        false,
        "connect.flash.credential_revoked",
        state.config.cookie_secure,
    ))
}

/// The day of a stored instant in the billing offset.
fn billing_day(rfc3339: &str) -> Option<String> {
    let at = DateTime::parse_from_rfc3339(rfc3339).ok()?;
    Some(billing_date(at.to_utc()).to_string())
}

pub(super) async fn render_credentials_page(
    state: &AppState,
    locale: Locale,
    tenant: &TenantContext,
    flash: Option<FlashMessage>,
    one_time_secret: Option<OneTimeSecretView>,
    status: StatusCode,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    let now = Utc::now();
    let credentials = connect_credentials::list_for_est(&state.pool, &est.id)
        .await?
        .into_iter()
        .map(|(row, scopes)| {
            let expired =
                crate::domain::connect::is_credential_expired(row.expires_at.as_deref(), now);
            let status_key = if row.revoked_at.is_some() {
                "connect.status.revoked"
            } else if expired {
                "connect.status.expired"
            } else {
                "connect.status.active"
            };
            CredentialView {
                id: row.id,
                label: row.label,
                prefix: row.prefix,
                last4: row.last4,
                scopes,
                status_key,
                is_active: row.revoked_at.is_none() && !expired,
                expires_on: row.expires_at.as_deref().and_then(billing_day),
                last_used_at: row.last_used_at,
            }
        })
        .collect();

    let webhooks = connect_webhooks::list_for_est(&state.pool, &est.id)
        .await?
        .into_iter()
        .map(|row| WebhookEndpointView {
            event_types: serde_json::from_str(&row.event_types_json).unwrap_or_default(),
            id: row.id,
            label: row.label,
            // A path may carry a token, which only those who manage webhooks need to see.
            url: if access.disable_webhook {
                row.url
            } else {
                webhook_origin(&row.url)
            },
            secret_version: row.secret_version,
            enabled: row.enabled == 1,
            disabled_reason_key: row.disabled_reason.map(|reason| match reason.as_str() {
                "repeated_failures" => "connect.disabled.repeated_failures",
                _ => "connect.disabled.manual",
            }),
            consecutive_failures: row.consecutive_failures,
            last_delivery_at: row.last_delivery_at,
            last_status_code: row.last_status_code,
        })
        .collect();

    let request_logs = connect_logs::list_recent_for_est(&state.pool, &est.id, 50)
        .await?
        .into_iter()
        .map(|row| RequestLogView {
            credential_label: row.credential_label,
            method: row.method,
            route_template: row.route_template,
            status_code: row.status_code,
            reason_code: row.reason_code,
            latency_ms: row.latency_ms,
            request_id: row.request_id,
            created_at: row.created_at,
        })
        .collect();

    let delivery_logs = connect_deliveries::list_recent_for_est(&state.pool, &est.id, 50)
        .await?
        .into_iter()
        .map(|row| DeliveryLogView {
            event_type: row.event_type,
            event_id: row.event_id,
            status_key: match row.status.as_str() {
                "delivered" => "connect.delivery.delivered",
                "dead_letter" => "connect.delivery.dead_letter",
                "in_flight" => "connect.delivery.in_flight",
                _ => "connect.delivery.pending",
            },
            attempts: row.attempts,
            last_status_code: row.last_status_code,
            last_error_code: row.last_error_code,
            created_at: row.created_at,
        })
        .collect();

    let read_scope_options = ConnectScope::READ
        .into_iter()
        .map(|s| ScopeOptionView {
            value: s.as_str(),
            label_key: s.i18n_key(),
            hint_key: s.hint_i18n_key(),
        })
        .collect();
    let write_scope_options = ConnectScope::WRITE
        .into_iter()
        .map(|s| ScopeOptionView {
            value: s.as_str(),
            label_key: s.i18n_key(),
            hint_key: s.hint_i18n_key(),
        })
        .collect();
    let event_options = WEBHOOK_EVENTS
        .into_iter()
        .map(|ev| EventOptionView { value: ev.as_str() })
        .collect();

    let tpl = ConnectCredentialsTemplate {
        page: PageMeta::new(locale, "connect.page.title", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "connect",
        csrf_token: tenant.auth.csrf_token.clone(),
        credential_form_id: Uuid::now_v7().to_string(),
        webhook_form_id: Uuid::now_v7().to_string(),
        can_issue: access.issue,
        can_revoke: access.revoke,
        can_configure_webhook: access.configure_webhook,
        can_disable_webhook: access.disable_webhook,
        can_view_orders: access.orders_linked,
        can_view_automations: access.automations_linked,
        webhook_key_configured: state.connect_webhook_key.is_some(),
        one_time_secret,
        read_scope_options,
        write_scope_options,
        event_options,
        credentials,
        webhooks,
        request_logs,
        delivery_logs,
    };
    render_html(&tpl, status)
}
