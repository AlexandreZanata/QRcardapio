//! A refund belongs to the session open where it was made, whatever the method, and what no
//! session took is listed in the next closing.

use qrcardapio::application::pos::closing::{ClosingReport, load_closing_report};
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::domain::pos::{CashMovementKind, DiscountInput};
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;

use crate::harness::*;

async fn report(pos: &Pos, session: &PosCashSession) -> ClosingReport {
    load_closing_report(&pos.pool, &pos.catalog, ENFORCED, &pos.est, &session.id)
        .await
        .unwrap()
}

async fn close_all(pos: &Pos, session: &PosCashSession, amounts: [i64; 3]) -> PosCashSession {
    let counted = pos.count(&pos.owner, session).await.unwrap();
    pos.close(&pos.owner, &counted, amounts, "").await.unwrap()
}

fn unattributed(report: &ClosingReport) -> Vec<(i64, &str, i64)> {
    report
        .unattributed_refunds
        .iter()
        .map(|refund| {
            (
                refund.order_number,
                refund.method.as_str(),
                refund.amount_centavos,
            )
        })
        .collect()
}

#[tokio::test]
async fn a_pix_or_card_refund_lowers_the_session_where_it_was_made() {
    let pos = Pos::new("pos-shift").await;
    let burger = pos.product("Burger", 1000).await;
    let monday = pos.open_own(0).await;
    let sale = Sale::of(&monday, "monday", &burger, vec![pix(600), card(400)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    let closed = close_all(&pos, &monday, [0, 600, 400]).await;
    assert_eq!(closed.difference_pix_centavos, Some(0));

    let tuesday = pos.open_own(0).await;
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Pix, 200, None)
        .await
        .unwrap();
    let named = Some(tuesday.id.as_str());
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Card, 400, named)
        .await
        .unwrap();

    // Monday keeps what was counted, and Tuesday shows the money it gave back.
    let first = report(&pos, &monday).await;
    assert_eq!(
        (first.pix.expected_centavos, first.card.expected_centavos),
        (600, 400)
    );
    assert_eq!(first.totals.pix_net_centavos, 600);
    assert_eq!(first.totals.refunds_total_centavos, 0);
    let second = report(&pos, &tuesday).await;
    assert_eq!(
        (second.pix.expected_centavos, second.card.expected_centavos),
        (-200, -400)
    );
    assert_eq!(second.totals.refunds_total_centavos, 600);
    assert!(second.unattributed_refunds.is_empty());

    // A shift that only gave money back closes without a difference.
    let closed = close_all(&pos, &tuesday, [0, -200, -400]).await;
    assert_eq!(closed.difference_pix_centavos, Some(0));
    assert_eq!(closed.difference_card_centavos, Some(0));

    // A closed session is never a place to refund, whatever the method.
    let refused = pos
        .refund(&pos.owner, &sale.order_id, TenderMethod::Pix, 1, named)
        .await;
    assert_eq!(key(refused), "pos.error.session_not_open");
}

#[tokio::test]
async fn a_refund_without_an_open_session_is_listed_in_the_next_closing_only() {
    let pos = Pos::new("pos-no-shift").await;
    let burger = pos.product("Burger", 1000).await;
    let first = pos.open_own(0).await;
    let sale = Sale::of(&first, "sale", &burger, vec![pix(1000)]);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    close_all(&pos, &first, [0, 1000, 0]).await;
    pos.refund(&pos.owner, &sale.order_id, TenderMethod::Pix, 300, None)
        .await
        .unwrap();

    let second = pos.open_own(0).await;
    let expected = [(sale.order_number, "pix", 300)];
    let open = report(&pos, &second).await;
    assert_eq!(unattributed(&open), expected);
    // It is a note for whoever closes, and not part of the amounts of this session.
    assert_eq!(open.pix.expected_centavos, 0);
    close_all(&pos, &second, [0, 0, 0]).await;
    assert_eq!(unattributed(&report(&pos, &second).await), expected);
    assert!(report(&pos, &first).await.unattributed_refunds.is_empty());
    let third = pos.open_own(0).await;
    assert!(report(&pos, &third).await.unattributed_refunds.is_empty());
}

