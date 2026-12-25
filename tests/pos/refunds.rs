//! Refunds and cancellations: the payment sets the limit, and the drawer never goes below
//! zero or pays for someone else's sale.

use chrono::Utc;
use qrcardapio::application::commerce::payments;
use qrcardapio::application::pos::sale_refunds::{RefundSaleInput, refund_sale};
use qrcardapio::domain::commerce::order::OrderEventContext;
use qrcardapio::domain::commerce::order_payment::{PaymentOperation, RefundReason};
use qrcardapio::domain::commerce::state_machine::Actor;
use qrcardapio::domain::pos::CashMovementKind;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;
use qrcardapio::infrastructure::database::queries::{pos_movements, pos_receipts, pos_sales};

use crate::harness::*;

const TENDER_REFUNDS: &str = "SELECT COALESCE(SUM(amount_centavos), 0) FROM pos_sale_tender_refunds WHERE establishment_id = ?";
const CASH_REFUNDS: &str = "SELECT COALESCE(SUM(amount_centavos), 0) FROM pos_cash_movements WHERE establishment_id = ? AND kind = 'cash_refund'";

async fn drawer(pos: &Pos, session: &PosCashSession) -> i64 {
    pos_movements::summarize_session(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap()
        .expected_cash_centavos()
        .unwrap()
}

#[tokio::test]
async fn cancelling_after_a_refund_returns_only_what_the_payment_still_holds() {
    let pos = Pos::new("pos-cap").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(0).await;
    let tenders = vec![cash(1000, 1000), pix(990)];
    let sale = Sale::of(&session, "cap", &burger, tenders).kept_open();
    let sale = pos.sell(&pos.owner, sale).await.unwrap();

    // Commerce Core refunds the payment without choosing a tender.
    let payment = pos.payment(&sale.order_id).await;
    payments::refund(
        &pos.pool,
        PaymentOperation {
            establishment_id: &pos.est,
            order_id: &sale.order_id,
            payment_id: &payment.id,
            expected_version: payment.version,
            actor: Actor::Owner,
            actor_account_id: pos.owner.id(),
            event_context: OrderEventContext::default(),
        },
        300,
        RefundReason::CustomerRequest,
        Utc::now(),
    )
    .await
    .unwrap();

    pos.cancel(&pos.owner, &sale.order_id).await.unwrap();
    let payment = pos.payment(&sale.order_id).await;
    assert_eq!(payment.refunded_centavos, 1990);
    assert_eq!(pos.number(TENDER_REFUNDS).await, 1690);
    assert_eq!(pos.number(CASH_REFUNDS).await, 1000);
    assert_eq!(drawer(&pos, &session).await, 0);
}

#[tokio::test]
async fn refund_by_another_method_keeps_tenders_and_payment_equal() {
    let pos = Pos::new("pos-other").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(0).await;
    let tenders = vec![cash(1000, 1000), pix(990)];
    let sale = pos
        .sell(&pos.owner, Sale::of(&session, "other", &burger, tenders))
        .await
        .unwrap();
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Pix, 1500, None)
        .await
        .unwrap();
    let excess = pos
        .refund(&pos.owner, &sale.order_id, TenderMethod::Cash, 491, None)
        .await;
    assert_eq!(key(excess), "commerce.invalid_refund_amount");
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Cash, 490, None)
        .await
        .unwrap();
    assert_eq!(pos.number(TENDER_REFUNDS).await, 1990);
    assert_eq!(pos.number(CASH_REFUNDS).await, 490);
    assert_eq!(pos.payment(&sale.order_id).await.refunded_centavos, 1990);
}

#[tokio::test]
async fn only_a_completed_sale_is_refunded_and_a_repeated_form_refunds_once() {
    let pos = Pos::new("pos-once").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(0).await;
    let open = Sale::of(&session, "open", &burger, vec![pix(1990)]).kept_open();
    let open = pos.sell(&pos.owner, open).await.unwrap();
    let early = pos
        .refund(&pos.owner, &open.order_id, TenderMethod::Pix, 100, None)
        .await;
    assert_eq!(key(early), "pos.error.refund_requires_completed");

    let done = Sale::of(&session, "done", &burger, vec![pix(1990)]);
    let done = pos.sell(&pos.owner, done).await.unwrap();
    let cancelled = pos.cancel(&pos.owner, &done.order_id).await;
    assert_eq!(key(cancelled), "pos.error.completed_must_refund");
    let seen = pos.payment(&done.order_id).await.version;
    let submit = async || {
        key(refund_sale(
            &pos.pool,
            &pos.catalog,
            ENFORCED,
            RefundSaleInput {
                establishment_id: &pos.est,
                order_id: &done.order_id,
                actor_account_id: pos.owner.id(),
                actor_role: pos.owner.role,
                method: TenderMethod::Pix,
                amount_centavos: 500,
                reason: RefundReason::CustomerRequest,
                expected_payment_version: seen,
                cash_session_id: None,
            },
        )
        .await)
    };
    assert_eq!(submit().await, "ok");
    assert_eq!(submit().await, "commerce.payment_state_conflict");
    assert_eq!(pos.payment(&done.order_id).await.refunded_centavos, 500);
}

