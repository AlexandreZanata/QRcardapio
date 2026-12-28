//! `TableBillClosed` through the outbox dispatcher: attribution to the drawer of whoever
//! settled the bill, or to nobody.

use std::sync::LazyLock;

use chrono::Utc;
use qrcardapio::application::pos::closing::load_closing_report;
use qrcardapio::application::pos::consumers::handle_table_bill_closed_with_catalog;
use qrcardapio::application::tables::{orders, sessions};
use qrcardapio::domain::commerce::order::OrderItemSelection;
use qrcardapio::domain::commerce::order_payment::OfflineMethod;
use qrcardapio::domain::commercial::{CommercialCatalog, Lifecycle};
use qrcardapio::domain::entitlements::ActorRole;
use qrcardapio::domain::events::EventType;
use qrcardapio::infrastructure::database::queries::{pos_movements, table_tabs, tables};
use qrcardapio::infrastructure::events::dispatcher::{Consumer, dispatch_batch};

use crate::harness::*;

pub static PREVIEW: LazyLock<CommercialCatalog> =
    LazyLock::new(|| pos_catalog(Lifecycle::InternalPreview));

/// The production consumer with a catalog in which POS is already in preview.
pub const TABLE_BILLS: Consumer = Consumer {
    name: "pos.table_bill_closed",
    event_types: &[EventType::TableBillClosed],
    handle: |tx, event| Box::pin(handle_table_bill_closed_with_catalog(tx, event, &PREVIEW)),
};

const RECEIPTS: &str =
    "SELECT COUNT(*) FROM event_consumer_receipts r JOIN domain_events e ON e.event_id = r.event_id
    WHERE e.establishment_id = ? AND r.consumer = 'pos.table_bill_closed'";
const FAILURES: &str =
    "SELECT COUNT(*) FROM event_consumer_failures f JOIN domain_events e ON e.seq = f.event_seq
    WHERE e.establishment_id = ? AND f.consumer = 'pos.table_bill_closed'";
const UNATTRIBUTED: &str = "SELECT COUNT(*) FROM pos_table_bill_attributions WHERE establishment_id = ? AND cash_session_id IS NULL";

async fn dispatch(pos: &Pos) {
    dispatch_batch(&pos.pool, &[TABLE_BILLS], Utc::now())
        .await
        .unwrap();
}

/// A table with one order still to be paid by `method`. Returns the table session and order.
pub async fn serve_table(
    pos: &Pos,
    product_id: &str,
    label: &str,
    method: OfflineMethod,
) -> (String, String) {
    let (role, account_id) = (pos.owner.role, pos.owner.id());
    orders::publish_table_catalog(&pos.pool, &pos.catalog, ENFORCED, &pos.est, role)
        .await
        .unwrap();
    let table = tables::create_table(&pos.pool, &pos.est, label, "Salão", 4, 0)
        .await
        .unwrap();
    let (session, _) = sessions::open(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        role,
        account_id,
        &table.id,
    )
    .await
    .unwrap();
    let tab = table_tabs::list_tabs(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap()
        .remove(0);
    let order = orders::place_order(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        orders::PlaceTableOrder {
            establishment_id: &pos.est,
            session_id: &session.id,
            tab_id: &tab.id,
            actor_role: ActorRole::Member(role),
            participant_id: None,
            catalog_version: None,
            items: vec![OrderItemSelection {
                product_id: product_id.to_owned(),
                variation_id: None,
                quantity: 1,
                addons: Vec::new(),
                half: None,
            }],
            item_notes: Vec::new(),
            note: "",
            idempotency_key: None,
            payment_method: method,
        },
    )
    .await
    .unwrap();
    (session.id, order.id)
}

/// The member confirms the money of a table order, whether or not its bill is closed.
pub async fn confirm_table_payment(
    pos: &Pos,
    member: &Member,
    bill: &str,
    order_id: &str,
    method: OfflineMethod,
) {
    let payment = pos.payment(order_id).await;
    orders::confirm_payment(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        bill,
        order_id,
        &payment.id,
        payment.version,
        method,
        member.role,
        member.id(),
    )
    .await
    .unwrap();
}

/// The owner closes the bill, authorizing whatever is still to be paid.
pub async fn close_table(pos: &Pos, bill: &str) {
    sessions::close_bill(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        pos.owner.role,
        pos.owner.id(),
        bill,
        true,
        "Paga no caixa",
    )
    .await
    .unwrap();
}

/// A table with one order paid by `method`, closed by the owner. Returns the table session.
pub async fn settle_table(
    pos: &Pos,
    product_id: &str,
    label: &str,
    method: OfflineMethod,
) -> String {
    let (bill, order_id) = serve_table(pos, product_id, label, method).await;
    confirm_table_payment(pos, &pos.owner, &bill, &order_id, method).await;
    close_table(pos, &bill).await;
    bill
}

pub async fn with_tables(slug: &str) -> (Pos, String) {
    let pos = Pos::new(slug).await;
    grant(&pos.pool, &pos.est, "tables", pos.owner.id()).await;
    let juice = pos.product("Suco", 3500).await;
    (pos, juice)
}

pub async fn expected_cash(pos: &Pos, cash_session_id: &str) -> i64 {
    pos_movements::summarize_session(&pos.pool, &pos.est, cash_session_id)
        .await
        .unwrap()
        .expected_cash_centavos()
        .unwrap()
}

#[tokio::test]
async fn pos_11_a_bill_paid_in_cash_enters_the_open_drawer_once() {
    let (pos, juice) = with_tables("pos-bill").await;
    let session = pos.open_own(1_000).await;
    let bill = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    dispatch(&pos).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 4_500);

    // The same event again: skipped by the dispatcher receipt, and harmless in the handler.
    dispatch(&pos).await;
    let event = pos.events("TableBillClosed").await.remove(0);
    let mut tx = pos.pool.begin().await.unwrap();
    handle_table_bill_closed_with_catalog(&mut tx, &event, &pos.catalog)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(expected_cash(&pos, &session.id).await, 4_500);
    assert_eq!(pos.number(RECEIPTS).await, 1);
    let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(report.attributed_bills.len(), 1);
    assert_eq!(report.attributed_bills[0].table_session_id, bill);
    assert_eq!(report.attributed_bills[0].cash_centavos, 3500);
    assert!(report.unattributed_bills.is_empty());
}

