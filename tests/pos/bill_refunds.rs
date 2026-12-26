//! Refunds of table bills that a drawer already took, through the outbox dispatcher.

use chrono::Utc;
use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::pos::closing::load_closing_report;
use qrcardapio::application::pos::consumers::handle_payment_refunded_with_catalog;
use qrcardapio::application::tables::orders;
use qrcardapio::domain::commerce::order_payment::{OfflineMethod, RefundReason};
use qrcardapio::domain::events::EventType;
use qrcardapio::infrastructure::events::dispatcher::{Consumer, dispatch_batch};

use crate::harness::*;
use crate::table_bills::{PREVIEW, TABLE_BILLS, expected_cash, settle_table, with_tables};

/// The production consumer with a catalog in which POS is already in preview.
pub const REFUNDS: Consumer = Consumer {
    name: "pos.payment_refunded",
    event_types: &[EventType::PaymentRefunded],
    handle: |tx, event| Box::pin(handle_payment_refunded_with_catalog(tx, event, &PREVIEW)),
};

const RECORDED: &str = "SELECT COUNT(*) FROM pos_table_bill_refunds WHERE establishment_id = ?";
const FAILURES: &str = "SELECT COUNT(*) FROM event_consumer_failures f JOIN domain_events e ON e.seq = f.event_seq WHERE e.establishment_id = ?";

async fn dispatch(pos: &Pos, consumers: &[Consumer]) {
    dispatch_batch(&pos.pool, consumers, Utc::now())
        .await
        .unwrap();
}

