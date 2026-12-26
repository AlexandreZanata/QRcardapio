//! `data.export`: everything a closing, a sale and a receipt show, and no personal data.

use chrono::Utc;
use qrcardapio::application::pos::export::export_pos_data;
use qrcardapio::domain::commerce::order_payment::OfflineMethod;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::infrastructure::events::dispatcher::dispatch_batch;
use serde_json::Value;

use crate::harness::*;
use crate::table_bills::{TABLE_BILLS, settle_table, with_tables};

fn only<'a>(data: &'a Value, list: &str) -> &'a Value {
    let rows = data[list].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{list}");
    &rows[0]
}

#[tokio::test]
async fn the_export_has_every_amount_of_the_closing_the_sale_and_the_receipt() {
    let (pos, juice) = with_tables("pos-export").await;
    let session = pos.open_own(1_000).await;
    let bill = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    dispatch_batch(&pos.pool, &[TABLE_BILLS], Utc::now())
        .await
        .unwrap();
    let sale = Sale::of(&session, "sale", &juice, vec![pix(3_500)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Pix, 500, None)
        .await
        .unwrap();
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    pos.close(&pos.owner, &counted, [4_500, 2_900, 100], "Conferir taxa")
        .await
        .unwrap();

    let data = export_pos_data(&pos.pool, &pos.catalog, ENFORCED, &pos.est, pos.owner.role)
        .await
        .unwrap();
    let closed = only(&data, "sessions");
    for (field, centavos) in [
        ("expected_cash_centavos", 4_500),
        ("expected_pix_centavos", 3_000),
        ("counted_pix_centavos", 2_900),
        ("difference_pix_centavos", -100),
        ("expected_card_centavos", 0),
        ("counted_card_centavos", 100),
        ("difference_card_centavos", 100),
    ] {
        assert_eq!(closed[field], centavos, "{field}");
    }
    assert_eq!(closed["close_notes"], "Conferir taxa");
    let tender = only(&data, "tenders");
    assert_eq!(tender["method"], "pix");
    assert_eq!(tender["amount_centavos"], 3_500);
    let refund = only(&data, "tender_refunds");
    assert_eq!(refund["amount_centavos"], 500);
    assert_eq!(refund["cash_session_id"], session.id);
    let receipt = &only(&data, "receipts")["content"];
    assert_eq!(receipt["lines"][0]["name"], "Suco");
    assert_eq!(receipt["total_centavos"], 3_500);
    let table_bill = only(&data, "table_bills");
    assert_eq!(table_bill["table_session_id"], bill);
    assert_eq!(table_bill["cash_centavos"], 3_500);
    let table_payment = only(&data, "table_bill_payments");
    assert_eq!(table_payment["table_session_id"], bill);
    assert_eq!(table_payment["amount_centavos"], 3_500);
    assert_eq!(table_payment["already_in_bill"], true);
    assert_eq!(data["table_bill_refunds"], Value::Array(Vec::new()));
    assert!(!data.to_string().contains("@example.test"));
}
