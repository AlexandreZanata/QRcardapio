//! Payout period filter view and owner-only CSV export for QR Fleet.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::fleet::{couriers, payout_export};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::fleet::dispatch::payout_period_bounds_utc;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::TenantContext;
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::i18n::format_price;
use crate::infrastructure::database::queries::{
    business_hours, fleet_deliveries, fleet_payout_export,
};
use crate::rendering::fleet::{
    BalanceRowView, CourierOptionView, FleetPayoutsTemplate, PayoutEntryView, PayoutPeriodTotalView,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Debug, Default, Deserialize)]
pub struct PayoutFilterQuery {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub courier_id: String,
}

fn clean_opt(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn encode_query_part(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            let hi = char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0');
            let lo = char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0');
            out.push(hi.to_ascii_uppercase());
            out.push(lo.to_ascii_uppercase());
        }
    }
    out
}

pub async fn payouts_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<PayoutFilterQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    if !matches!(tenant.role, MemberRole::Owner | MemberRole::Manager) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let est_id = &tenant.establishment.id;
    let tz = business_hours::load(&state.pool, est_id)
        .await?
        .settings
        .time_zone;
    let from_opt = clean_opt(&query.from);
    let to_opt = clean_opt(&query.to);
    let courier_opt = clean_opt(&query.courier_id);
    let (from_utc, to_utc_exclusive) = payout_period_bounds_utc(from_opt, to_opt, &tz)?;

    let balances = fleet_deliveries::list_payout_balances(&state.pool, est_id).await?;
    let totals = fleet_payout_export::list_period_totals(
        &state.pool,
        est_id,
        from_utc.as_deref(),
        to_utc_exclusive.as_deref(),
        courier_opt,
    )
    .await?;
    let has_filter = from_opt.is_some() || to_opt.is_some() || courier_opt.is_some();
    let entries = fleet_payout_export::list_filtered_entries(
        &state.pool,
        est_id,
        from_utc.as_deref(),
        to_utc_exclusive.as_deref(),
        courier_opt,
        if has_filter { 200 } else { 50 },
    )
    .await?;
    let courier_rows = couriers::list_couriers(&state.pool, est_id).await?;
    let (jar, flash) = take_flash(jar);

    let mut qparts = Vec::new();
    if let Some(f) = from_opt {
        qparts.push(format!("from={}", encode_query_part(f)));
    }
    if let Some(t) = to_opt {
        qparts.push(format!("to={}", encode_query_part(t)));
    }
    if let Some(c) = courier_opt {
        qparts.push(format!("courier_id={}", encode_query_part(c)));
    }
    let export_query = if qparts.is_empty() {
        String::new()
    } else {
        format!("?{}", qparts.join("&"))
    };

    let tpl = FleetPayoutsTemplate {
        page: PageMeta::new(locale, "fleet.payouts.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "fleet",
        csrf_token: tenant.auth.csrf_token,
        can_export: tenant.role == MemberRole::Owner,
        filter_from: from_opt.unwrap_or("").to_owned(),
        filter_to: to_opt.unwrap_or("").to_owned(),
        filter_courier_id: courier_opt.unwrap_or("").to_owned(),
        export_query,
        balances: balances
            .into_iter()
            .map(|b| BalanceRowView {
                courier_id: b.courier_id,
                display_name: b.display_name,
                balance_formatted: format_price(b.balance_centavos, locale),
            })
            .collect(),
        period_totals: totals
            .into_iter()
            .map(|t| PayoutPeriodTotalView {
                display_name: t.display_name,
                fees_formatted: format_price(t.fees_centavos, locale),
                adjustments_formatted: format_price(t.adjustments_centavos, locale),
                settlements_formatted: format_price(t.settlements_centavos, locale),
                reversals_formatted: format_price(t.reversals_centavos, locale),
                net_formatted: format_price(t.net_centavos, locale),
            })
            .collect(),
        entries: entries
            .into_iter()
            .map(|e| PayoutEntryView {
                id: e.entry_id,
                courier_name: e.courier_name,
                kind: e.kind,
                amount_formatted: format_price(e.amount_centavos, locale),
                order_number: e.order_number,
                external_reference: e.external_reference,
                note: e.note,
                created_at: e.created_at,
            })
            .collect(),
        couriers: courier_rows
            .into_iter()
            .map(|c| CourierOptionView {
                id: c.id,
                display_name: c.display_name,
                phone: c.phone,
                vehicle_kind: c.vehicle_kind,
                availability: c.availability,
                fee_formatted: format_price(c.fee_per_delivery_centavos, locale),
                is_active: c.is_active != 0,
                account_linked: c.account_id.is_some(),
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn export_payouts_csv(
    State(state): State<AppState>,
    tenant: TenantContext,
    Query(query): Query<PayoutFilterQuery>,
) -> AppResult<Response> {
    // Check permission before validating query parameters.
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::ExportData,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let est_id = &tenant.establishment.id;
    let tz = business_hours::load(&state.pool, est_id)
        .await?
        .settings
        .time_zone;
    let (from_utc, to_utc_exclusive) =
        payout_period_bounds_utc(clean_opt(&query.from), clean_opt(&query.to), &tz)?;
    let rows = fleet_payout_export::list_export_rows(
        &state.pool,
        est_id,
        from_utc.as_deref(),
        to_utc_exclusive.as_deref(),
        clean_opt(&query.courier_id),
    )
    .await?;
    let csv = payout_export::render_payouts_csv(&rows);
    Ok((
        [
            (CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                CONTENT_DISPOSITION,
                "attachment; filename=\"fleet-payouts.csv\"",
            ),
            (CACHE_CONTROL, "no-store"),
        ],
        csv,
    )
        .into_response())
}
