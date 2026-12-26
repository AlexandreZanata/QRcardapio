//! Cash sessions: reconciliation to the centavo, states, and concurrent use of one drawer.

use std::sync::Arc;

use qrcardapio::application::pos::closing::load_closing_report;
use qrcardapio::application::pos::sessions::reopen_session;
use qrcardapio::domain::pos::CashMovementKind;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::infrastructure::database::queries::pos_movements;
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::harness::*;

async fn reopen(pos: &Pos, member: &Member, session: &PosCashSession) -> &'static str {
    key(reopen_session(
        &pos.pool,
        &pos.catalog,
        ENFORCED,
        &pos.est,
        &session.id,
        session.version,
        member.id(),
        member.role,
        "Recontar",
    )
    .await)
}

#[tokio::test]
async fn pos_01_exact_count_closes_with_no_difference() {
    let pos = Pos::new("pos-exact").await;
    let coffee = pos.product("Espresso", 1000).await;
    let session = pos.open_own(10_000).await;
    for sale in ["one", "two", "three"] {
        let tenders = vec![cash(1000, 1500)];
        pos.sell(&pos.owner, Sale::of(&session, sale, &coffee, tenders))
            .await
            .unwrap();
    }
    pos.move_cash(&pos.owner, &session, CashMovementKind::Supply, 5_000)
        .await
        .unwrap();
    pos.move_cash(&pos.owner, &session, CashMovementKind::Withdrawal, 2_000)
        .await
        .unwrap();

    let counted = pos.count(&pos.owner, &session).await.unwrap();
    // The transition keeps the same notes, so the longest accepted ones must fit in both.
    let notes = "x".repeat(300);
    let closed = pos
        .close(&pos.owner, &counted, [16_000, 0, 0], &notes)
        .await
        .unwrap();
    assert_eq!(closed.expected_cash_centavos, Some(16_000));
    assert_eq!(closed.difference_cash_centavos, Some(0));
    assert_eq!(pos.events("CashRegisterOpened").await.len(), 1);
    assert_eq!(pos.events("CashRegisterClosed").await.len(), 1);

    // A closed session never reopens, through the use case or through SQL.
    assert_eq!(
        reopen(&pos, &pos.owner, &closed).await,
        "pos.error.session_state_conflict"
    );
    assert!(
        sqlx::query("UPDATE pos_cash_sessions SET state = 'open' WHERE id = ?")
            .bind(&session.id)
            .execute(&pos.pool)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn pos_02_shortage_is_recorded_and_never_corrected() {
    let pos = Pos::new("pos-short").await;
    let session = pos.open_own(2_000).await;
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    let closed = pos
        .close(&pos.owner, &counted, [1_500, 0, 0], "Falta")
        .await
        .unwrap();
    assert_eq!(closed.expected_cash_centavos, Some(2_000));
    assert_eq!(closed.difference_cash_centavos, Some(-500));
    let summary = pos_movements::summarize_session(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(summary.expected_cash_centavos(), Ok(2_000));
}

#[tokio::test]
async fn pos_03_04_one_live_session_per_register_and_counting_freezes_the_drawer() {
    let pos = Pos::new("pos-states").await;
    let coffee = pos.product("Espresso", 1000).await;
    let session = pos.open_own(3_000).await;
    let again = pos.open(&pos.owner, &pos.register_id, 0).await;
    assert_eq!(key(again), "pos.error.register_already_open");

    let counting = pos.count(&pos.owner, &session).await.unwrap();
    let withdrawal = pos
        .move_cash(&pos.owner, &session, CashMovementKind::Withdrawal, 100)
        .await;
    assert_eq!(key(withdrawal), "pos.error.session_not_open");
    let tenders = vec![cash(1000, 1000)];
    let sale = pos
        .sell(&pos.owner, Sale::of(&session, "late", &coffee, tenders))
        .await;
    assert_eq!(key(sale), "pos.error.session_not_open");
    assert!(
        sqlx::query(
            "INSERT INTO pos_cash_movements (id, establishment_id, cash_session_id, operator_id, kind, amount_centavos, gross_centavos, change_centavos, reason, created_at)
             VALUES (?, ?, ?, ?, 'supply', 100, 100, 0, 'bypass', datetime('now'))",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(&pos.est)
        .bind(&session.id)
        .bind(&counting.opened_by_operator_id)
        .execute(&pos.pool)
        .await
        .is_err()
    );

    // Only an owner or manager reopens the count.
    let cashier = pos.cashier("cashier-states@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    assert_eq!(
        reopen(&pos, &cashier, &counting).await,
        "error.permission_denied"
    );
    assert_eq!(reopen(&pos, &pos.owner, &counting).await, "ok");
    pos.move_cash(&pos.owner, &session, CashMovementKind::Withdrawal, 100)
        .await
        .unwrap();
}

#[tokio::test]
async fn closed_report_keeps_the_amounts_the_count_was_compared_with() {
    let pos = Pos::new("pos-report").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(0).await;
    let tenders = vec![pix(1000), card(990)];
    let sale = pos
        .sell(&pos.owner, Sale::of(&session, "sale", &burger, tenders))
        .await
        .unwrap();
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    pos.close(&pos.owner, &counted, [0, 1000, 900], "")
        .await
        .unwrap();

    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Pix, 400, None)
        .await
        .unwrap();
    let report = load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap();
    assert_eq!(report.pix.expected_centavos, 1000);
    assert_eq!(report.pix.counted_centavos, Some(1000));
    assert_eq!(report.pix.difference_centavos, Some(0));
    assert_eq!(report.card.expected_centavos, 990);
    assert_eq!(report.card.difference_centavos, Some(-90));
    // The refund was made after this session, so its live totals keep agreeing with the count.
    assert_eq!(report.totals.pix_net_centavos, 1000);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_sales_withdrawals_and_closing_reconcile_to_the_centavo() {
    let pos = Arc::new(Pos::new("pos-race").await);
    let combo = pos.product("Combo", 1500).await;
    let session = pos.open_own(10_000).await;

    let mut others = JoinSet::new();
    for sale in 0..6 {
        let (pos, session, combo) = (pos.clone(), session.clone(), combo.clone());
        others.spawn(async move {
            let sale_key = format!("race-{sale}");
            let tenders = vec![cash(1500, 2000)];
            let sale = Sale::of(&session, &sale_key, &combo, tenders);
            key(pos.sell(&pos.owner, sale).await)
        });
    }
    for _ in 0..2 {
        let (pos, session) = (pos.clone(), session.clone());
        others.spawn(async move {
            let kind = CashMovementKind::Withdrawal;
            key(pos.move_cash(&pos.owner, &session, kind, 1000).await)
        });
    }
    let counted = pos.count(&pos.owner, &session).await.unwrap();
    for outcome in others.join_all().await {
        assert!(
            ["ok", "pos.error.session_not_open"].contains(&outcome),
            "{outcome}"
        );
    }

    let from_rows: i64 = pos_movements::list_for_session(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap()
        .iter()
        .map(|movement| match movement.kind.as_str() {
            "opening_float" | "supply" => movement.amount_centavos,
            "cash_sale" => movement.gross_centavos - movement.change_centavos,
            "withdrawal" | "cash_refund" => -movement.amount_centavos,
            other => panic!("unexpected movement {other}"),
        })
        .sum();
    let closed = pos
        .close(&pos.owner, &counted, [from_rows, 0, 0], "")
        .await
        .unwrap();
    assert_eq!(closed.expected_cash_centavos, Some(from_rows));
    assert_eq!(closed.difference_cash_centavos, Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_withdrawals_never_take_more_than_the_drawer_holds() {
    let pos = Arc::new(Pos::new("pos-overdraw").await);
    let session = pos.open_own(1_000).await;
    let mut withdrawals = JoinSet::new();
    for _ in 0..4 {
        let (pos, session) = (pos.clone(), session.clone());
        withdrawals.spawn(async move {
            let kind = CashMovementKind::Withdrawal;
            key(pos.move_cash(&pos.owner, &session, kind, 600).await)
        });
    }
    let mut outcomes = withdrawals.join_all().await;
    outcomes.sort_unstable();
    assert_eq!(
        outcomes,
        [
            "ok",
            "pos.error.insufficient_cash",
            "pos.error.insufficient_cash",
            "pos.error.insufficient_cash"
        ]
    );
}
