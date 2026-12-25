//! Who may use the counter: lifecycle, suspension, expiry, roles, and tenant isolation.

use qrcardapio::application::pos::export::export_pos_data;
use qrcardapio::application::pos::receipts;
use qrcardapio::application::pos::sale_progress::advance_sale;
use qrcardapio::application::pos::setup;
use qrcardapio::application::pos::stock::{
    CreateStockItemInput, RecordStockMovementInput, create_item, record_movement,
};
use qrcardapio::domain::commercial::Lifecycle;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::domain::pos::{CashMovementKind, StockMovementKind};
use qrcardapio::infrastructure::database::queries::pos_sales;

use crate::harness::*;

fn stock_item<'a>(pos: &'a Pos, member: &'a Member, name: &'a str) -> CreateStockItemInput<'a> {
    CreateStockItemInput {
        establishment_id: &pos.est,
        actor_role: member.role,
        actor_account_id: member.id(),
        product_id: None,
        name,
        unit: "un",
        low_stock_threshold: 1,
        initial_units: 1,
    }
}

async fn add_stock(pos: &Pos, member: &Member, name: &str) -> &'static str {
    let item = stock_item(pos, member, name);
    key(create_item(&pos.pool, &pos.catalog, ENFORCED, item).await)
}

#[tokio::test]
async fn development_lifecycle_denies_every_write_even_with_a_grant() {
    let mut pos = Pos::new("pos-dev").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(1_000).await;
    let sale = Sale::of(&session, "before", &burger, vec![cash(1990, 1990)]).kept_open();
    let sale = pos.sell(&pos.owner, sale).await.unwrap();

    pos.catalog = pos_catalog(Lifecycle::Development);
    let denied = "error.module_unavailable";
    let owner = &pos.owner;
    let next = Sale::of(&session, "after", &burger, vec![cash(1990, 1990)]);
    assert_eq!(key(pos.sell(owner, next).await), denied);
    assert_eq!(key(pos.open(owner, &pos.register_id, 0).await), denied);
    assert_eq!(key(pos.count(owner, &session).await), denied);
    assert_eq!(key(pos.cancel(owner, &sale.order_id).await), denied);
    let refund = pos.refund(owner, &sale.order_id, TenderMethod::Cash, 1, None);
    assert_eq!(key(refund.await), denied);
    let supply = pos.move_cash(owner, &session, CashMovementKind::Supply, 1);
    assert_eq!(key(supply.await), denied);
    assert_eq!(add_stock(&pos, owner, "Copo").await, denied);
    assert_eq!(key(pos.operator(owner.id(), "NEW").await), denied);
}

#[tokio::test]
async fn an_establishment_without_the_module_cannot_sell() {
    let pos = Pos::new("pos-none").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(0).await;
    sqlx::query("DELETE FROM entitlement_grants WHERE establishment_id = ?")
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();
    let sale = Sale::of(&session, "none", &burger, vec![pix(1990)]);
    let outcome = key(pos.sell(&pos.owner, sale).await);
    assert!(outcome.starts_with("error."), "{outcome}");
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM orders WHERE establishment_id = ?")
            .await,
        0
    );
}