#[tokio::test]
async fn cash_going_back_never_exceeds_the_drawer() {
    let pos = Pos::new("pos-empty").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(500).await;
    let card_sale = Sale::of(&session, "card", &burger, vec![card(1990)]);
    let card_sale = pos.sell(&pos.owner, card_sale).await.unwrap();
    let beyond = pos
        .refund(
            &pos.owner,
            &card_sale.order_id,
            TenderMethod::Cash,
            501,
            None,
        )
        .await;
    assert_eq!(key(beyond), "pos.error.insufficient_cash");
    assert_eq!(pos.number(TENDER_REFUNDS).await, 0);
    assert_eq!(pos.payment(&card_sale.order_id).await.refunded_centavos, 0);
    pos.refund(
        &pos.owner,
        &card_sale.order_id,
        TenderMethod::Cash,
        500,
        None,
    )
    .await
    .unwrap();
    assert_eq!(drawer(&pos, &session).await, 0);

    // The same limit stops a cancellation, and the order stays as it was.
    let cash_sale = Sale::of(&session, "cash", &burger, vec![cash(1990, 1990)]).kept_open();
    let cash_sale = pos.sell(&pos.owner, cash_sale).await.unwrap();
    pos.move_cash(&pos.owner, &session, CashMovementKind::Withdrawal, 1)
        .await
        .unwrap();
    let cancelled = pos.cancel(&pos.owner, &cash_sale.order_id).await;
    assert_eq!(key(cancelled), "pos.error.insufficient_cash");
    let row = pos_sales::get_by_order(&pos.pool, &pos.est, &cash_sale.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.order_state, "accepted");
    assert_eq!(drawer(&pos, &session).await, 1989);
}

#[tokio::test]
async fn pos_07_cash_refund_uses_a_named_the_sale_or_the_own_drawer_only() {
    let pos = Pos::new("pos-drawer").await;
    let burger = pos.product("Burger", 1000).await;
    let manager = pos.manager("manager-drawer@example.test").await;
    let cashier = pos.cashier("cashier-drawer@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();

    let sold_in = pos.open_own(1_000).await;
    let sale = Sale::of(&sold_in, "sale", &burger, vec![cash(1000, 1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    let cash_back = async |session: Option<&str>| {
        key(pos
            .refund(&manager, &sale.order_id, TenderMethod::Cash, 100, session)
            .await)
    };

    // Money leaves a drawer only by the hand of someone with an operator profile.
    assert_eq!(cash_back(None).await, "pos.error.operator_required");
    pos.operator(manager.id(), "MGR").await.unwrap();
    assert_eq!(cash_back(None).await, "ok");
    assert_eq!(drawer(&pos, &sold_in).await, 1_900);

    let counted = pos.count(&pos.owner, &sold_in).await.unwrap();
    pos.close(&pos.owner, &counted, [1_900, 0, 0], "")
        .await
        .unwrap();
    let second = pos.register("Caixa 2").await;
    let of_cashier = pos.open(&cashier, &second, 700).await.unwrap();

    // The open register of the cashier is not a fallback.
    assert_eq!(
        cash_back(None).await,
        "pos.error.cash_session_required_for_cash_refund"
    );
    assert_eq!(drawer(&pos, &of_cashier).await, 700);
    assert_eq!(
        cash_back(Some(&sold_in.id)).await,
        "pos.error.session_not_open"
    );
    assert_eq!(cash_back(Some("unknown")).await, "error.not_found");
    assert_eq!(cash_back(Some(&of_cashier.id)).await, "ok");
    assert_eq!(drawer(&pos, &of_cashier).await, 600);

    let of_manager = pos.open(&manager, &pos.register_id, 300).await.unwrap();
    assert_eq!(cash_back(None).await, "ok");
    assert_eq!(drawer(&pos, &of_manager).await, 200);
    assert_eq!(drawer(&pos, &of_cashier).await, 600);

    // Without any cash in play, no session is needed.
    let other_method = pos
        .refund(&manager, &sale.order_id, TenderMethod::Pix, 100, None)
        .await;
    assert_eq!(key(other_method), "ok");
}

#[tokio::test]
async fn pos_06_15_manager_cancels_a_paid_sale_and_the_cashier_cannot() {
    let pos = Pos::new("pos-cancel").await;
    let burger = pos.product("Burger", 1990).await;
    let manager = pos.manager("manager-cancel@example.test").await;
    pos.operator(manager.id(), "MGR").await.unwrap();
    let cashier = pos.cashier("cashier-cancel@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let session = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let sale = Sale::of(&session, "sale", &burger, vec![cash(1990, 2000)]).kept_open();
    let sale = pos.sell(&cashier, sale).await.unwrap();

    let denied = pos.cancel(&cashier, &sale.order_id).await;
    assert_eq!(key(denied), "error.permission_denied");
    let receipt_id = pos.cancel(&manager, &sale.order_id).await.unwrap();
    let receipt = pos_receipts::get(&pos.pool, &pos.est, &receipt_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.non_fiscal_label, "Documento sin valor fiscal");
    assert_eq!(receipt.receipt_number, sale.receipt_number + 1);
    assert_eq!(pos.events("OrderCancelled").await.len(), 1);
    assert_eq!(pos.events("PaymentRefunded").await.len(), 1);
    assert_eq!(pos.number(CASH_REFUNDS).await, 1990);
    assert_eq!(drawer(&pos, &session).await, 0);

    // Whoever cancelled moved the cash, not the operator who opened the drawer.
    let movements = pos_movements::list_for_session(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap();
    let refund = movements
        .iter()
        .find(|movement| movement.kind == "cash_refund")
        .unwrap();
    assert_eq!(refund.operator_code, "MGR");
    let again = pos.cancel(&manager, &sale.order_id).await;
    assert_eq!(key(again), "commerce.order_state_conflict");
}
