//! Printable 80 mm / 58 mm table order tickets and the "Print orders" screen with ETag
//! polling, audio alert, and explicit append-only print confirmation.
//! GET handlers never write to the database.

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::{
    Denial, authorize_existing_with_catalog, authorize_with_catalog,
};
use crate::application::tables::access;
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::delivery::schedule::format_scheduled_local;
use crate::domain::entitlements::Operation;
use crate::domain::pos::PrinterWidth;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::kitchen_order_details::{
    pick_locale, pick_opt_locale,
};
use crate::infrastructure::database::queries::table_tickets::{self, TableTicketData};
use crate::infrastructure::database::queries::{kitchen_dispatch, pos_settings};
use crate::infrastructure::security::sha256_hex;
use crate::rendering::tables::{
    TableOrderTicketTemplate, TableTicketAddonView, TableTicketLineView, TableTicketView,
    TablesTicketsTemplate,
};
use crate::rendering::{PageMeta, render_html};

const TICKETS_PATH: &str = "/dashboard/tables/tickets";

#[derive(Deserialize)]
pub struct TicketQuery {
    #[serde(default)]
    width: Option<String>,
}

fn resolve_width(requested: Option<&str>, fallback: &str) -> String {
    requested
        .and_then(PrinterWidth::parse)
        .or_else(|| PrinterWidth::parse(fallback))
        .unwrap_or(PrinterWidth::Mm80)
        .as_str()
        .to_owned()
}

fn map_ticket_view(data: TableTicketData, tz: &str, locale: Locale) -> TableTicketView {
    let h = data.header;
    let placed_label = DateTime::parse_from_rfc3339(&h.placed_at)
        .map(|dt| format_scheduled_local(dt.with_timezone(&Utc), tz, locale))
        .unwrap_or_else(|_| h.placed_at.clone());
    let lines = data
        .items
        .into_iter()
        .map(|it| {
            let halves = data
                .halves
                .get(&it.id)
                .map(|rows| {
                    rows.iter()
                        .map(|r| pick_locale(locale, &r.name, &r.name_en, &r.name_es).to_owned())
                        .collect()
                })
                .unwrap_or_default();
            let addons = data
                .addons
                .get(&it.id)
                .map(|rows| {
                    rows.iter()
                        .map(|a| TableTicketAddonView {
                            name: pick_locale(locale, &a.name, &a.name_en, &a.name_es).to_owned(),
                            quantity: a.quantity,
                        })
                        .collect()
                })
                .unwrap_or_default();
            TableTicketLineView {
                quantity: it.quantity,
                name: pick_locale(locale, &it.name, &it.name_en, &it.name_es).to_owned(),
                variation_name: pick_opt_locale(
                    locale,
                    it.variation_name.as_deref(),
                    it.variation_name_en.as_deref(),
                    it.variation_name_es.as_deref(),
                ),
                halves,
                addons,
                note: it.note,
            }
        })
        .collect();
    let next_copy = h.print_count.saturating_add(1);
    TableTicketView {
        order_id: h.order_id,
        session_id: h.session_id,
        order_number: h.order_number,
        table_label: h.table_label,
        tab_label: h.tab_label,
        placed_label,
        order_note: h.order_note,
        print_count: h.print_count,
        next_copy,
        is_copy: h.print_count >= 1,
        lines,
    }
}

fn push_etag_row(parts: &mut Vec<String>, kind: &str, t: &TableTicketData) {
    let h = &t.header;
    parts.push(format!(
        "{kind}:{}:{}:{}:{}:{}:{}:{}:{}",
        h.order_id,
        h.version,
        h.state,
        h.print_count,
        h.table_label.len(),
        h.table_label,
        h.tab_label.len(),
        h.tab_label,
    ));
}

fn tickets_etag(unprinted: &[TableTicketData], printed: &[TableTicketData], width: &str) -> String {
    let mut parts = Vec::with_capacity(unprinted.len() + printed.len() + 1);
    parts.push(format!("w:{width}"));
    for t in unprinted {
        push_etag_row(&mut parts, "u", t);
    }
    for t in printed {
        push_etag_row(&mut parts, "p", t);
    }
    let hash = sha256_hex(&parts.join("|"));
    format!("\"tt-{}\"", &hash[..24])
}

