//! One submission writes once, and no amount or quantity is large enough to block a closing.

use qrcardapio::application::pos::setup;
use qrcardapio::application::pos::stock::{
    CreateStockItemInput, RecordStockMovementInput, create_item, record_movement,
};
use qrcardapio::domain::pos::amounts::{MAX_STOCK_UNITS, MAX_TYPED_CENTAVOS};
use qrcardapio::domain::pos::{CashMovementKind, StockMovementKind};
use qrcardapio::infrastructure::database::queries::pos_movements;

use crate::harness::*;

const TOO_MUCH: &str = "pos.error.math_overflow";

async fn drawer(pos: &Pos, session_id: &str) -> i64 {
    pos_movements::summarize_session(&pos.pool, &pos.est, session_id)
        .await
        .unwrap()
        .expected_cash_centavos()
        .unwrap()
}

#[tokio::test]
async fn a_repeated_supply_or_withdrawal_form_moves_the_cash_once() {
    let pos = Pos::new("pos-twice").await;
    let session = pos.open_own(1_000).await;
    let owner = &pos.owner;
    for (form, kind, amount, left) in [
        ("form-supply", CashMovementKind::Supply, 500, 1_500),
        ("form-withdrawal", CashMovementKind::Withdrawal, 1_200, 300),
    ] {
        let first = pos
            .submit_movement(owner, &session, form, kind, amount)
            .await
            .unwrap();
        // The drawer no longer holds the withdrawn amount, and the retry still succeeds.
        let again = pos
            .submit_movement(owner, &session, form, kind, amount)
            .await
            .unwrap();
        assert!(!first.replayed && again.replayed);
        assert_eq!(again.id, first.id);
        assert_eq!(drawer(&pos, &session.id).await, left);
        let other_amount = pos
            .submit_movement(owner, &session, form, kind, amount + 1)
            .await;
        assert_eq!(key(other_amount), "pos.error.idempotency_mismatch");
    }
    for form in ["", " ", &"x".repeat(129)] {
        let refused = pos
            .submit_movement(owner, &session, form, CashMovementKind::Supply, 1)
            .await;
        assert_eq!(key(refused), "pos.error.invalid_idempotency_key");
    }

    // The retry of a request whose answer was lost is accepted after the count started.
    pos.count(owner, &session).await.unwrap();
    let late = pos
        .submit_movement(
            owner,
            &session,
            "form-supply",
            CashMovementKind::Supply,
            500,
        )
        .await
        .unwrap();
    assert!(late.replayed);
    assert_eq!(drawer(&pos, &session.id).await, 300);

    // The key belongs to the establishment.
    let other = pos.neighbour("pos-twice-other").await;
    let theirs = other.open_own(0).await;
    let first = other
        .submit_movement(
            &other.owner,
            &theirs,
            "form-supply",
            CashMovementKind::Supply,
            500,
        )
        .await
        .unwrap();
    assert!(!first.replayed);
}

#[tokio::test]
async fn huge_amounts_are_refused_and_the_session_still_closes() {
    let pos = Pos::new("pos-huge").await;
    let burger = pos.product("Burger", 1000).await;
    let second = pos.register("Caixa 2").await;
    for amount in [MAX_TYPED_CENTAVOS + 1, i64::MAX] {
        let opened = pos.open(&pos.owner, &second, amount).await;
        assert_eq!(key(opened), TOO_MUCH);
        let settings = setup::save_settings(
            &pos.pool,
            &pos.catalog,
            ENFORCED,
            &pos.est,
            pos.owner.role,
            1_000,
            amount,
            "80mm",
        )
        .await;
        assert_eq!(key(settings), TOO_MUCH);
    }
    let session = pos.open_own(MAX_TYPED_CENTAVOS).await;
    for kind in [CashMovementKind::Supply, CashMovementKind::Withdrawal] {
        for amount in [MAX_TYPED_CENTAVOS + 1, i64::MAX] {
            let moved = pos.move_cash(&pos.owner, &session, kind, amount).await;
            assert_eq!(key(moved), TOO_MUCH);
        }
    }
    let tenders = vec![cash(1000, i64::MAX)];
    let sold = pos
        .sell(&pos.owner, Sale::of(&session, "huge", &burger, tenders))
        .await;
    assert_eq!(key(sold), TOO_MUCH);

    // The largest accepted amounts add up, and the difference is what is left over the count.
    pos.move_cash(
        &pos.owner,
        &session,
        CashMovementKind::Supply,
        MAX_TYPED_CENTAVOS,
    )
    .await
    .unwrap();
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    for amounts in [
        [MAX_TYPED_CENTAVOS + 1, 0, 0],
        [0, i64::MAX, 0],
        [0, 0, i64::MIN],
    ] {
        let refused = pos.close(&pos.owner, &counted, amounts, "").await;
        assert_eq!(key(refused), TOO_MUCH);
    }
    // Pix and card can be negative after refunds. Cash in a drawer cannot.
    let negative = pos.close(&pos.owner, &counted, [-1, 0, 0], "").await;
    assert_eq!(key(negative), "pos.error.invalid_amount");
    let closed = pos
        .close(
            &pos.owner,
            &counted,
            [MAX_TYPED_CENTAVOS, 0, 0],
            "Cofre lotado",
        )
        .await
        .unwrap();
    assert_eq!(closed.difference_cash_centavos, Some(-MAX_TYPED_CENTAVOS));
}

#[tokio::test]
async fn stock_quantities_have_a_limit() {
    let pos = Pos::new("pos-units").await;
    let owner = &pos.owner;
    let refused = "pos.error.invalid_stock_quantity";
    let create = async |initial_units, low_stock_threshold| {
        create_item(
            &pos.pool,
            &pos.catalog,
            ENFORCED,
            CreateStockItemInput {
                establishment_id: &pos.est,
                actor_role: owner.role,
                actor_account_id: owner.id(),
                product_id: None,
                name: "Copo",
                unit: "un",
                low_stock_threshold,
                initial_units,
            },
        )
        .await
    };
    assert_eq!(key(create(i64::MAX, 0).await), refused);
    assert_eq!(key(create(0, MAX_STOCK_UNITS + 1).await), refused);
    let item = create(MAX_STOCK_UNITS, 0).await.unwrap();
    for (kind, quantity) in [
        (StockMovementKind::Entry, i64::MAX),
        (StockMovementKind::Loss, MAX_STOCK_UNITS + 1),
        (StockMovementKind::Adjustment, i64::MIN),
    ] {
        let moved = record_movement(
            &pos.pool,
            &pos.catalog,
            ENFORCED,
            RecordStockMovementInput {
                establishment_id: &pos.est,
                actor_role: owner.role,
                actor_account_id: owner.id(),
                stock_item_id: &item,
                idempotency_key: "form",
                kind,
                quantity,
                reason: "x",
            },
        )
        .await;
        assert_eq!(key(moved), refused);
    }
}
