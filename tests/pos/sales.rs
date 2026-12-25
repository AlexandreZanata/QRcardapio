//! Counter sales: split tenders, idempotency, events, discounts, order steps, and stock.

use qrcardapio::application::pos::sale_progress::advance_sale;
use qrcardapio::application::pos::stock::{CreateStockItemInput, create_item};
use qrcardapio::domain::pos::DiscountInput;
use qrcardapio::infrastructure::database::queries::{pos_movements, pos_sales, pos_tenders};
use serde_json::{Value, json};

use crate::harness::*;

/// Payload of the only `PosSaleRegistered` of this order, checked against its JSON Schema.
async fn registered_payload(pos: &Pos, order_id: &str) -> Value {
    let events: Vec<_> = pos
        .events("PosSaleRegistered")
        .await
        .into_iter()
        .filter(|event| event.aggregate_id == order_id)
        .collect();
    assert_eq!(events.len(), 1);
    let payload: Value = serde_json::from_str(&events[0].payload).unwrap();

    let schema: Value = serde_json::from_str(include_str!(
        "../../contracts/events/schemas/PosSaleRegistered.v1.json"
    ))
    .unwrap();
    assert_fields(&schema, &payload);
    let tender = &schema["properties"]["tenders"]["items"];
    let methods = tender["properties"]["method"]["enum"].as_array().unwrap();
    let mut settled = 0;
    for entry in payload["tenders"].as_array().unwrap() {
        assert_fields(tender, entry);
        assert!(methods.contains(&entry["method"]), "{entry}");
        settled += entry["amount_centavos"].as_i64().unwrap();
    }
    assert_eq!(settled, payload["total_centavos"]);
    payload
}

/// The object has every required field of its schema and nothing else.
fn assert_fields(schema: &Value, value: &Value) {
    assert_eq!(schema["additionalProperties"], false);
    let mut required: Vec<_> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let mut present: Vec<_> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    required.sort_unstable();
    present.sort_unstable();
    assert_eq!(present, required);
}