#[tokio::test]
async fn pos_10_expiry_stops_sales_and_lets_the_open_session_finish() {
    let pos = Pos::new("pos-expiry").await;
    let burger = pos.product("Burger", 1990).await;
    let second = pos.register("Caixa 2").await;
    let session = pos.open_own(4_000).await;
    let tenders = vec![cash(1990, 1990)];
    let sale = pos
        .sell(&pos.owner, Sale::of(&session, "before", &burger, tenders))
        .await
        .unwrap();
    // The grant ended yesterday and the session started the day before.
    for sql in [
        "UPDATE pos_cash_sessions SET business_date = date('now', '-2 day') WHERE establishment_id = ?",
        "UPDATE entitlement_grants SET ends_on = date('now', '-1 day') WHERE establishment_id = ?",
    ] {
        sqlx::query(sql)
            .bind(&pos.est)
            .execute(&pos.pool)
            .await
            .unwrap();
    }

    let next = Sale::of(&session, "after", &burger, vec![cash(1990, 1990)]);
    assert_ne!(key(pos.sell(&pos.owner, next).await), "ok");
    assert_ne!(key(pos.open(&pos.owner, &second, 0).await), "ok");
    assert_ne!(add_stock(&pos, &pos.owner, "Copo").await, "ok");
    pos.move_cash(&pos.owner, &session, CashMovementKind::Withdrawal, 100)
        .await
        .unwrap();
    // The page offers what the server still accepts.
    let page = body(
        crate::support::get(
            &pos.app,
            &pos.owner.login,
            &format!("/dashboard/pos/sessions/{}", session.id),
        )
        .await,
    )
    .await;
    assert!(page.contains(&format!("/sessions/{}/movements", session.id)));
    assert!(page.contains(&format!("/sessions/{}/count", session.id)));

    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Cash, 90, None)
        .await
        .unwrap();
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    let closed = pos
        .close(&pos.owner, &counted, [5_800, 0, 0], "")
        .await
        .unwrap();
    assert_eq!(closed.difference_cash_centavos, Some(0));
}

#[tokio::test]
async fn pos_14_suspension_stops_sales_and_lets_the_open_session_finish() {
    let pos = Pos::new("pos-suspended").await;
    let burger = pos.product("Burger", 1990).await;
    let second = pos.register("Caixa 2").await;
    let session = pos.open_own(4_000).await;
    let sale = Sale::of(&session, "before", &burger, vec![cash(1990, 1990)]).kept_open();
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    pos.suspend().await;

    let next = Sale::of(&session, "after", &burger, vec![cash(1990, 1990)]);
    let denied = key(pos.sell(&pos.owner, next).await);
    assert_ne!(denied, "ok");
    assert_eq!(key(pos.open(&pos.owner, &second, 0).await), denied);
    pos.move_cash(&pos.owner, &session, CashMovementKind::Withdrawal, 500)
        .await
        .unwrap();
    pos.cancel(&pos.owner, &sale.order_id).await.unwrap();
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    let closed = pos
        .close(&pos.owner, &counted, [3_500, 0, 0], "")
        .await
        .unwrap();
    assert_eq!(closed.difference_cash_centavos, Some(0));
}

