//! Cash session page and printable closing report.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use super::actor::PosContext;
use super::counter::map_session_card;
use super::{map_sale_view, resolve_width};
use crate::app::AppState;
use crate::application::pos::access::{may_move_cash, staff_access};
use crate::application::pos::closing::{ClosingReport, MethodReconciliation, load_closing_report};
use crate::domain::account::AccountRole;
use crate::domain::commerce::state_machine::CashSessionState;
use crate::domain::entitlements::MemberRole;
use crate::domain::pos::print::{local_clock_in, short_reference};
use crate::error::{AppError, AppResult};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::infrastructure::database::queries::pos_movements::PosCashMovement;
use crate::infrastructure::database::queries::pos_table_bills::TableBillAttribution;
use crate::infrastructure::database::queries::pos_unattributed::OrderAmount;
use crate::infrastructure::database::queries::{
    kitchen_dispatch, pos_offline_sales, pos_operators, pos_sessions, pos_settings,
};
use crate::rendering::pos::{
    PosMethodView, PosMovementView, PosOrderAmountView, PosReportTemplate, PosSessionTemplate,
    PosSummaryView, PosTableBillView,
};
use crate::rendering::pos_terminal::{PosOperatorBarView, PosPinOperatorOption};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct ReportQuery {
    #[serde(default)]
    width: Option<String>,
}

