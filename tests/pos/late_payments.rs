//! Payments of a table confirmed after its bill was attributed, through the outbox dispatcher:
//! each reaches one drawer or the list of the next closing, and its refunds balance.

use chrono::Utc;
use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::pos::closing::{ClosingReport, load_closing_report};
use qrcardapio::application::pos::late_payments::handle_payment_confirmed_with_catalog;
use qrcardapio::domain::commerce::order_payment::OfflineMethod;
use qrcardapio::domain::events::EventType;
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;
use qrcardapio::infrastructure::events::dispatcher::{Consumer, dispatch_batch};

use crate::bill_refunds::{REFUNDS, refund_bill};
use crate::harness::*;
use crate::support::get;
use crate::table_bills::{
    PREVIEW, TABLE_BILLS, close_table, confirm_table_payment, expected_cash, serve_table,
    settle_table, with_tables,
};

/// The production consumer with a catalog in which POS is already in preview.
const PAYMENTS: Consumer = Consumer {
    name: "pos.payment_confirmed",
    event_types: &[EventType::PaymentConfirmed],
    handle: |tx, event| Box::pin(handle_payment_confirmed_with_catalog(tx, event, &PREVIEW)),
};
const ALL: [Consumer; 3] = [TABLE_BILLS, PAYMENTS, REFUNDS];
const ORDERS: [[Consumer; 3]; 6] = [
    [TABLE_BILLS, PAYMENTS, REFUNDS],
    [TABLE_BILLS, REFUNDS, PAYMENTS],
    [PAYMENTS, TABLE_BILLS, REFUNDS],
    [PAYMENTS, REFUNDS, TABLE_BILLS],
    [REFUNDS, TABLE_BILLS, PAYMENTS],
    [REFUNDS, PAYMENTS, TABLE_BILLS],
];

const LATE: &str =
    "SELECT COUNT(*) FROM pos_table_bill_payments WHERE establishment_id = ? AND in_bill = 0";
const FAILURES: &str = "SELECT COUNT(*) FROM event_consumer_failures f JOIN domain_events e ON e.seq = f.event_seq WHERE e.establishment_id = ?";

/// One batch per consumer, so each sees what the ones before it wrote.
async fn dispatch(pos: &Pos, consumers: &[Consumer]) {
    for consumer in consumers {
        dispatch_batch(&pos.pool, &[*consumer], Utc::now())
            .await
            .unwrap();
    }
    assert_eq!(pos.number(FAILURES).await, 0);
}

async fn report(pos: &Pos, session: &PosCashSession) -> ClosingReport {
    load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap()
}

/// What a report holds of table money: expected cash and Pix, payments and refunds nobody took.
fn money(report: &ClosingReport) -> [i64; 4] {
    [
        report.cash.expected_centavos,
        report.pix.expected_centavos,
        report
            .unattributed_payments
            .iter()
            .map(|payment| payment.amount_centavos)
            .sum(),
        report
            .unattributed_refunds
            .iter()
            .map(|refund| refund.amount_centavos)
            .sum(),
    ]
}

#[tokio::test]
async fn cash_confirmed_after_the_bill_was_attributed_enters_the_drawer_once() {
    let (pos, juice) = with_tables("pos-late").await;
    let session = pos.open_own(1_000).await;
    let (bill, order) = serve_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    close_table(&pos, &bill).await;
    dispatch(&pos, &ALL).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 1_000);

    confirm_table_payment(&pos, &pos.owner, &bill, &order, OfflineMethod::Cash).await;
    dispatch(&pos, &ALL).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 4_500);

    // The same event again: skipped by the receipt, and harmless in the handler.
    dispatch(&pos, &ALL).await;
    let mut tx = pos.pool.begin().await.unwrap();
    for event in pos.events("PaymentConfirmed").await {
        handle_payment_confirmed_with_catalog(&mut tx, &event, &pos.catalog)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let open = report(&pos, &session).await;
    assert_eq!(money(&open), [4_500, 0, 0, 0]);
    assert_eq!(open.totals.cash_net_centavos, 3_500);
    assert_eq!(pos.number(LATE).await, 1);

    // Its refund leaves the same drawer, and the closing has no difference to explain.
    refund_bill(&pos, &pos.owner, &bill, 1_500).await;
    dispatch(&pos, &ALL).await;
    let refunded = report(&pos, &session).await;
    assert_eq!(money(&refunded), [3_000, 0, 0, 0]);
    assert_eq!(refunded.totals.refunds_total_centavos, 1_500);
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    let closed = pos.close(&pos.owner, &counted, [3_000, 0, 0], "").await;
    assert_eq!(closed.unwrap().difference_cash_centavos, Some(0));
}