#[tokio::test]
async fn a_sale_cancelled_in_its_session_is_neither_sold_nor_refunded() {
    let pos = Pos::new("pos-undone").await;
    let burger = pos.product("Burger", 1000).await;
    let session = pos.open_own(0).await;
    let kept = Sale::of(&session, "kept", &burger, vec![cash(400, 400), pix(600)]);
    let kept = pos.sell(&pos.owner, kept).await.unwrap();
    let undone = Sale::of(&session, "undone", &burger, vec![cash(500, 500), pix(500)]);
    let undone = pos.sell(&pos.owner, undone.kept_open()).await.unwrap();
    let later = Sale::of(&session, "later", &burger, vec![pix(1000)]).kept_open();
    let later = pos.sell(&pos.owner, later).await.unwrap();
    pos.cancel(&pos.owner, &undone.order_id).await.unwrap();
    pos.refund(&pos.owner, &kept.order_id, TenderMethod::Pix, 100, None)
        .await
        .unwrap();

    let totals = report(&pos, &session).await.totals;
    assert_eq!(totals.sales_count, 2);
    assert_eq!(totals.gross_sales_centavos, 2000);
    assert_eq!(totals.refunds_total_centavos, 100);
    assert_eq!(
        totals.cash_net_centavos + totals.pix_net_centavos + totals.card_net_centavos,
        totals.gross_sales_centavos - totals.refunds_total_centavos
    );
    close_all(&pos, &session, [400, 1500, 0]).await;

    // Cancelled in a later session, the sale stays sold here and is refunded there.
    let next = pos.open_own(0).await;
    pos.cancel(&pos.owner, &later.order_id).await.unwrap();
    let before = report(&pos, &session).await.totals;
    assert_eq!(before.sales_count, 2);
    assert_eq!(before.gross_sales_centavos, 2000);
    assert_eq!(before.refunds_total_centavos, 100);
    let after = report(&pos, &next).await.totals;
    assert_eq!(after.sales_count, 0);
    assert_eq!(after.refunds_total_centavos, 1000);
    assert_eq!(after.pix_net_centavos, -1000);
}

#[tokio::test]
async fn a_mixed_cancellation_leaves_every_part_in_the_same_session() {
    let pos = Pos::new("pos-mixed").await;
    let burger = pos.product("Burger", 1000).await;
    let first = pos.open_own(0).await;
    let sale = Sale::of(&first, "sale", &burger, vec![cash(300, 300), card(700)]).kept_open();
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    close_all(&pos, &first, [300, 0, 700]).await;
    let second = pos.open_own(0).await;
    pos.move_cash(&pos.owner, &second, CashMovementKind::Supply, 300)
        .await
        .unwrap();
    pos.cancel(&pos.owner, &sale.order_id).await.unwrap();
    let second = report(&pos, &second).await;
    assert_eq!(second.cash.expected_centavos, 0);
    assert_eq!(second.card.expected_centavos, -700);
    assert_eq!(second.totals.refunds_total_centavos, 1000);
}

#[tokio::test]
async fn a_free_sale_cancelled_after_the_closing_stays_in_the_closed_session() {
    let pos = Pos::new("pos-free").await;
    let burger = pos.product("Burger", 1000).await;
    let session = pos.open_own(0).await;
    // No money, so no refund row says where or when the sale was undone.
    let free = async |sale_key: &str| {
        let mut sale = Sale::of(&session, sale_key, &burger, Vec::new()).kept_open();
        sale.order_discount = DiscountInput::BasisPoints(10_000);
        pos.sell(&pos.owner, sale).await.unwrap().order_id
    };
    let (during, after) = (free("during").await, free("after").await);
    pos.cancel(&pos.owner, &during).await.unwrap();
    close_all(&pos, &session, [0, 0, 0]).await;
    let closed = report(&pos, &session).await.totals;
    assert_eq!(
        (closed.sales_count, closed.discount_total_centavos),
        (1, 1000)
    );

    pos.cancel(&pos.owner, &after).await.unwrap();
    let later = report(&pos, &session).await.totals;
    assert_eq!(
        (later.sales_count, later.discount_total_centavos),
        (1, 1000)
    );
}
