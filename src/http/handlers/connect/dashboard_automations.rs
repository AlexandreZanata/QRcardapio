//! Dashboard SSR handlers for QR Connect automations (`/dashboard/integrations/automations`).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use uuid::Uuid;

use super::dashboard::form_id;
use super::dashboard_automations_view::{default_form_state, render_page};
use crate::app::AppState;
use crate::application::connect::access::{module_is_available, staff_access};
use crate::application::connect::automations::{self, CreateAutomationInput};
use crate::application::entitlements::authorize_with_catalog;
use crate::domain::billing::billing_now;
use crate::domain::connect::automations::AutomationRecipe;
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};

pub(super) const PAGE_PATH: &str = "/dashboard/integrations/automations";

pub async fn automations_page(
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
    if !access.automations_linked {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let (jar, flash) = take_flash(jar);
    let html = render_page(
        &state,
        locale,
        &tenant,
        flash,
        default_form_state(),
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    Ok((jar, html).into_response())
}

pub async fn create_automation_submit(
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
    // Permission check runs before validation so unauthorized roles always receive 403.
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::ConnectAutomationManage,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| denial.into_error())?;

    let recipe = first_value(&pairs, "recipe").unwrap_or_default();
    let amount = first_value(&pairs, "amount").unwrap_or_default();
    let trigger_event = first_value(&pairs, "trigger_event");
    let endpoint_id = first_value(&pairs, "webhook_endpoint_id");
    let submitted_form_id = form_id(&pairs);

    if recipe == AutomationRecipe::WebhookAbove.as_str() {
        authorize_with_catalog(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &tenant.establishment.id,
            tenant.role,
            Operation::ConnectWebhookConfigure,
            billing_now().date_naive(),
        )
        .await?
        .map_err(|denial| denial.into_error())?;
    }

    match automations::create_automation(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        &tenant.auth.account.id,
        tenant.role,
        CreateAutomationInput {
            form_id: submitted_form_id,
            recipe: &recipe,
            trigger_event: trigger_event.as_deref(),
            amount_raw: Some(&amount),
            webhook_endpoint_id: endpoint_id.as_deref(),
        },
        Utc::now(),
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            PAGE_PATH,
            false,
            "connect.automations.flash.created",
            state.config.cookie_secure,
        )),
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => {
            let mut form = default_form_state();
            let err_key = err.i18n_key();
            let fid = if err_key == "connect.automations.error.already_created" {
                Uuid::now_v7().to_string()
            } else {
                submitted_form_id
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| Uuid::now_v7().to_string())
            };
            match recipe.as_str() {
                "webhook_above" => {
                    form.webhook_form_id = fid;
                    form.webhook_amount = amount;
                    form.webhook_error_key = Some(err_key);
                    form.webhook_amount_error =
                        err_key == "connect.automations.error.invalid_amount";
                    form.webhook_event_error = err_key == "connect.automations.error.invalid_event";
                    form.webhook_endpoint_error = matches!(
                        err_key,
                        "connect.automations.error.endpoint_required"
                            | "connect.automations.error.endpoint_missing"
                            | "connect.automations.error.endpoint_already_subscribed"
                    );
                }
                "complete_pickup_on_payment" => {
                    form.complete_form_id = fid;
                    form.complete_error_key = Some(err_key);
                }
                _ => {
                    form.accept_form_id = fid;
                    form.accept_amount = amount;
                    form.accept_error_key = Some(err_key);
                    form.accept_amount_error =
                        err_key == "connect.automations.error.invalid_amount";
                }
            }
            render_page(
                &state,
                locale,
                &tenant,
                None,
                form,
                endpoint_id.as_deref(),
                trigger_event.as_deref(),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await
        }
        Err(err) => Err(err),
    }
}

pub async fn enable_automation_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(automation_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    automations::enable_automation(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &automation_id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        false,
        "connect.automations.flash.enabled",
        state.config.cookie_secure,
    ))
}

pub async fn disable_automation_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(automation_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    automations::disable_automation(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &automation_id,
        Utc::now(),
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        PAGE_PATH,
        false,
        "connect.automations.flash.disabled",
        state.config.cookie_secure,
    ))
}

pub async fn delete_automation_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(automation_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    automations::delete_automation(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &automation_id,
        Utc::now(),
    )
    .await?;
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
        if access.automations_linked {
            PAGE_PATH
        } else {
            "/dashboard"
        },
        false,
        "connect.automations.flash.deleted",
        state.config.cookie_secure,
    ))
}
