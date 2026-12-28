//! Printable non-fiscal receipt, reprint counter, thermal ticket, and `data.export` handlers.

use axum::Form;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::actor::PosContext;
use super::{redirect_outcome, resolve_width};
use crate::app::AppState;
use crate::application::pos::access::staff_access;
use crate::application::pos::export::export_pos_data;
use crate::application::pos::receipts::{self, ReceiptLineSnapshot, ReceiptSnapshot};
use crate::domain::pos::non_fiscal_label;
use crate::domain::pos::print::{local_clock_in, local_time_label_in, short_reference};
use crate::error::{AppError, AppResult};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::infrastructure::database::queries::{
    kitchen_dispatch, pos_offline_sales, pos_receipts, pos_sales, pos_settings,
};
use crate::rendering::pos::{PosReceiptTemplate, PosTicketTemplate};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct PrintQuery {
    #[serde(default)]
    width: Option<String>,
    #[serde(default)]
    copy: Option<i64>,
}

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}

pub async fn receipt_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    Path(id): Path<String>,
    Query(query): Query<PrintQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &ctx.tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        ctx.actor.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let receipt = pos_receipts::get(&state.pool, &est.id, &id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let snap: ReceiptSnapshot = serde_json::from_str(&receipt.snapshot_json)
        .map_err(|_| AppError::Internal("invalid stored receipt snapshot".into()))?;
    let settings = pos_settings::get_or_default(&state.pool, &est.id).await?;
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
    let offline_sold_clock =
        pos_offline_sales::get_sold_at_for_order(&state.pool, &est.id, &receipt.order_id)
            .await?
            .and_then(|raw| local_clock_in(&raw, &tz))
            .unwrap_or_default();
    let is_reprint = query.copy.is_some_and(|c| c > 0) || receipt.reprint_count > 0;
    let (jar, flash) = take_flash(jar);
    let tpl = PosReceiptTemplate {
        page: PageMeta::new(locale, "pos.receipt.heading", flash),
        csrf_token: ctx.tenant.auth.csrf_token,
        pos_token: ctx.token,
        receipt_id: receipt.id,
        printer_width: resolve_width(query.width.as_deref(), &settings.default_printer_width),
        establishment_name: snap.establishment_name,
        order_number: snap.order_number,
        receipt_number: receipt.receipt_number,
        operator_code: snap.operator_code,
        session_ref: short_reference(&snap.cash_session_id),
        kind_key: format!("pos.receipt_kind.{}", receipt.kind),
        non_fiscal_label: non_fiscal_label(locale).to_owned(),
        issued_at: local_time_label_in(&receipt.issued_at, &tz, locale)
            .unwrap_or(receipt.issued_at),
        offline_sold_clock,
        is_reprint,
        reprint_count: receipt.reprint_count,
        items_subtotal_centavos: snap.items_subtotal_centavos,
        discount_centavos: snap.discount_centavos,
        total_centavos: snap.total_centavos,
        total_change_centavos: snap.total_change_centavos,
        lines: snap.lines,
        tenders: snap.tenders,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn reprint_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let back = format!("/dashboard/pos/receipts/{id}");
    let result = async {
        ctx.verify(&form._csrf)?;
        let copy_num = receipts::reprint(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            &ctx.tenant.establishment.id,
            ctx.actor.role,
            &id,
        )
        .await?;
        Ok((
            format!("/dashboard/pos/receipts/{id}?copy={copy_num}"),
            "pos.flash.receipt_reprinted",
        ))
    }
    .await;
    redirect_outcome(&state, jar, &back, result)
}

pub async fn ticket_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    Path(order_id): Path<String>,
    Query(query): Query<PrintQuery>,
) -> AppResult<Response> {
    let est = &ctx.tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        ctx.actor.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let sale = pos_sales::get_by_order(&state.pool, &est.id, &order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let items = pos_sales::list_order_items(&state.pool, &est.id, &order_id).await?;
    let settings = pos_settings::get_or_default(&state.pool, &est.id).await?;
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
    let tpl = PosTicketTemplate {
        page: PageMeta::new(locale, "pos.ticket.heading", None),
        printer_width: resolve_width(query.width.as_deref(), &settings.default_printer_width),
        establishment_name: est.name.clone(),
        order_number: sale.order_number,
        operator_code: sale.operator_code,
        issued_at: local_time_label_in(&sale.created_at, &tz, locale).unwrap_or(sale.created_at),
        non_fiscal_label: non_fiscal_label(locale).to_owned(),
        lines: items
            .into_iter()
            .map(|i| ReceiptLineSnapshot {
                name: i.name,
                addons: i.addons,
                quantity: i.quantity,
                unit_price_centavos: i.unit_price_centavos,
                gross_line_centavos: i.line_total_centavos,
                discount_centavos: 0,
                net_line_centavos: i.line_total_centavos,
            })
            .collect(),
    };
    render_html(&tpl, StatusCode::OK)
}

pub async fn export_json(State(state): State<AppState>, ctx: PosContext) -> AppResult<Response> {
    let payload = export_pos_data(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx.tenant.establishment.id,
        ctx.actor.role,
    )
    .await?;
    Ok((StatusCode::OK, Json(payload)).into_response())
}