#[tokio::test]
async fn a_bill_paid_by_pix_counts_in_the_method_and_not_in_the_drawer() {
    let (pos, juice) = with_tables("pos-bill-pix").await;
    let session = pos.open_own(1_000).await;
    settle_table(&pos, &juice, "Mesa 1", OfflineMethod::PixOnDelivery).await;
    dispatch(&pos).await;
    let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(report.cash.expected_centavos, 1_000);
    assert_eq!(report.pix.expected_centavos, 3_500);
}

#[tokio::test]
async fn a_cash_bill_ends_unattributed_when_the_drawer_is_already_being_counted() {
    let (pos, juice) = with_tables("pos-bill-count").await;
    let session = pos.open_own(1_000).await;
    settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    let counted = pos.count(&pos.owner, &session).await.unwrap();

    dispatch(&pos).await;
    assert_eq!(pos.number(RECEIPTS).await, 1);
    assert_eq!(pos.number(FAILURES).await, 0);
    assert_eq!(pos.number(UNATTRIBUTED).await, 1);
    assert_eq!(expected_cash(&pos, &session.id).await, 1_000);

    // The bill is listed in this closing report and in no later one.
    pos.close(&pos.owner, &counted, [1_000, 0, 0], "")
        .await
        .unwrap();
    let next = pos.open_own(0).await;
    for (cash_session, listed) in [(&session.id, 1), (&next.id, 0)] {
        let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, cash_session)
            .await
            .unwrap();
        assert_eq!(report.unattributed_bills.len(), listed);
        assert!(report.attributed_bills.is_empty());
    }
}

#[tokio::test]
async fn a_drawer_opened_after_the_bill_does_not_receive_it() {
    let (pos, juice) = with_tables("pos-bill-late").await;
    settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    let session = pos.open_own(1_000).await;
    dispatch(&pos).await;
    assert_eq!(expected_cash(&pos, &session.id).await, 1_000);
    assert_eq!(pos.number(UNATTRIBUTED).await, 1);
    let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(report.unattributed_bills.len(), 1);
}

#[tokio::test]
async fn bills_from_before_the_first_use_of_the_counter_are_not_in_its_reports() {
    let (pos, juice) = with_tables("pos-bill-before").await;
    for label in ["Mesa 1", "Mesa 2", "Mesa 3"] {
        settle_table(&pos, &juice, label, OfflineMethod::Cash).await;
        dispatch(&pos).await;
    }
    assert_eq!(pos.number(UNATTRIBUTED).await, 3);

    // A second register opened later has the same first day.
    let manager = pos.manager("manager-before@example.test").await;
    pos.operator(manager.id(), "MGR").await.unwrap();
    let first = pos.open(&manager, &pos.register_id, 0).await.unwrap();
    let missed = settle_table(&pos, &juice, "Mesa 4", OfflineMethod::Cash).await;
    dispatch(&pos).await;
    let register = pos.register("Caixa 2").await;
    let second = pos.open(&manager, &register, 0).await.unwrap();
    for session in [&first, &second] {
        let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
            .await
            .unwrap();
        let listed: Vec<_> = report
            .unattributed_bills
            .iter()
            .map(|bill| &bill.table_session_id)
            .collect();
        assert_eq!(listed, [&missed]);
    }
}