#[tokio::test]
async fn pix_and_card_confirmed_late_count_in_their_method() {
    let (pos, juice) = with_tables("pos-late-pix").await;
    let session = pos.open_own(1_000).await;
    for (label, method) in [
        ("Mesa 1", OfflineMethod::PixOnDelivery),
        ("Mesa 2", OfflineMethod::CardOnDelivery),
    ] {
        let (bill, order) = serve_table(&pos, &juice, label, OfflineMethod::Cash).await;
        close_table(&pos, &bill).await;
        dispatch(&pos, &ALL).await;
        // The method is the one collected, and not the one asked for.
        confirm_table_payment(&pos, &pos.owner, &bill, &order, method).await;
        dispatch(&pos, &ALL).await;
        refund_bill(&pos, &pos.owner, &bill, 500).await;
        dispatch(&pos, &ALL).await;
    }
    let report = report(&pos, &session).await;
    assert_eq!(money(&report), [1_000, 3_000, 0, 0]);
    assert_eq!(report.card.expected_centavos, 3_000);
}

#[tokio::test]
async fn every_order_of_the_consumers_gives_the_same_drawer() {
    for (index, order_of_consumers) in ORDERS.iter().enumerate() {
        // The payment and one refund come before any delivery, or after the attribution.
        for attributed_first in [true, false] {
            let slug = format!("pos-late-{index}-{attributed_first}");
            let (pos, juice) = with_tables(&slug).await;
            let session = pos.open_own(1_000).await;
            let (bill, order) = serve_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
            close_table(&pos, &bill).await;
            if attributed_first {
                dispatch(&pos, order_of_consumers).await;
            }
            confirm_table_payment(&pos, &pos.owner, &bill, &order, OfflineMethod::Cash).await;
            refund_bill(&pos, &pos.owner, &bill, 1_500).await;
            dispatch(&pos, order_of_consumers).await;
            dispatch(&pos, order_of_consumers).await;
            assert_eq!(
                money(&report(&pos, &session).await),
                [3_000, 0, 0, 0],
                "{slug}"
            );

            refund_bill(&pos, &pos.owner, &bill, 2_000).await;
            dispatch(&pos, order_of_consumers).await;
            assert_eq!(
                money(&report(&pos, &session).await),
                [1_000, 0, 0, 0],
                "{slug}"
            );
        }
    }
}

#[tokio::test]
async fn a_late_payment_no_drawer_can_take_is_listed_in_one_closing() {
    let (pos, juice) = with_tables("pos-late-none").await;
    let manager = pos.manager("manager-late@example.test").await;
    let session = pos.open_own(1_000).await;
    let (bill, order) = serve_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    close_table(&pos, &bill).await;
    dispatch(&pos, &ALL).await;
    // The manager has no operator profile, and the owner's drawer is not theirs.
    confirm_table_payment(&pos, &manager, &bill, &order, OfflineMethod::Cash).await;
    dispatch(&pos, &ALL).await;
    refund_bill(&pos, &manager, &bill, 500).await;
    dispatch(&pos, &ALL).await;
    let open = report(&pos, &session).await;
    assert_eq!(money(&open), [1_000, 0, 3_500, 500]);
    assert_eq!(open.unattributed_payments[0].method, "cash");
    for page in ["", "/report"] {
        let path = format!("/dashboard/pos/sessions/{}{page}", session.id);
        let html = body(get(&pos.app, &pos.owner.login, &path).await).await;
        assert!(html.contains("pos.report.unattributed_payments_heading"));
        assert!(html.contains("Pagamentos de mesa sem sessão aberta"));
        assert!(!html.contains(">pos."), "{page}");
    }

    // One confirmed while the drawer is counted is listed too, instead of failing.
    let (other, order) = serve_table(&pos, &juice, "Mesa 2", OfflineMethod::PixOnDelivery).await;
    close_table(&pos, &other).await;
    dispatch(&pos, &ALL).await;
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    confirm_table_payment(
        &pos,
        &pos.owner,
        &other,
        &order,
        OfflineMethod::PixOnDelivery,
    )
    .await;
    dispatch(&pos, &ALL).await;
    pos.close(&pos.owner, &counted, [1_000, 0, 0], "")
        .await
        .unwrap();
    let next = pos.open_own(0).await;
    assert_eq!(money(&report(&pos, &session).await), [1_000, 0, 7_000, 500]);
    assert_eq!(money(&report(&pos, &next).await), [0; 4]);
}

