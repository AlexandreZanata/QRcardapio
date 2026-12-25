//! A counter sale in QR Analytics: counted once, with the money on the methods that paid it.

use chrono::Utc;
use qrcardapio::application::analytics::consumer;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::infrastructure::events::dispatcher::{Consumer, dispatch_batch};

use crate::harness::*;

const ANALYTICS: Consumer = Consumer {
    name: consumer::NAME,
    event_types: consumer::EVENT_TYPES,
    handle: |tx, event| Box::pin(consumer::handle(tx, event)),
};

/// Method, orders created, gross and refunded.
type ChannelRow = (String, i64, i64, i64);

async fn by_method(pos: &Pos) -> Vec<ChannelRow> {
    while dispatch_batch(&pos.pool, &[ANALYTICS], Utc::now())
        .await
        .unwrap()
        > 0
    {}
    sqlx::query_as(
        "SELECT payment_method, SUM(orders_created), SUM(gross_centavos), SUM(refunded_centavos)
         FROM analytics_channel_aggregates
         WHERE establishment_id = ? AND channel = 'counter'
         GROUP BY payment_method ORDER BY payment_method",
    )
    .bind(&pos.est)
    .fetch_all(&pos.pool)
    .await
    .unwrap()
}

fn row(method: &str, orders: i64, gross: i64, refunded: i64) -> ChannelRow {
    (method.to_owned(), orders, gross, refunded)
}

#[tokio::test]
async fn an_09_split_sale_counts_once_on_each_method_that_paid_and_was_refunded() {
    let pos = Pos::new("pos-analytics").await;
    let burger = pos.product("Burger", 1990).await;
    let session = pos.open_own(5_000).await;
    let tenders = vec![cash(500, 1000), pix(990), card(500)];
    let sale = Sale::of(&session, "split", &burger, tenders);
    let sale = pos.sell(&pos.owner, sale).await.unwrap();
    assert_eq!(
        by_method(&pos).await,
        [
            row("card_on_delivery", 0, 500, 0),
            row("cash", 0, 500, 0),
            row("none", 1, 0, 0),
            row("pix_on_delivery", 0, 990, 0),
        ]
    );

    // The customer paid 9.90 by Pix and takes 3.00 back in cash.
    pos.refund(
        &pos.owner,
        &sale.order_id,
        TenderMethod::Cash,
        300,
        Some(&session.id),
    )
    .await
    .unwrap();
    assert_eq!(
        by_method(&pos).await,
        [
            row("card_on_delivery", 0, 500, 0),
            row("cash", 0, 500, 300),
            row("none", 1, 0, 0),
            row("pix_on_delivery", 0, 990, 0),
        ]
    );
    let hourly =
        "SELECT SUM(gross_centavos) FROM analytics_hourly_aggregates WHERE establishment_id = ?";
    assert_eq!(pos.number(hourly).await, 1990);
}