pub async fn refund_bill(pos: &Pos, member: &Member, bill: &str, amount_centavos: i64) {
    let order_id: String =
        sqlx::query_scalar("SELECT order_id FROM table_session_orders WHERE session_id = ?")
            .bind(bill)
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    let payment = pos.payment(&order_id).await;
    orders::refund_payment(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        bill,
        &order_id,
        &payment.id,
        payment.version,
        amount_centavos,
        RefundReason::CustomerRequest,
        member.role,
        member.id(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_refund_after_the_attribution_leaves_the_drawer_once() {
    let (pos, juice) = with_tables("pos-back").await;
    let session = pos.open_own(1_000).await;
    let cash_bill = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    let pix_bill = settle_table(&pos, &juice, "Mesa 2", OfflineMethod::PixOnDelivery).await;
    dispatch(&pos, &[TABLE_BILLS, REFUNDS]).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 4_500);

    refund_bill(&pos, &pos.owner, &cash_bill, 1_500).await;
    refund_bill(&pos, &pos.owner, &pix_bill, 500).await;
    dispatch(&pos, &[TABLE_BILLS, REFUNDS]).await;
    let check = async || {
        assert_eq!(expected_cash(&pos, &session.id).await, 3_000);
        let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
            .await
            .unwrap();
        assert_eq!(report.cash.expected_centavos, 3_000);
        assert_eq!(report.totals.cash_net_centavos, 2_000);
        assert_eq!(report.pix.expected_centavos, 3_000);
        assert_eq!(report.totals.refunds_total_centavos, 2_000);
        assert!(report.unattributed_refunds.is_empty());
    };
    check().await;

    // The same events again: skipped by the receipts, and harmless in the handler.
    dispatch(&pos, &[TABLE_BILLS, REFUNDS]).await;
    let mut tx = pos.pool.begin().await.unwrap();
    for event in pos.events("PaymentRefunded").await {
        handle_payment_refunded_with_catalog(&mut tx, &event, &pos.catalog)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    check().await;
    assert_eq!(pos.number(RECORDED).await, 2);
    assert_eq!(pos.number(FAILURES).await, 0);
}

#[tokio::test]
async fn a_refund_already_netted_by_the_attribution_counts_once_in_any_order() {
    for (slug, order) in [
        ("pos-net-a", [TABLE_BILLS, REFUNDS]),
        ("pos-net-b", [REFUNDS, TABLE_BILLS]),
    ] {
        let (pos, juice) = with_tables(slug).await;
        let session = pos.open_own(1_000).await;
        let bill = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
        refund_bill(&pos, &pos.owner, &bill, 1_500).await;
        for consumer in order {
            dispatch(&pos, &[consumer]).await;
        }
        assert_eq!(expected_cash(&pos, &session.id).await, 3_000, "{slug}");
        let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
            .await
            .unwrap();
        assert_eq!(report.totals.cash_net_centavos, 2_000, "{slug}");
        assert!(report.unattributed_refunds.is_empty(), "{slug}");

        // A second refund, after the attribution, is a new one.
        refund_bill(&pos, &pos.owner, &bill, 1_000).await;
        for consumer in order {
            dispatch(&pos, &[consumer]).await;
        }
        assert_eq!(expected_cash(&pos, &session.id).await, 2_000, "{slug}");
        assert_eq!(pos.number(RECORDED).await, 2, "{slug}");
    }
}

#[tokio::test]
async fn after_the_closing_the_refund_leaves_the_open_drawer_of_whoever_refunded() {
    let (pos, juice) = with_tables("pos-back-late").await;
    let first = pos.open_own(0).await;
    let bill = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    dispatch(&pos, &[TABLE_BILLS]).await;
    let counted = pos.count(&pos.owner, &first).await.unwrap();
    pos.close(&pos.owner, &counted, [3_500, 0, 0], "")
        .await
        .unwrap();

    let second = pos.open_own(2_000).await;
    refund_bill(&pos, &pos.owner, &bill, 1_500).await;
    dispatch(&pos, &[REFUNDS]).await;
    assert_eq!(expected_cash(&pos, &second.id).await, 500);
    let closed = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &first.id)
        .await
        .unwrap();
    assert_eq!(closed.totals.cash_net_centavos, 3_500);

    // The drawer holds 5.00, so it cannot have paid 10.00: the refund is listed instead.
    refund_bill(&pos, &pos.owner, &bill, 1_000).await;
    dispatch(&pos, &[REFUNDS]).await;
    assert_eq!(expected_cash(&pos, &second.id).await, 500);
    let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &second.id)
        .await
        .unwrap();
    assert_eq!(report.unattributed_refunds.len(), 1);
    assert_eq!(report.unattributed_refunds[0].method, "cash");
    assert_eq!(report.unattributed_refunds[0].amount_centavos, 1_000);
}

#[tokio::test]
async fn cash_refunded_by_someone_without_a_profile_is_listed_and_not_guessed() {
    let (pos, juice) = with_tables("pos-back-who").await;
    let manager = pos.manager("manager-back@example.test").await;
    let session = pos.open_own(1_000).await;
    let bill = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    dispatch(&pos, &[TABLE_BILLS]).await;
    refund_bill(&pos, &manager, &bill, 500).await;
    dispatch(&pos, &[REFUNDS]).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 4_500);
    let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(report.unattributed_refunds.len(), 1);
}

#[tokio::test]
async fn refunds_of_counter_sales_are_not_recorded_twice() {
    let pos = Pos::new("pos-back-sale").await;
    let burger = pos.product("Burger", 1000).await;
    let session = pos.open_own(0).await;
    let sale = Sale::of(&session, "sale", &burger, vec![cash(1000, 1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    let method = qrcardapio::domain::pos::tenders::TenderMethod::Cash;
    pos.refund(&pos.owner, &sale.order_id, method, 400, None)
        .await
        .unwrap();
    dispatch(&pos, &[REFUNDS]).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 600);
    assert_eq!(pos.number(RECORDED).await, 0);
}

#[test]
fn the_production_worker_runs_both_consumers() {
    let names: Vec<_> = CONSUMERS.iter().map(|consumer| consumer.name).collect();
    assert!(names.contains(&TABLE_BILLS.name));
    assert!(names.contains(&REFUNDS.name));
}
