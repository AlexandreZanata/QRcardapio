//! Staff SSR page and actions for QR Connect external orders (`/dashboard/integrations/orders`).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{Duration, Utc};

use crate::app::AppState;
use crate::application::connect::access::{module_is_available, staff_access};
use crate::application::connect::external_orders_staff;
use crate::domain::account::AccountRole;
use crate::domain::connect::writes::EXTERNAL_ORDER_RETENTION_DAYS;
use crate::domain::entitlements::MemberRole;
use crate::domain::pos::print::local_time_label;
use crate::domain::product::parse_price_centavos;
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{first_value, parse_form_pairs};
use crate::http::handlers::notifications;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::{format_price, pick_localized_text};
use crate::infrastructure::database::queries::connect_external_orders;
use crate::rendering::connect::{
    ConnectExternalOrdersTemplate, ExternalOrderCardView, ExternalOrderItemView,
};
use crate::rendering::{PageMeta, render_html};

const ORDERS_PATH: &str = "/dashboard/integrations/orders";

pub async fn orders_page(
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
    if !access.orders_linked {
        return Err(AppError::Forbidden("error.permission_denied"));
    }

    let since = (Utc::now() - Duration::days(EXTERNAL_ORDER_RETENTION_DAYS)).to_rfc3339();
    let (orders, items, options) = connect_external_orders::list_recent_for_dashboard(
        &state.pool,
        &tenant.establishment.id,
        &since,
    )
    .await?;
    let can_manage_flow = matches!(tenant.role, MemberRole::Owner | MemberRole::Manager);
    let can_reject = matches!(
        tenant.role,
        MemberRole::Owner | MemberRole::Manager | MemberRole::Cashier
    );

    let cards = orders
        .into_iter()
        .map(|row| {
            let item_views = items
                .iter()
                .filter(|it| it.order_id == row.order_id)
                .map(|it| {
                    let options_summary = options
                        .iter()
                        .filter(|opt| opt.order_item_id == it.id)
                        .map(|opt| {
                            let name =
                                pick_localized_text(locale, &opt.name, &opt.name_en, &opt.name_es);
                            format!("{}x {name}", opt.quantity)
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let variation = it.variation_name.as_deref().map(|v| {
                        pick_localized_text(
                            locale,
                            v,
                            it.variation_name_en.as_deref().unwrap_or(""),
                            it.variation_name_es.as_deref().unwrap_or(""),
                        )
                        .to_owned()
                    });
                    ExternalOrderItemView {
                        quantity: it.quantity,
                        name: pick_localized_text(locale, &it.name, &it.name_en, &it.name_es)
                            .to_owned(),
                        variation,
                        options_summary,
                        note: it.note.clone(),
                    }
                })
                .collect();
            let is_terminal = matches!(row.state.as_str(), "completed" | "rejected" | "cancelled");
            let payment_refunded = row.payment_refunded_centavos.unwrap_or(0);
            let payment_refund_due = row.payment_refund_due_centavos.unwrap_or(0);
            let payment_refundable = row
                .payment_amount_centavos
                .is_some_and(|amount| amount.saturating_sub(payment_refunded) > 0);
            let can_confirm_payment = !matches!(row.state.as_str(), "rejected" | "cancelled")
                && row.payment_state.as_deref() == Some("pending")
                && row.payment_id.is_some()
                && row.payment_version.is_some();
            let can_refund = can_manage_flow
                && matches!(
                    row.payment_state.as_deref(),
                    Some("confirmed" | "partially_refunded")
                )
                && payment_refundable
                && row.payment_id.is_some()
                && row.payment_version.is_some();
            let placed_at_display =
                local_time_label(&row.placed_at, locale).unwrap_or_else(|| row.placed_at.clone());
            ExternalOrderCardView {
                state_key: order_state_key(&row.state),
                fulfillment_key: fulfillment_key(&row.fulfillment),
                payment_method_key: row.payment_method.as_deref().map(payment_method_key),
                payment_state_key: row.payment_state.as_deref().map(payment_state_key),
                total_display: format_price(row.total_centavos, locale),
                payment_amount_display: row
                    .payment_amount_centavos
                    .map(|amount| format_price(amount, locale)),
                payment_refunded_display: (payment_refunded > 0)
                    .then(|| format_price(payment_refunded, locale)),
                payment_refund_due_centavos: payment_refund_due,
                payment_refund_due_display: (payment_refund_due > 0)
                    .then(|| format_price(payment_refund_due, locale)),
                payment_change_for_display: row
                    .payment_change_for_centavos
                    .map(|amount| format_price(amount, locale)),
                can_accept: row.state == "placed",
                can_reject: row.state == "placed" && can_reject,
                can_prepare: row.state == "accepted" && can_manage_flow,
                can_ready: matches!(row.state.as_str(), "accepted")
                    || (row.state == "preparing" && can_manage_flow),
                can_complete: row.state == "ready",
                can_cancel: matches!(row.state.as_str(), "accepted" | "preparing" | "ready")
                    && can_manage_flow,
                can_confirm_payment,
                can_refund,
                is_terminal,
                order_id: row.order_id,
                order_number: row.order_number,
                version: row.version,
                placed_at: row.placed_at,
                placed_at_display,
                external_reference: row.external_reference,
                label: row.label,
                note: row.note,
                items: item_views,
                payment_id: row.payment_id,
                payment_method_raw: row.payment_method.unwrap_or_else(|| "cash".to_owned()),
                payment_version: row.payment_version,
            }
        })
        .collect();

    let notifications_enabled = notifications::page_available(&state, &tenant).await?;
    let (jar, flash) = take_flash(jar);
    let tpl = ConnectExternalOrdersTemplate {
        page: PageMeta::new(locale, "connect.orders.page_title", flash)
            .with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "connect",
        csrf_token: tenant.auth.csrf_token,
        can_view_credentials: access.linked,
        can_view_automations: access.automations_linked,
        notifications_enabled,
        orders: cards,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn transition_order_submit(
    State(state): State<AppState>,
    RequestLocale(_locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Path(order_id): Path<String>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    let to = first_value(&pairs, "to").unwrap_or_default();
    let expected_version = first_value(&pairs, "expected_version")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let reason_code = first_value(&pairs, "reason_code").filter(|v| !v.trim().is_empty());

    match external_orders_staff::transition_staff_order(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &order_id,
        &to,
        expected_version,
        reason_code.as_deref(),
        Utc::now(),
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            ORDERS_PATH,
            false,
            "connect.orders.flash_updated",
            state.config.cookie_secure,
        )),
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => Ok(with_flash_redirect(
            jar,
            ORDERS_PATH,
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn confirm_payment_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path((order_id, payment_id)): Path<(String, String)>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    let method = first_value(&pairs, "method").unwrap_or_default();
    let expected_version = first_value(&pairs, "expected_version")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);

    match external_orders_staff::confirm_staff_payment(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &order_id,
        &payment_id,
        &method,
        expected_version,
        Utc::now(),
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            ORDERS_PATH,
            false,
            "connect.orders.flash_paid",
            state.config.cookie_secure,
        )),
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => Ok(with_flash_redirect(
            jar,
            ORDERS_PATH,
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn refund_payment_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path((order_id, payment_id)): Path<(String, String)>,
    body: Bytes,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&body);
    verify_csrf(
        &tenant.auth,
        first_value(&pairs, "_csrf").as_deref().unwrap_or(""),
    )?;
    let amount_raw = first_value(&pairs, "amount").unwrap_or_default();
    let amount_centavos = match parse_price_centavos(&amount_raw) {
        Ok(value) => value,
        Err(err) => {
            return Ok(with_flash_redirect(
                jar,
                ORDERS_PATH,
                true,
                err.i18n_key(),
                state.config.cookie_secure,
            ));
        }
    };
    let reason_code = first_value(&pairs, "reason_code").unwrap_or_default();
    let expected_version = first_value(&pairs, "expected_version")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);

    match external_orders_staff::refund_staff_payment(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &order_id,
        &payment_id,
        expected_version,
        amount_centavos,
        &reason_code,
        Utc::now(),
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            ORDERS_PATH,
            false,
            "connect.orders.flash_refunded",
            state.config.cookie_secure,
        )),
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => Ok(with_flash_redirect(
            jar,
            ORDERS_PATH,
            true,
            err.i18n_key(),
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

fn order_state_key(state: &str) -> &'static str {
    match state {
        "placed" => "connect.orders.state_placed",
        "accepted" => "connect.orders.state_accepted",
        "preparing" => "connect.orders.state_preparing",
        "ready" => "connect.orders.state_ready",
        "completed" => "connect.orders.state_completed",
        "rejected" => "connect.orders.state_rejected",
        "cancelled" => "connect.orders.state_cancelled",
        _ => "connect.orders.state_placed",
    }
}

fn fulfillment_key(raw: &str) -> &'static str {
    match raw {
        "delivery" => "connect.orders.fulfillment_delivery",
        _ => "connect.orders.fulfillment_pickup",
    }
}

fn payment_method_key(raw: &str) -> &'static str {
    match raw {
        "cash" => "connect.orders.method_cash",
        "card_on_delivery" => "connect.orders.method_card",
        "pix_on_delivery" => "connect.orders.method_pix",
        _ => "connect.orders.method_cash",
    }
}

fn payment_state_key(raw: &str) -> &'static str {
    match raw {
        "confirmed" => "connect.orders.payment_confirmed",
        "refunded" => "connect.orders.payment_refunded",
        "partially_refunded" => "connect.orders.payment_partially_refunded",
        "cancelled" => "connect.orders.payment_cancelled",
        _ => "connect.orders.payment_pending",
    }
}