pub async fn session_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &ctx.tenant.establishment;
    let mut access = staff_access(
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
    let report = load_closing_report(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        &id,
    )
    .await?;
    access.register_movement = may_move_cash(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &report.session,
        ctx.actor.role,
    )
    .await?;
    let open_sessions = if report.session.state == CashSessionState::Open.as_str() {
        Vec::new()
    } else {
        pos_sessions::list_open(&state.pool, &est.id).await?
    };
    let tz = kitchen_dispatch::establishment_time_zone(&state.pool, &est.id).await?;
    let offline_map = pos_offline_sales::sold_at_map_for_session(&state.pool, &est.id, &id).await?;
    let pin_operators = pos_operators::list_pin_operators(&state.pool, &est.id)
        .await?
        .into_iter()
        .map(|op| PosPinOperatorOption {
            id: op.id,
            display_code: op.display_code,
        })
        .collect();
    let can_switch = matches!(
        ctx.tenant.role,
        MemberRole::Owner | MemberRole::Manager | MemberRole::Cashier
    );
    let summary = summary_view(&report);
    let needs_manager_auth = ctx.needs_manager_auth();
    let (jar, flash) = take_flash(jar);
    let tpl = PosSessionTemplate {
        page: PageMeta::new(locale, "pos.session.heading", flash).with_member_role(ctx.tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: ctx.tenant.auth.account.role == AccountRole::Admin,
        active_nav: "pos",
        csrf_token: ctx.tenant.auth.csrf_token,
        pos_token: ctx.token,
        establishment_id: est.id.clone(),
        operator_bar: PosOperatorBarView {
            operator_id: ctx.actor.operator_id,
            operator_code: ctx.actor.operator_code,
            by_pin: ctx.actor.by_pin,
            idle_minutes: ctx.idle_minutes,
            can_switch,
        },
        pin_operators,
        needs_manager_auth,
        access,
        session_ref: short_reference(&report.session.id),
        session_id: report.session.id,
        register_name: report.session.register_name,
        opened_by_code: report.session.opened_by_code,
        state_key: format!("pos.session_state.{}", report.session.state),
        state: report.session.state,
        version: report.session.version,
        movement_key: Uuid::now_v7().to_string(),
        business_date: report.session.business_date,
        close_notes: report.session.close_notes,
        summary,
        movements: report.movements.into_iter().map(map_movement).collect(),
        sales: report
            .sales
            .into_iter()
            .map(|sale| {
                let offline_clock = offline_map
                    .get(&sale.order_id)
                    .and_then(|raw| local_clock_in(raw, &tz))
                    .unwrap_or_default();
                map_sale_view(sale, ctx.actor.role, offline_clock)
            })
            .collect(),
        open_sessions: open_sessions.into_iter().map(map_session_card).collect(),
        attributed_bills: report.attributed_bills.into_iter().map(map_bill).collect(),
        late_payments: map_amounts(report.late_payments),
        unattributed_bills: report
            .unattributed_bills
            .into_iter()
            .map(map_bill)
            .collect(),
        unattributed_payments: map_amounts(report.unattributed_payments),
        unattributed_refunds: map_amounts(report.unattributed_refunds),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn report_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    Path(id): Path<String>,
    Query(query): Query<ReportQuery>,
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
    let settings = pos_settings::get_or_default(&state.pool, &est.id).await?;
    let report = load_closing_report(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        &id,
    )
    .await?;
    let tpl = PosReportTemplate {
        page: PageMeta::new(locale, "pos.report.heading", None),
        brand_name: est.name.clone(),
        printer_width: resolve_width(query.width.as_deref(), &settings.default_printer_width),
        summary: summary_view(&report),
        session_ref: short_reference(&report.session.id),
        session_id: report.session.id,
        register_name: report.session.register_name,
        opened_by_code: report.session.opened_by_code,
        state_key: format!("pos.session_state.{}", report.session.state),
        business_date: report.session.business_date,
        close_notes: report.session.close_notes,
        movements: report.movements.into_iter().map(map_movement).collect(),
        late_payments: map_amounts(report.late_payments),
        unattributed_bills: report
            .unattributed_bills
            .into_iter()
            .map(map_bill)
            .collect(),
        unattributed_payments: map_amounts(report.unattributed_payments),
        unattributed_refunds: map_amounts(report.unattributed_refunds),
    };
    render_html(&tpl, StatusCode::OK)
}

fn summary_view(report: &ClosingReport) -> PosSummaryView {
    let method = |name: &str, values: MethodReconciliation| PosMethodView {
        expected_key: format!("pos.session.expected_{name}"),
        counted_key: format!("pos.report.counted_{name}"),
        difference_key: format!("pos.session.difference_{name}"),
        expected_centavos: values.expected_centavos,
        counted_centavos: values.counted_centavos,
        difference_centavos: values.difference_centavos,
    };
    PosSummaryView {
        opening_float_centavos: report.cash_summary.opening_float_centavos,
        supplies_centavos: report.cash_summary.supplies_centavos,
        withdrawals_centavos: report.cash_summary.withdrawals_centavos,
        cash_gross_centavos: report.cash_summary.cash_gross_centavos,
        cash_change_centavos: report.cash_summary.cash_change_centavos,
        cash_refunds_centavos: report.cash_summary.cash_refunds_centavos,
        cash: method("cash", report.cash),
        pix: method("pix", report.pix),
        card: method("card", report.card),
        sales_count: report.totals.sales_count,
        gross_sales_centavos: report.totals.gross_sales_centavos,
        discount_total_centavos: report.totals.discount_total_centavos,
        refunds_total_centavos: report.totals.refunds_total_centavos,
    }
}

fn map_movement(movement: PosCashMovement) -> PosMovementView {
    PosMovementView {
        kind_key: format!("pos.movement_kind.{}", movement.kind),
        operator_code: movement.operator_code,
        amount_centavos: movement.amount_centavos,
        // Only a supply or withdrawal carries text typed by the operator.
        reason: match movement.kind.as_str() {
            "supply" | "withdrawal" => movement.reason,
            _ => String::new(),
        },
        is_outflow: matches!(movement.kind.as_str(), "withdrawal" | "cash_refund"),
    }
}

fn map_bill(bill: TableBillAttribution) -> PosTableBillView {
    PosTableBillView {
        table_session_id: bill.table_session_id,
        received_centavos: bill.cash_centavos + bill.pix_centavos + bill.card_centavos,
    }
}

fn map_amounts(amounts: Vec<OrderAmount>) -> Vec<PosOrderAmountView> {
    amounts
        .into_iter()
        .map(|entry| PosOrderAmountView {
            order_number: entry.order_number,
            method_key: format!("pos.method.{}", entry.method),
            amount_centavos: entry.amount_centavos,
        })
        .collect()
}
