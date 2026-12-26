//! POS rows of a counter sale, written in the transaction that creates its order: the sale
//! link, line discounts, tenders, drawer movement, receipt, and `PosSaleRegistered`.

use serde_json::json;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use super::receipts::{self, ReceiptLineSnapshot, ReceiptSnapshot, ReceiptTenderSnapshot};
use super::sale_pricing::PricedSale;
use crate::domain::commerce::order::Order;
use crate::domain::events::{EventType, NewEvent};
use crate::domain::pos::tenders::TenderPlan;
use crate::domain::pos::{CashMovementKind, ReceiptKind};
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::pos_operators::PosOperator;
use crate::infrastructure::database::queries::{
    domain_events, pos_movements, pos_sales, pos_tenders,
};

/// Everything the POS rows of one sale share.
pub(super) struct SaleRecord<'a> {
    pub order: &'a Order,
    pub priced: &'a PricedSale<'a>,
    pub plan: &'a TenderPlan,
    pub operator: &'a PosOperator,
    pub cash_session_id: &'a str,
    pub establishment_name: &'a str,
    pub locale: Locale,
    pub now: &'a str,
}

pub(super) struct SaleLink<'a> {
    pub idempotency_key: &'a str,
    pub request_hash: &'a str,
    pub discount_reason: &'a str,
    pub discount_approved_by: Option<&'a str>,
}

/// Links the order to its session and operator, and keeps each line discount.
pub(super) async fn link_in(
    tx: &mut Transaction<'_, Sqlite>,
    sale: &SaleRecord<'_>,
    link: SaleLink<'_>,
) -> AppResult<Vec<pos_sales::SoldItemRow>> {
    let establishment_id = &sale.order.establishment_id;
    pos_sales::insert_in(
        tx,
        pos_sales::NewPosSale {
            order_id: &sale.order.id,
            establishment_id,
            cash_session_id: sale.cash_session_id,
            operator_id: &sale.operator.id,
            idempotency_key: link.idempotency_key,
            request_hash: link.request_hash,
            line_discount_total_centavos: sale.priced.line_discount_centavos,
            order_discount_centavos: sale.priced.order_discount_centavos,
            discount_reason: link.discount_reason,
            discount_approved_by_account_id: link.discount_approved_by,
            total_change_centavos: sale.plan.total_change_centavos,
            created_at: sale.now,
        },
    )
    .await?;
    let items = pos_sales::list_order_items(&mut **tx, establishment_id, &sale.order.id).await?;
    if items.len() != sale.priced.lines.len() {
        return Err(AppError::Internal("counter order lost a line".into()));
    }
    for (item, line) in items.iter().zip(&sale.priced.lines) {
        pos_sales::insert_line_discount_in(
            tx,
            pos_sales::NewLineDiscount {
                establishment_id,
                order_id: &sale.order.id,
                order_item_id: &item.id,
                gross_line_centavos: line.gross_centavos,
                discount_kind: line.discount.kind_str(),
                discount_value: line.discount.raw_value(),
                discount_centavos: line.discount_centavos,
                net_line_centavos: line.net_centavos,
            },
        )
        .await?;
    }
    Ok(items)
}

/// Records how the confirmed payment was split, and the cash that entered the drawer.
pub(super) async fn settle_in(
    tx: &mut Transaction<'_, Sqlite>,
    sale: &SaleRecord<'_>,
    payment_id: &str,
) -> AppResult<()> {
    let establishment_id = &sale.order.establishment_id;
    for leg in &sale.plan.legs {
        pos_tenders::insert_in(
            tx,
            pos_tenders::NewTender {
                id: &Uuid::now_v7().to_string(),
                establishment_id,
                order_id: &sale.order.id,
                payment_id,
                method: leg.method.as_str(),
                amount_centavos: leg.amount_centavos,
                tendered_centavos: leg.tendered_centavos,
                change_centavos: leg.change_centavos,
                created_at: sale.now,
            },
        )
        .await?;
    }
    if sale.plan.cash_net_centavos > 0 {
        pos_movements::insert_in(
            tx,
            pos_movements::NewCashMovement {
                id: &Uuid::now_v7().to_string(),
                establishment_id,
                cash_session_id: sale.cash_session_id,
                operator_id: &sale.operator.id,
                kind: CashMovementKind::CashSale.as_str(),
                amount_centavos: sale.plan.cash_net_centavos,
                gross_centavos: sale.plan.cash_gross_centavos,
                change_centavos: sale.plan.cash_change_centavos,
                reason: "counter_sale",
                approved_by_account_id: None,
                reference_kind: Some("order"),
                reference_id: Some(&sale.order.id),
                idempotency_key: None,
                created_at: sale.now,
            },
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn issue_receipt_in(
    tx: &mut Transaction<'_, Sqlite>,
    sale: &SaleRecord<'_>,
    items: &[pos_sales::SoldItemRow],
) -> AppResult<(String, i64)> {
    let lines = items
        .iter()
        .zip(&sale.priced.lines)
        .map(|(item, line)| ReceiptLineSnapshot {
            name: item.name.clone(),
            addons: item.addons.clone(),
            quantity: item.quantity,
            unit_price_centavos: item.unit_price_centavos,
            gross_line_centavos: line.gross_centavos,
            discount_centavos: line.discount_centavos,
            net_line_centavos: line.net_centavos,
        })
        .collect();
    let tenders = sale
        .plan
        .legs
        .iter()
        .map(|leg| ReceiptTenderSnapshot {
            method: leg.method.as_str().to_owned(),
            amount_centavos: leg.amount_centavos,
            tendered_centavos: leg.tendered_centavos,
            change_centavos: leg.change_centavos,
        })
        .collect();
    let mut snapshot = ReceiptSnapshot {
        establishment_name: sale.establishment_name.to_owned(),
        order_id: sale.order.id.clone(),
        order_number: sale.order.order_number,
        cash_session_id: sale.cash_session_id.to_owned(),
        operator_code: sale.operator.display_code.clone(),
        receipt_number: 0,
        kind: ReceiptKind::Sale.as_str().to_owned(),
        non_fiscal_label: String::new(),
        issued_at: sale.now.to_owned(),
        items_subtotal_centavos: sale.order.items_subtotal_centavos,
        discount_centavos: sale.order.discount_centavos,
        total_centavos: sale.order.total_centavos,
        total_change_centavos: sale.plan.total_change_centavos,
        lines,
        tenders,
    };
    receipts::issue_in(
        tx,
        &sale.order.establishment_id,
        &sale.order.id,
        ReceiptKind::Sale,
        sale.locale,
        &mut snapshot,
        sale.now,
    )
    .await
}

/// `tenders` uses the method names of `PaymentConfirmed`, which carries only the largest one.
pub(super) async fn append_registered_event_in(
    tx: &mut Transaction<'_, Sqlite>,
    sale: &SaleRecord<'_>,
) -> AppResult<()> {
    let tenders: Vec<_> = sale
        .plan
        .settled_by_method()
        .into_iter()
        .map(|(method, amount_centavos)| {
            json!({ "method": method.as_str(), "amount_centavos": amount_centavos })
        })
        .collect();
    let event = NewEvent::new(
        EventType::PosSaleRegistered,
        &sale.order.establishment_id,
        &sale.order.id,
        json!({
            "order_id": sale.order.id,
            "cash_session_id": sale.cash_session_id,
            "total_centavos": sale.order.total_centavos,
            "tenders": tenders,
        }),
    )
    .deduplicated(format!("PosSaleRegistered:{}", sale.order.id));
    domain_events::append(tx, &event).await?;
    Ok(())
}
