//! HTTP endpoints for modular subscription quotes and adding/removing modules on an active plan.

use axum::Json;
use axum::extract::{Path, Query, RawForm, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use super::authorize_tenant;
use crate::app::AppState;
use crate::application::{billing_changes, commercial};
use crate::domain::billing::BillingPlan;
use crate::domain::commercial::{EffectiveMode, OfferRef};
use crate::domain::entitlements::Operation;
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing::{authorize_mutation, billing_environment};
use crate::http::handlers::dashboard::CsrfForm;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::with_flash_redirect;
use crate::i18n::format_price;
use crate::infrastructure::asaas::BILLING_PATH;

#[derive(Deserialize)]
pub struct QuoteQuery {
    #[serde(default)]
    pub offers: String,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Serialize)]
pub struct QuoteLineResponse {
    pub kind: String,
    pub code: String,
    pub name: String,
    pub monthly_centavos: i64,
    pub price_centavos: i64,
    pub formatted_price: String,
}

#[derive(Serialize)]
pub struct QuoteResponse {
    pub cycle: String,
    pub total_centavos: i64,
    pub list_total_centavos: i64,
    pub formatted_total: String,
    pub discount_bps: i64,
    pub lines: Vec<QuoteLineResponse>,
    pub change_kind: Option<String>,
    pub effective_mode: Option<String>,
    pub effective_on: Option<String>,
    pub prorated_delta_centavos: Option<i64>,
    pub formatted_prorated_delta: Option<String>,
}

/// Server-authoritative preview for selecting modules or modifying an active subscription.
pub async fn quote(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<QuoteQuery>,
) -> AppResult<impl IntoResponse> {
    authorize_tenant(&state, &tenant, Operation::ViewBilling).await?;
    let env = billing_environment(&state)?;
    let cycle = if query.plan.is_empty() {
        BillingPlan::Monthly
    } else {
        BillingPlan::from_key(&query.plan)
            .ok_or(AppError::Validation("error.billing_plan_invalid"))?
    };
    let offers = parse_csv_offers(&query.offers)?;
    let requested_mode = if query.mode.is_empty() {
        EffectiveMode::NextRenewal
    } else {
        EffectiveMode::parse(&query.mode).unwrap_or(EffectiveMode::NextRenewal)
    };
    let raw_quote =
        commercial::quote_checkout_with_catalog(&state.commercial_catalog, &offers, cycle)?;
    let today = crate::domain::billing::billing_now().date_naive();
    let has_active = billing_changes::current_summary(
        &state.pool,
        &state.billing,
        env,
        &tenant.establishment.id,
        today,
    )
    .await?
    .is_some();

    let (change_kind, effective_mode, effective_on, prorated_delta) = if has_active {
        match billing_changes::preview_change(
            &state.pool,
            &state.billing,
            &state.commercial_catalog,
            &tenant.establishment.id,
            &offers,
            cycle,
            requested_mode,
        )
        .await
        {
            Ok(change) => (
                Some(change.kind.as_str().to_owned()),
                Some(change.mode.as_str().to_owned()),
                Some(change.effective_on.to_string()),
                Some(change.prorated_delta_centavos),
            ),
            Err(_) => (None, None, None, None),
        }
    } else {
        (None, None, None, None)
    };

    let response = QuoteResponse {
        cycle: raw_quote.cycle.key().to_owned(),
        total_centavos: raw_quote.total_centavos,
        list_total_centavos: raw_quote.list_total_centavos,
        formatted_total: format_price(raw_quote.total_centavos, locale),
        discount_bps: raw_quote.lines.first().map_or(0, |l| l.discount_bps),
        lines: raw_quote
            .lines
            .into_iter()
            .map(|line| QuoteLineResponse {
                kind: line.kind.as_str().to_owned(),
                code: line.code,
                name: line.name,
                monthly_centavos: line.monthly_price_centavos,
                price_centavos: line.price_centavos,
                formatted_price: format_price(line.price_centavos, locale),
            })
            .collect(),
        change_kind,
        effective_mode,
        effective_on,
        prorated_delta_centavos: prorated_delta,
        formatted_prorated_delta: prorated_delta.map(|amount| format_price(amount, locale)),
    };
    Ok((StatusCode::OK, Json(response)))
}

/// Schedules (or initiates immediate prorated upgrade for) a modular subscription change.
pub async fn submit_change(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    RawForm(bytes): RawForm,
) -> AppResult<Response> {
    let pairs = parse_form_pairs(&bytes);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    billing_environment(&state)?;
    authorize_mutation(&state, &tenant).await?;

    let cycle = match first_value(&pairs, "plan") {
        None => BillingPlan::Monthly,
        Some(key) => {
            BillingPlan::from_key(&key).ok_or(AppError::Validation("error.billing_plan_invalid"))?
        }
    };
    let mode = match first_value(&pairs, "mode").as_deref() {
        Some("immediate") => EffectiveMode::Immediate,
        _ => EffectiveMode::NextRenewal,
    };
    let offers = extract_offers_from_pairs(&pairs)?;
    billing_changes::request_change(
        &state.pool,
        &state.billing,
        &state.commercial_catalog,
        billing_changes::ChangeRequest {
            establishment_id: &tenant.establishment.id,
            requested_by_account_id: &tenant.auth.account.id,
            offers: &offers,
            cycle,
            requested_mode: mode,
        },
    )
    .await?;
    let message = if mode == EffectiveMode::Immediate {
        "billing.change_requested_immediate"
    } else {
        "billing.change_scheduled"
    };
    Ok(with_flash_redirect(
        jar,
        BILLING_PATH,
        false,
        message,
        state.config.cookie_secure,
    ))
}

/// Cancels a scheduled next-renewal subscription change before it takes effect.
pub async fn cancel_change(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Path(change_id): Path<String>,
    axum::Form(form): axum::Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    billing_environment(&state)?;
    authorize_mutation(&state, &tenant).await?;
    billing_changes::cancel_change(
        &state.pool,
        &state.billing,
        &state.commercial_catalog,
        &tenant.establishment.id,
        &change_id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        BILLING_PATH,
        false,
        "billing.change_cancelled",
        state.config.cookie_secure,
    ))
}

pub(crate) fn parse_form_pairs(bytes: &[u8]) -> Vec<(String, String)> {
    let Ok(body) = std::str::from_utf8(bytes) else {
        return Vec::new();
    };
    body.split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(part), String::new()),
        })
        .collect()
}

pub(crate) fn first_value(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty())
}

pub(crate) fn extract_offers_from_pairs(pairs: &[(String, String)]) -> AppResult<Vec<OfferRef>> {
    let mut raw_values = Vec::new();
    for (k, v) in pairs {
        if k == "offer" || k == "offers" {
            for item in v.split(',') {
                let trimmed = item.trim();
                if !trimmed.is_empty() {
                    raw_values.push(trimmed);
                }
            }
        }
    }
    if raw_values.is_empty() {
        return Err(AppError::Validation("error.commercial_offer_invalid"));
    }
    raw_values
        .into_iter()
        .map(commercial::parse_offer)
        .collect()
}

fn parse_csv_offers(raw: &str) -> AppResult<Vec<OfferRef>> {
    let items: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return Err(AppError::Validation("error.commercial_offer_invalid"));
    }
    items.into_iter().map(commercial::parse_offer).collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