pub async fn order_ticket_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(order_id): Path<String>,
    Query(query): Query<TicketQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    if !Operation::TablesOrderProgress.permits(tenant.role) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let data = table_tickets::get_ticket(&state.pool, &est.id, &order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let bdate = data
        .header
        .parsed_business_date()
        .unwrap_or_else(|| billing_now().date_naive());
    authorize_existing_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
        Operation::TablesOrderProgress,
        bdate,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;

    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
    let default_width = pos_settings::get_or_default(&state.pool, &est.id)
        .await?
        .default_printer_width;
    let (jar, flash) = take_flash(jar);
    let tpl = TableOrderTicketTemplate {
        page: PageMeta::new(locale, "tables.ticket.heading", flash),
        csrf_token: tenant.auth.csrf_token,
        establishment_name: est.name.clone(),
        printer_width: resolve_width(query.width.as_deref(), &default_width),
        ticket: map_ticket_view(data, &tz, locale),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn tickets_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    headers: HeaderMap,
    Query(query): Query<TicketQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let staff_access = access::staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    if !staff_access.board || !Operation::TablesOrderProgress.permits(tenant.role) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }

    let default_width = pos_settings::get_or_default(&state.pool, &est.id)
        .await?
        .default_printer_width;
    let printer_width = resolve_width(query.width.as_deref(), &default_width);
    let (unprinted_raw, printed_raw) =
        table_tickets::list_open_session_tickets(&state.pool, &est.id).await?;
    let etag = tickets_etag(&unprinted_raw, &printed_raw, &printer_width);
    if headers
        .get(IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }

    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
    let unprinted: Vec<TableTicketView> = unprinted_raw
        .into_iter()
        .map(|d| map_ticket_view(d, &tz, locale))
        .collect();
    let printed: Vec<TableTicketView> = printed_raw
        .into_iter()
        .map(|d| map_ticket_view(d, &tz, locale))
        .collect();
    let mark_all_entries: Vec<String> = unprinted
        .iter()
        .map(|t| format!("{}:{}", t.order_id, t.next_copy))
        .collect();
    let (jar, flash) = take_flash(jar);
    let tpl = TablesTicketsTemplate {
        page: PageMeta::new(locale, "tables.tickets.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "tables",
        csrf_token: tenant.auth.csrf_token,
        printer_width,
        unprinted,
        printed,
        mark_all_entries,
    };
    let mut resp = (jar, render_html(&tpl, StatusCode::OK)?).into_response();
    if let Ok(val) = HeaderValue::from_str(&etag) {
        resp.headers_mut().insert(ETAG, val);
    }
    Ok(resp)
}

fn safe_tickets_return(raw: &str) -> &str {
    let trimmed = raw.trim();
    let (path, width_ok) = match trimmed.split_once('?') {
        Some((p, q)) => (p, matches!(q, "width=58mm" | "width=80mm")),
        None => (trimmed, true),
    };
    if !width_ok {
        return TICKETS_PATH;
    }
    if path == TICKETS_PATH {
        return trimmed;
    }
    if let Some(order_id) = path
        .strip_prefix("/dashboard/tables/orders/")
        .and_then(|rest| rest.strip_suffix("/ticket"))
        && !order_id.is_empty()
        && order_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        trimmed
    } else {
        TICKETS_PATH
    }
}

pub async fn mark_printed_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(fields): Form<Vec<(String, String)>>,
) -> AppResult<Response> {
    let csrf = fields
        .iter()
        .find(|(k, _)| k == "_csrf")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    verify_csrf(&tenant.auth, csrf)?;
    if !Operation::TablesOrderProgress.permits(tenant.role) {
        return Err(AppError::Forbidden("error.permission_denied"));
    }

    let mut entries: Vec<(String, i64)> = Vec::new();
    let mut return_to = "";
    for (k, v) in &fields {
        match k.as_str() {
            "order_entry" => {
                if let Some((oid, copy_raw)) = v.trim().split_once(':')
                    && !oid.is_empty()
                    && let Ok(copy_num) = copy_raw.parse::<i64>()
                    && copy_num >= 1
                {
                    entries.push((oid.to_owned(), copy_num));
                }
            }
            "return_to" => return_to = v.as_str(),
            _ => {}
        }
    }
    let back = safe_tickets_return(return_to);
    if entries.is_empty() {
        authorize_with_catalog(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &tenant.establishment.id,
            tenant.role,
            Operation::TablesOrderProgress,
            billing_now().date_naive(),
        )
        .await?
        .map_err(Denial::into_error)?;
        return Ok(with_flash_redirect(
            jar,
            back,
            false,
            "tables.tickets.marked",
            state.config.cookie_secure,
        ));
    }

    let ids: Vec<String> = entries.iter().map(|(id, _)| id.clone()).collect();
    let unique_count = ids.iter().collect::<std::collections::BTreeSet<_>>().len();
    let bdates =
        table_tickets::order_business_dates(&state.pool, &tenant.establishment.id, &ids).await?;
    if bdates.len() != unique_count {
        return Err(AppError::NotFound("error.not_found"));
    }
    let today = billing_now().date_naive();
    let earliest = bdates.values().copied().min().unwrap_or(today);
    authorize_existing_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::TablesOrderProgress,
        earliest,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;

    table_tickets::record_prints(
        &state.pool,
        &tenant.establishment.id,
        &tenant.auth.account.id,
        &entries,
        Utc::now(),
    )
    .await?;

    Ok(with_flash_redirect(
        jar,
        back,
        false,
        "tables.tickets.marked",
        state.config.cookie_secure,
    ))
}
