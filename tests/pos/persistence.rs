//! Rules the migration enforces on its own: history survives the people in it, and only
//! deleting the establishment removes it.

use qrcardapio::domain::pos::CashMovementKind;
use qrcardapio::domain::pos::tenders::TenderMethod;

use crate::harness::*;

/// Rows with an establishment in every POS table but the settings.
const HISTORY: [&str; 13] = [
    "SELECT COUNT(*) FROM pos_operators WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_cash_registers WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_cash_sessions WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_cash_session_transitions WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_cash_movements WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_sales WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_sale_requests WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_sale_line_discounts WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_sale_tenders WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_sale_tender_refunds WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_receipts WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM pos_receipt_sequences WHERE establishment_id = ?",
    "SELECT COUNT(*) FROM orders WHERE establishment_id = ?",
];

/// A cashier with an operator profile, a sale, a refund, and a counted session.
async fn with_history(slug: &str) -> (Pos, Member) {
    let pos = Pos::new(slug).await;
    let cashier = pos.cashier(&format!("cashier-{slug}@example.test")).await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open(&cashier, &pos.register_id, 500).await.unwrap();
    pos.move_cash(&cashier, &session, CashMovementKind::Supply, 100)
        .await
        .unwrap();
    let sale = Sale::of(&session, "sale", &burger, vec![cash(1990, 1990)]);
    let sale = pos.sell(&cashier, sale).await.unwrap();
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Cash, 90, None)
        .await
        .unwrap();
    pos.count(&cashier, &session).await.unwrap();
    (pos, cashier)
}

async fn history(pos: &Pos) -> Vec<i64> {
    let mut rows = Vec::new();
    for sql in HISTORY {
        rows.push(pos.number(sql).await);
    }
    rows
}

#[tokio::test]
async fn removing_a_person_never_removes_cash_history() {
    let (pos, cashier) = with_history("pos-people").await;
    let before = history(&pos).await;
    assert!(before.iter().all(|rows| *rows > 0), "{before:?}");

    let account = sqlx::query("DELETE FROM accounts WHERE id = ?")
        .bind(cashier.id())
        .execute(&pos.pool)
        .await;
    assert!(account.is_err());
    for sql in [
        "DELETE FROM pos_operators WHERE establishment_id = ?",
        "DELETE FROM pos_cash_registers WHERE establishment_id = ?",
        "DELETE FROM pos_cash_sessions WHERE establishment_id = ?",
        "DELETE FROM pos_cash_session_transitions WHERE establishment_id = ?",
        "DELETE FROM pos_cash_movements WHERE establishment_id = ?",
        "DELETE FROM pos_sale_tenders WHERE establishment_id = ?",
        "DELETE FROM pos_sale_tender_refunds WHERE establishment_id = ?",
        "DELETE FROM pos_receipts WHERE establishment_id = ?",
        "DELETE FROM orders WHERE establishment_id = ?",
    ] {
        let deleted = sqlx::query(sql).bind(&pos.est).execute(&pos.pool).await;
        assert!(deleted.is_err(), "{sql}");
    }
    assert_eq!(history(&pos).await, before);

    // A profile without any history is kept as well.
    let idle = pos.cashier("idle-pos-people@example.test").await;
    pos.operator(idle.id(), "IDL").await.unwrap();
    let account = sqlx::query("DELETE FROM accounts WHERE id = ?")
        .bind(idle.id())
        .execute(&pos.pool)
        .await;
    assert!(account.is_err());
    sqlx::query("DELETE FROM pos_operators WHERE account_id = ?")
        .bind(idle.id())
        .execute(&pos.pool)
        .await
        .unwrap();

    // Losing the role is how someone leaves the team, and it keeps the history too.
    sqlx::query("DELETE FROM establishment_member_roles WHERE account_id = ?")
        .bind(cashier.id())
        .execute(&pos.pool)
        .await
        .unwrap();
    assert_eq!(history(&pos).await, before);
}

/// The append-only triggers would hide a cascade in the tests above, so the schema is read too.
#[tokio::test]
async fn no_reference_to_a_person_or_a_register_cascades() {
    let pos = Pos::new("pos-schema").await;
    let cascades: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT m.name, f."from" FROM sqlite_schema m, pragma_foreign_key_list(m.name) f
        WHERE m.type = 'table' AND m.name LIKE 'pos_%' AND f.on_delete <> 'RESTRICT'
          AND f.on_delete <> 'NO ACTION'
          AND f."table" IN ('accounts', 'pos_operators', 'pos_cash_registers')"#,
    )
    .fetch_all(&pos.pool)
    .await
    .unwrap();
    assert_eq!(cascades, Vec::new());
}

#[tokio::test]
async fn deleting_the_establishment_removes_all_of_its_pos_data_only() {
    let (pos, _) = with_history("pos-gone").await;
    let other = pos.neighbour("pos-stays").await;
    let kept = other.open_own(700).await;
    sqlx::query("DELETE FROM establishments WHERE id = ?")
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();
    assert_eq!(history(&pos).await, [0; HISTORY.len()]);
    other
        .move_cash(&other.owner, &kept, CashMovementKind::Withdrawal, 700)
        .await
        .unwrap();
}

#[tokio::test]
async fn receipts_tenders_and_movements_are_never_edited() {
    let (pos, _) = with_history("pos-frozen").await;
    for sql in [
        "UPDATE pos_receipts SET non_fiscal_label = 'Cupom' WHERE establishment_id = ?",
        "UPDATE pos_receipts SET reprint_count = 5 WHERE establishment_id = ?",
        "UPDATE pos_sale_tenders SET amount_centavos = 1 WHERE establishment_id = ?",
        "UPDATE pos_sale_tender_refunds SET amount_centavos = 1 WHERE establishment_id = ?",
        "UPDATE pos_cash_movements SET amount_centavos = 1 WHERE establishment_id = ?",
        "UPDATE pos_cash_session_transitions SET reason = '' WHERE establishment_id = ?",
    ] {
        let edited = sqlx::query(sql).bind(&pos.est).execute(&pos.pool).await;
        assert!(edited.is_err(), "{sql}");
    }
}