#[tokio::test]
async fn other_payments_are_not_taken_for_late_ones() {
    let (pos, juice) = with_tables("pos-late-others").await;
    let session = pos.open_own(0).await;
    let sale = Sale::of(&session, "sale", &juice, vec![cash(3_500, 3_500)]);
    pos.sell(&pos.owner, sale).await.unwrap();
    settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    // Paid, and the bill still open.
    let (bill, order) = serve_table(&pos, &juice, "Mesa 2", OfflineMethod::Cash).await;
    confirm_table_payment(&pos, &pos.owner, &bill, &order, OfflineMethod::Cash).await;
    dispatch(&pos, &[PAYMENTS, TABLE_BILLS, PAYMENTS]).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 7_000);
    close_table(&pos, &bill).await;
    dispatch(&pos, &ALL).await;
    assert_eq!(money(&report(&pos, &session).await), [10_500, 0, 0, 0]);
    assert_eq!(pos.number(LATE).await, 0);
}

/// Deploying the consumer replays the whole history of payments, and what earlier attributions
/// already count must not enter again.
#[tokio::test]
async fn the_first_run_of_the_consumer_recovers_only_what_was_missing() {
    let (pos, juice) = with_tables("pos-late-first").await;
    let session = pos.open_own(1_000).await;
    let paid = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    refund_bill(&pos, &pos.owner, &paid, 500).await;
    let (missing, order) = serve_table(&pos, &juice, "Mesa 2", OfflineMethod::Cash).await;
    close_table(&pos, &missing).await;
    dispatch(&pos, &[TABLE_BILLS, REFUNDS]).await;
    confirm_table_payment(&pos, &pos.owner, &missing, &order, OfflineMethod::Cash).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 4_000);

    // As the database was before the migration, which can also run again.
    sqlx::query("DELETE FROM pos_table_bill_payments")
        .execute(&pos.pool)
        .await
        .unwrap();
    for _ in 0..2 {
        sqlx::raw_sql(include_str!(
            "../../migrations/20261226000037_pos_sale_requests_and_bill_payments.sql"
        ))
        .execute(&pos.pool)
        .await
        .unwrap();
    }
    dispatch(&pos, &ALL).await;
    assert_eq!(money(&report(&pos, &session).await), [7_500, 0, 0, 0]);
    refund_bill(&pos, &pos.owner, &paid, 1_000).await;
    refund_bill(&pos, &pos.owner, &missing, 1_000).await;
    dispatch(&pos, &ALL).await;
    assert_eq!(money(&report(&pos, &session).await), [5_500, 0, 0, 0]);
}

#[tokio::test]
async fn a_late_payment_of_an_old_bill_is_listed_and_the_ones_before_the_counter_are_not() {
    let (pos, juice) = with_tables("pos-late-old").await;
    let manager = pos.manager("manager-old@example.test").await;
    let mut bills = Vec::new();
    for label in ["Mesa 1", "Mesa 2"] {
        let (bill, order) = serve_table(&pos, &juice, label, OfflineMethod::Cash).await;
        close_table(&pos, &bill).await;
        dispatch(&pos, &ALL).await;
        bills.push((bill, order));
    }
    let (before, order) = &bills[0];
    confirm_table_payment(&pos, &manager, before, order, OfflineMethod::Cash).await;
    refund_bill(&pos, &manager, before, 500).await;
    dispatch(&pos, &ALL).await;

    let session = pos.open_own(0).await;
    assert_eq!(money(&report(&pos, &session).await), [0; 4]);
    let (after, order) = &bills[1];
    confirm_table_payment(&pos, &manager, after, order, OfflineMethod::Cash).await;
    dispatch(&pos, &ALL).await;
    assert_eq!(money(&report(&pos, &session).await), [0, 0, 3_500, 0]);
}

#[test]
fn the_production_worker_runs_the_consumer() {
    let registered = CONSUMERS
        .iter()
        .find(|consumer| consumer.name == PAYMENTS.name)
        .unwrap();
    assert_eq!(registered.event_types, PAYMENTS.event_types);
}