#[tokio::test]
async fn pos_05_08_13_cashier_split_sale_is_registered_once_and_completed() {
    let pos = Pos::new("pos-split").await;
    let cashier = pos.cashier("cashier-split@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open(&cashier, &pos.register_id, 5_000).await.unwrap();
    let split = || Sale::of(&session, "split", &burger, vec![cash(1000, 2000), pix(990)]);

    let sale = pos.sell(&cashier, split()).await.unwrap();
    assert!(!sale.replayed);
    assert_eq!(sale.total_change_centavos, 1000);
    let again = pos.sell(&cashier, split()).await.unwrap();
    assert!(again.replayed);
    assert_eq!(again.order_id, sale.order_id);
    assert_eq!(again.receipt_number, sale.receipt_number);

    // One Commerce Core payment holds the total, and its tenders add up to it.
    let payment = pos.payment(&sale.order_id).await;
    assert_eq!(payment.amount_centavos, 1990);
    let tenders = pos_tenders::list_for_order(&pos.pool, &pos.est, &sale.order_id)
        .await
        .unwrap();
    let split: Vec<_> = tenders
        .iter()
        .map(|tender| (tender.method.as_str(), tender.amount_centavos))
        .collect();
    assert_eq!(split, [("cash", 1000), ("pix", 990)]);
    let drawer = pos_movements::summarize_session(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(drawer.expected_cash_centavos(), Ok(6_000));

    for kind in [
        "OrderCreated",
        "OrderAccepted",
        "PaymentConfirmed",
        "OrderCompleted",
    ] {
        assert_eq!(pos.events(kind).await.len(), 1, "{kind}");
    }
    // The event carries what each method settled, not the 2000 handed over.
    let payload = registered_payload(&pos, &sale.order_id).await;
    assert_eq!(payload["cash_session_id"], session.id.as_str());
    assert_eq!(
        payload["tenders"],
        json!([
            {"method": "cash", "amount_centavos": 1000},
            {"method": "pix_on_delivery", "amount_centavos": 990}
        ])
    );
}

#[tokio::test]
async fn discounts_above_the_threshold_need_an_owner_or_manager_password() {
    let pos = Pos::new("pos-discount").await;
    let cashier = pos.cashier("cashier-discount@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    pos.manager("manager-discount@example.test").await;
    let burger = pos.product("Burger", 2000).await;
    let session = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let discounted = |sale_key: &'static str, bps, tenders| Sale {
        lines: vec![line(&burger, 1, DiscountInput::BasisPoints(bps))],
        ..Sale::of(&session, sale_key, &burger, tenders)
    };

    // The default threshold is 10%, included.
    pos.sell(&cashier, discounted("limit", 1000, vec![card(1800)]))
        .await
        .unwrap();
    let denied = "pos.error.discount_approval_required";
    let above = pos
        .sell(&cashier, discounted("above", 1005, vec![card(1799)]))
        .await;
    assert_eq!(key(above), denied);
    for approver in [
        ("manager-discount@example.test", "WrongPassword123"),
        ("cashier-discount@example.test", "TestPassword123"),
        ("nobody@example.test", "TestPassword123"),
    ] {
        let mut sale = discounted("refused", 5000, vec![card(1000)]);
        sale.approver = Some(approver);
        assert_eq!(key(pos.sell(&cashier, sale).await), denied, "{approver:?}");
    }

    // A free sale has no tender, and the approver stays on the record.
    let mut free = discounted("free", 10_000, vec![]);
    free.approver = Some(("manager-discount@example.test", "TestPassword123"));
    let free = pos.sell(&cashier, free).await.unwrap();
    assert_eq!(free.total_centavos, 0);
    let payload = registered_payload(&pos, &free.order_id).await;
    assert_eq!(payload["tenders"], json!([]));
    assert_eq!(
        pos.number(
            "SELECT COUNT(*) FROM pos_sales s JOIN accounts a ON a.id = s.discount_approved_by_account_id
             WHERE s.establishment_id = ? AND a.email = 'manager-discount@example.test'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn tenders_that_do_not_match_the_total_write_nothing() {
    let pos = Pos::new("pos-mismatch").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(0).await;
    for (tenders, refusal) in [
        (vec![], "pos.error.tender_mismatch"),
        (vec![pix(1989)], "pos.error.tender_mismatch"),
        (
            vec![cash(1000, 1000), card(991)],
            "pos.error.tender_mismatch",
        ),
        (
            vec![cash(1990, 1989)],
            "pos.error.insufficient_cash_tendered",
        ),
    ] {
        let sale = Sale::of(&session, "mismatch", &burger, tenders);
        assert_eq!(key(pos.sell(&pos.owner, sale).await), refusal);
    }
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM orders WHERE establishment_id = ?")
            .await,
        0
    );
    assert_eq!(
        pos.number("SELECT COUNT(*) FROM pos_receipts WHERE establishment_id = ?")
            .await,
        0
    );
}

#[tokio::test]
async fn kept_open_sale_advances_one_step_at_a_time_and_refuses_a_stale_screen() {
    let pos = Pos::new("pos-steps").await;
    let cashier = pos.cashier("cashier-steps@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let sale = Sale::of(&session, "open", &burger, vec![card(1990)]).kept_open();
    let sale = pos.sell(&cashier, sale).await.unwrap();
    let advance = async |version| {
        key(advance_sale(
            &pos.pool,
            &pos.catalog,
            ENFORCED,
            &pos.est,
            &sale.order_id,
            version,
            cashier.id(),
            cashier.role,
        )
        .await)
    };
    let row = async || {
        pos_sales::get_by_order(&pos.pool, &pos.est, &sale.order_id)
            .await
            .unwrap()
            .unwrap()
    };

    let accepted = row().await;
    assert_eq!(accepted.order_state, "accepted");
    assert_eq!(advance(accepted.order_version).await, "ok");
    assert_eq!(
        advance(accepted.order_version).await,
        "commerce.order_state_conflict"
    );
    let ready = row().await;
    assert_eq!(ready.order_state, "ready");
    assert_eq!(advance(ready.order_version).await, "ok");
    assert_eq!(row().await.order_state, "completed");
}

#[tokio::test]
async fn pos_12_15_stock_goes_below_zero_with_a_warning_and_comes_back_on_cancel() {
    let pos = Pos::new("pos-stock").await;
    let burger = pos.product("Burger", 1990).await;
    create_item(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        CreateStockItemInput {
            establishment_id: &pos.est,
            actor_role: pos.owner.role,
            actor_account_id: pos.owner.id(),
            product_id: Some(&burger),
            name: "Pão",
            unit: "un",
            low_stock_threshold: 2,
            initial_units: 0,
        },
    )
    .await
    .unwrap();
    let session = pos.open_own(0).await;
    let sale = Sale::of(&session, "stock", &burger, vec![card(1990)]).kept_open();
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    assert!(sale.low_stock_warning);

    let balance = "SELECT balance_units FROM pos_stock_items WHERE establishment_id = ?";
    assert_eq!(pos.number(balance).await, -1);
    let on_menu = "SELECT COUNT(*) FROM products WHERE establishment_id = ? AND is_available = 1";
    assert_eq!(pos.number(on_menu).await, 1);

    pos.cancel(&pos.owner, &sale.order_id).await.unwrap();
    assert_eq!(pos.number(balance).await, 0);
    assert_eq!(
        pos.number("SELECT SUM(delta_units) FROM pos_stock_movements WHERE establishment_id = ?")
            .await,
        0
    );
}