#[tokio::test]
async fn cashier_cannot_do_what_belongs_to_owners_and_managers() {
    let pos = Pos::new("pos-roles").await;
    let cashier = pos.cashier("cashier-roles@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let sale = Sale::of(&session, "sale", &burger, vec![cash(1990, 1990)]);
    let sale = pos.sell(&cashier, sale).await.unwrap();

    let denied = "error.permission_denied";
    let refund = pos.refund(&cashier, &sale.order_id, TenderMethod::Cash, 1, None);
    assert_eq!(key(refund.await), denied);
    assert_eq!(key(pos.cancel(&cashier, &sale.order_id).await), denied);
    assert_eq!(add_stock(&pos, &cashier, "Copo").await, denied);
    let settings = setup::save_settings(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        cashier.role,
        10_000,
        1,
        "80mm",
    )
    .await;
    assert_eq!(key(settings), denied);
    let export = export_pos_data(&pos.pool, &pos.catalog, ENFORCED, &pos.est, cashier.role).await;
    assert_eq!(key(export), denied);

    // A deactivated operator keeps the role and loses the drawer.
    let operator_id: String =
        sqlx::query_scalar("SELECT id FROM pos_operators WHERE account_id = ?")
            .bind(cashier.id())
            .fetch_one(&pos.pool)
            .await
            .unwrap();
    let toggled = setup::toggle_operator(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        pos.owner.role,
        &operator_id,
    )
    .await;
    assert!(!toggled.unwrap());
    let supply = pos.move_cash(&cashier, &session, CashMovementKind::Supply, 1);
    assert_eq!(key(supply.await), "pos.error.operator_required");
}

#[tokio::test]
async fn pos_09_ids_of_another_establishment_are_not_found_and_nothing_changes() {
    let ours = Pos::new("pos-ours").await;
    let theirs = ours.neighbour("pos-theirs").await;
    let burger = ours.product("Burger", 1990).await;
    let session = ours.open_own(1_000).await;
    let open = Sale::of(&session, "open", &burger, vec![cash(1990, 1990)]).kept_open();
    let open = ours.sell(&ours.owner, open).await.unwrap();
    let done = Sale::of(&session, "done", &burger, vec![cash(1990, 1990)]);
    let done = ours.sell(&ours.owner, done).await.unwrap();
    let item = stock_item(&ours, &ours.owner, "Copo");
    let item = create_item(&ours.pool, &ours.catalog, ENFORCED, item)
        .await
        .unwrap();
    let row = pos_sales::get_by_order(&ours.pool, &ours.est, &open.order_id)
        .await
        .unwrap()
        .unwrap();

    let intruder = &theirs.owner;
    let missing = "error.not_found";
    let foreign_session = Sale::of(&session, "x", &burger, vec![pix(1990)]);
    assert_eq!(key(theirs.sell(intruder, foreign_session).await), missing);
    let own_session = theirs.open_own(5_000).await;
    let foreign_product = Sale::of(&own_session, "y", &burger, vec![pix(1990)]);
    assert_eq!(
        key(theirs.sell(intruder, foreign_product).await),
        "pos.error.product_unavailable"
    );
    let register = theirs.open(intruder, &ours.register_id, 0).await;
    assert_eq!(key(register), missing);
    let kind = CashMovementKind::Withdrawal;
    assert_eq!(
        key(theirs.move_cash(intruder, &session, kind, 1).await),
        missing
    );
    assert_eq!(key(theirs.count(intruder, &session).await), missing);
    assert_eq!(
        key(theirs.close(intruder, &session, [0, 0, 0], "").await),
        missing
    );
    assert_eq!(key(theirs.cancel(intruder, &open.order_id).await), missing);
    let advanced = advance_sale(
        &theirs.pool,
        &theirs.catalog,
        ENFORCED,
        &theirs.est,
        &open.order_id,
        row.order_version,
        intruder.id(),
        intruder.role,
    )
    .await;
    assert_eq!(key(advanced), missing);
    let reprint = receipts::reprint(
        &theirs.pool,
        &theirs.catalog,
        ENFORCED,
        &theirs.est,
        intruder.role,
        &done.receipt_id,
    )
    .await;
    assert_eq!(key(reprint), missing);
    let loss = record_movement(
        &theirs.pool,
        &theirs.catalog,
        ENFORCED,
        RecordStockMovementInput {
            establishment_id: &theirs.est,
            actor_role: intruder.role,
            actor_account_id: intruder.id(),
            stock_item_id: &item,
            idempotency_key: "form",
            kind: StockMovementKind::Loss,
            quantity: 1,
            reason: "x",
        },
    )
    .await;
    assert_eq!(key(loss), missing);
    let linked = CreateStockItemInput {
        product_id: Some(&burger),
        ..stock_item(&theirs, intruder, "Pão")
    };
    let linked = create_item(&theirs.pool, &theirs.catalog, ENFORCED, linked).await;
    assert_eq!(key(linked), missing);

    // A refund of our sale cannot leave through their drawer either.
    let drawer = Some(own_session.id.as_str());
    let refund = ours
        .refund(&ours.owner, &done.order_id, TenderMethod::Cash, 1, drawer)
        .await;
    assert_eq!(key(refund), missing);

    let unchanged = pos_sales::get_by_order(&ours.pool, &ours.est, &open.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.order_version, row.order_version);
    assert_eq!(
        ours.number("SELECT COUNT(*) FROM pos_cash_movements WHERE establishment_id = ?")
            .await,
        3
    );
}
