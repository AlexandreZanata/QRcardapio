//! Owner-only `data.export` of the POS history: every amount of a closing, a sale and a
//! receipt, with operators shown by their code and no e-mail.

use serde_json::{Value, json};
use sqlx::SqlitePool;

use super::access::authorize_op;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::AppResult;
use crate::infrastructure::database::queries::{
    pos_bill_payments, pos_discarded_sales, pos_movements, pos_offline_sales, pos_pins,
    pos_receipts, pos_refunds, pos_sales, pos_sessions, pos_stock, pos_table_bills, pos_tenders,
};

pub async fn export_pos_data(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
) -> AppResult<Value> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        actor_role,
        Operation::ExportData,
    )
    .await?;
    let sessions = pos_sessions::list_all_for_export(pool, establishment_id).await?;
    let movements = pos_movements::list_all_for_export(pool, establishment_id).await?;
    let receipts = pos_receipts::list_all_for_export(pool, establishment_id).await?;
    let stock_items = pos_stock::list_items(pool, establishment_id).await?;
    let stock_movements =
        pos_stock::list_recent_movements(pool, establishment_id, i64::MAX).await?;
    let sales = pos_sales::list_recent(pool, establishment_id, i64::MAX).await?;

    let tenders = pos_tenders::list_all_for_export(pool, establishment_id).await?;
    let tender_refunds = pos_tenders::list_refunds_for_export(pool, establishment_id).await?;
    let table_bills = pos_table_bills::list_all_for_export(pool, establishment_id).await?;
    let bill_payments = pos_bill_payments::list_all_for_export(pool, establishment_id).await?;
    let bill_refunds = pos_refunds::list_bill_refunds_for_export(pool, establishment_id).await?;
    let pin_idle_minutes = pos_pins::idle_minutes_or_default(pool, establishment_id).await?;
    let operator_events = pos_pins::list_all_events_for_export(pool, establishment_id).await?;
    let discarded_sales = pos_discarded_sales::list_all_for_export(pool, establishment_id).await?;
    let offline_sales = pos_offline_sales::list_all_for_export(pool, establishment_id).await?;

    let sessions_json: Vec<_> = sessions
        .into_iter()
        .map(|s| {
            json!({
                "id": s.id,
                "cash_register_id": s.cash_register_id,
                "opened_by_code": s.opened_by_code,
                "state": s.state,
                "business_date": s.business_date,
                "opening_float_centavos": s.opening_float_centavos,
                "expected_cash_centavos": s.expected_cash_centavos,
                "counted_cash_centavos": s.counted_cash_centavos,
                "difference_cash_centavos": s.difference_cash_centavos,
                "expected_pix_centavos": s.expected_pix_centavos,
                "counted_pix_centavos": s.counted_pix_centavos,
                "difference_pix_centavos": s.difference_pix_centavos,
                "expected_card_centavos": s.expected_card_centavos,
                "counted_card_centavos": s.counted_card_centavos,
                "difference_card_centavos": s.difference_card_centavos,
                "close_notes": s.close_notes,
                "opened_at": s.opened_at,
                "closed_at": s.closed_at,
            })
        })
        .collect();
    let movements_json: Vec<_> = movements
        .into_iter()
        .map(|m| {
            json!({
                "id": m.id,
                "cash_session_id": m.cash_session_id,
                "operator_code": m.operator_code,
                "kind": m.kind,
                "amount_centavos": m.amount_centavos,
                "gross_centavos": m.gross_centavos,
                "change_centavos": m.change_centavos,
                "reason": m.reason,
                "created_at": m.created_at,
            })
        })
        .collect();
    let receipts_json: Vec<_> = receipts
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "order_id": r.order_id,
                "receipt_number": r.receipt_number,
                "kind": r.kind,
                "locale": r.locale,
                "non_fiscal_label": r.non_fiscal_label,
                "reprint_count": r.reprint_count,
                "issued_at": r.issued_at,
                "content": serde_json::from_str::<Value>(&r.snapshot_json).unwrap_or(Value::Null),
            })
        })
        .collect();
    let tenders_json: Vec<_> = tenders
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "order_id": t.order_id,
                "method": t.method,
                "amount_centavos": t.amount_centavos,
                "tendered_centavos": t.tendered_centavos,
                "change_centavos": t.change_centavos,
                "created_at": t.created_at,
            })
        })
        .collect();
    let tender_refunds_json: Vec<_> = tender_refunds
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "order_id": r.order_id,
                "payment_refund_id": r.payment_refund_id,
                "tender_id": r.tender_id,
                "cash_session_id": r.cash_session_id,
                "method": r.method,
                "amount_centavos": r.amount_centavos,
                "created_at": r.created_at,
            })
        })
        .collect();
    let table_bills_json: Vec<_> = table_bills
        .into_iter()
        .map(|b| {
            json!({
                "id": b.id,
                "table_session_id": b.table_session_id,
                "cash_session_id": b.cash_session_id,
                "total_centavos": b.total_centavos,
                "cash_centavos": b.cash_centavos,
                "pix_centavos": b.pix_centavos,
                "card_centavos": b.card_centavos,
                "attributed_at": b.attributed_at,
            })
        })
        .collect();
    let bill_payments_json: Vec<_> = bill_payments
        .into_iter()
        .map(|p| {
            json!({
                "payment_id": p.payment_id,
                "table_session_id": p.table_session_id,
                "order_id": p.order_id,
                "cash_session_id": p.cash_session_id,
                "method": p.method,
                "amount_centavos": p.amount_centavos,
                "already_in_bill": p.in_bill,
                "confirmed_at": p.confirmed_at,
            })
        })
        .collect();
    let bill_refunds_json: Vec<_> = bill_refunds
        .into_iter()
        .map(|r| {
            json!({
                "payment_refund_id": r.payment_refund_id,
                "table_session_id": r.table_session_id,
                "order_id": r.order_id,
                "cash_session_id": r.cash_session_id,
                "method": r.method,
                "amount_centavos": r.amount_centavos,
                "already_in_bill": r.in_bill,
                "refunded_at": r.refunded_at,
            })
        })
        .collect();
    let sales_json: Vec<_> = sales
        .into_iter()
        .map(|s| {
            json!({
                "order_id": s.order_id,
                "order_number": s.order_number,
                "cash_session_id": s.cash_session_id,
                "operator_code": s.operator_code,
                "state": s.order_state,
                "items_subtotal_centavos": s.items_subtotal_centavos,
                "discount_centavos": s.discount_centavos,
                "total_centavos": s.total_centavos,
                "created_at": s.created_at,
            })
        })
        .collect();
    let stock_json: Vec<_> = stock_items
        .into_iter()
        .map(|i| {
            json!({
                "id": i.id,
                "product_id": i.product_id,
                "name": i.name,
                "unit": i.unit,
                "balance_units": i.balance_units,
                "low_stock_threshold": i.low_stock_threshold,
            })
        })
        .collect();
    let stock_mov_json: Vec<_> = stock_movements
        .into_iter()
        .map(|m| {
            json!({
                "id": m.id,
                "stock_item_id": m.stock_item_id,
                "kind": m.kind,
                "delta_units": m.delta_units,
                "reason": m.reason,
                "created_at": m.created_at,
            })
        })
        .collect();
    let operator_events_json: Vec<_> = operator_events
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "operator_code": e.operator_code,
                "signed_in_as": e.signed_in_as,
                "kind": e.kind,
                "created_at": e.created_at,
            })
        })
        .collect();
    let discarded_sales_json: Vec<_> = discarded_sales
        .into_iter()
        .map(|d| {
            json!({
                "id": d.id,
                "operator_code": d.operator_code,
                "cash_session_id": d.cash_session_id,
                "total_centavos": d.total_centavos,
                "reason": d.reason,
                "sold_at": d.sold_at,
                "discarded_at": d.discarded_at,
            })
        })
        .collect();
    let offline_sales_json: Vec<_> = offline_sales
        .into_iter()
        .map(|o| {
            json!({
                "order_id": o.order_id,
                "operator_code": o.operator_code,
                "sold_at": o.sold_at,
                "received_at": o.received_at,
            })
        })
        .collect();

    Ok(json!({
        "module": "pos",
        "non_fiscal": true,
        "sessions": sessions_json,
        "movements": movements_json,
        "sales": sales_json,
        "tenders": tenders_json,
        "tender_refunds": tender_refunds_json,
        "receipts": receipts_json,
        "table_bills": table_bills_json,
        "table_bill_payments": bill_payments_json,
        "table_bill_refunds": bill_refunds_json,
        "stock_items": stock_json,
        "stock_movements": stock_mov_json,
        "pin_settings": { "idle_minutes": pin_idle_minutes },
        "operator_events": operator_events_json,
        "discarded_sales": discarded_sales_json,
        "offline_sales": offline_sales_json,
    }))
}
