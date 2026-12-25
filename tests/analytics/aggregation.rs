use super::*;

use qrcardapio::application::analytics::jobs;
use qrcardapio::application::loyalty::ledger::{self, ManualEntryInput, ManualEntryKind};
use qrcardapio::domain::analytics::metrics::Sales;

#[path = "../commerce/order_fixtures.rs"]
mod order_fixtures;

#[tokio::test]
async fn an_event_counts_once_even_when_it_is_delivered_again() {
    let s = suite("analytics-once", Lifecycle::InternalPreview).await;
    order(&s.pool, &s.est, "o1", "delivery", "2026-12-10T15:00:00Z").await;
    paid(&s.pool, &s.est, "o1", "cash", 5_000, "2026-12-10T16:00:00Z").await;
    dispatch(&s.pool, Duration::zero()).await;
    dispatch(&s.pool, Duration::days(1)).await;

    let report = december(&s.pool, &s.est, SourceFilter::Live).await;
    let expected = Sales {
        orders_created: 1,
        gross_centavos: 5_000,
        ..Sales::default()
    };
    assert_eq!(report.current.sales, expected);
}

#[tokio::test]
async fn a_payment_counts_in_its_channel_before_the_order_event_arrives() {
    let s = suite("analytics-early", Lifecycle::InternalPreview).await;
    let at = "2026-12-10T16:00:00Z";
    stored_order(&s.pool, &s.est, "o1", "pickup", at).await;
    paid(&s.pool, &s.est, "o1", "pix_on_delivery", 3_000, at).await;
    dispatch(&s.pool, Duration::zero()).await;
    let report = december(&s.pool, &s.est, SourceFilter::Live).await;
    assert_eq!(report.current.sales.gross_centavos, 3_000);
    assert_eq!(report.channels[0].channel, "pickup");
    assert_eq!(report.channels[0].payment_method, "pix_on_delivery");
}

#[tokio::test]
async fn an_event_without_its_order_is_never_counted() {
    let s = suite("analytics-orphan", Lifecycle::InternalPreview).await;
    let (_, other) = support::owner(&s.pool, "analytics-orphan-b").await;
    let at = "2026-12-10T16:00:00Z";
    stored_order(&s.pool, &other, "theirs", "table", at).await;
    // The order of another establishment is as good as missing.
    let data = json!({ "order_id": "theirs", "amount_centavos": 3_000, "method": "cash" });
    event(&s.pool, &s.est, "PaymentConfirmed", "p1", at, data).await;
    let data = json!({
        "payment_id": "unknown", "order_id": "theirs", "refund_id": "r1", "amount_centavos": 1_000
    });
    event(&s.pool, &s.est, "PaymentRefunded", "p2", at, data).await;
    dispatch(&s.pool, Duration::zero()).await;
    let report = december(&s.pool, &s.est, SourceFilter::Live).await;
    assert_eq!(report.current.sales, Sales::default());
    let failures: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM event_consumer_failures WHERE consumer = 'analytics'",
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(failures, 2);
}

#[tokio::test]
async fn a_refund_is_booked_on_its_own_day_with_the_original_channel_and_method() {
    let s = suite("analytics-refund", Lifecycle::InternalPreview).await;
    order(&s.pool, &s.est, "o1", "delivery", "2026-12-10T15:00:00Z").await;
    paid(
        &s.pool,
        &s.est,
        "o1",
        "card_on_delivery",
        5_000,
        "2026-12-10T16:00:00Z",
    )
    .await;
    let refund = json!({
        "payment_id": "pay-o1", "order_id": "o1", "refund_id": "r1", "amount_centavos": 2_000
    });
    event(
        &s.pool,
        &s.est,
        "PaymentRefunded",
        "pay-o1",
        "2026-12-12T16:00:00Z",
        refund,
    )
    .await;
    dispatch(&s.pool, Duration::zero()).await;

    let report = december(&s.pool, &s.est, SourceFilter::Live).await;
    let days: Vec<_> = report
        .current
        .daily
        .iter()
        .map(|row| {
            let sales = &row.sales;
            (
                row.local_date,
                sales.gross_centavos,
                sales.refunded_centavos,
            )
        })
        .collect();
    assert_eq!(
        days,
        [(day("2026-12-10"), 5_000, 0), (day("2026-12-12"), 0, 2_000)]
    );
    assert_eq!(report.current.sales.net_centavos(), 3_000);
    let method = report
        .channels
        .iter()
        .find(|row| row.payment_method == "card_on_delivery")
        .unwrap();
    assert_eq!(method.sales.refunded_centavos, 2_000);
}

#[tokio::test]
async fn outcomes_and_publications_reach_their_own_counters() {
    let s = suite("analytics-outcomes", Lifecycle::InternalPreview).await;
    let at = "2026-12-10T15:00:00Z";
    for (id, channel, outcome) in [
        ("rejected", "delivery", "OrderRejected"),
        ("cancelled", "table", "OrderCancelled"),
        ("counter", "counter", "OrderCompleted"),
    ] {
        order(&s.pool, &s.est, id, channel, at).await;
        event(&s.pool, &s.est, outcome, id, at, json!({ "order_id": id })).await;
    }
    let published = json!({ "channel": "menu", "publication_version": 3 });
    event(&s.pool, &s.est, "CatalogPublished", "menu", at, published).await;
    dispatch(&s.pool, Duration::zero()).await;

    let report = december(&s.pool, &s.est, SourceFilter::Live).await;
    let sales = report.current.sales;
    assert_eq!(sales.orders_created, 3);
    assert_eq!(
        (
            sales.orders_rejected,
            sales.orders_cancelled,
            sales.orders_completed
        ),
        (1, 1, 1)
    );
    let counter: Vec<_> = report
        .channels
        .iter()
        .filter(|row| row.channel == "counter")
        .collect();
    assert_eq!(counter.len(), 1);
    assert_eq!(counter[0].sales.orders_created, 1);
    assert_eq!(report.publications[0].publication_version, 3);
}

#[tokio::test]
async fn only_reversals_of_granted_points_reduce_the_net_points() {
    let s = suite("analytics-points", Lifecycle::InternalPreview).await;
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES ('c1', ?, 'Cliente', '+5511900000000', datetime('now'), datetime('now'))",
    )
    .bind(&s.est)
    .execute(&s.pool)
    .await
    .unwrap();
    let wallet = ledger::enroll_wallet(&s.pool, &s.est, "c1", true)
        .await
        .unwrap();
    let entry = async |kind, points, reverses: Option<&str>, key: &str| {
        let input = ManualEntryInput {
            establishment_id: &s.est,
            wallet_id: &wallet.id,
            kind,
            points,
            reason: "teste",
            reverses_entry_id: reverses,
            idempotency_key: key,
            actor_account_id: &s.owner.account.id,
        };
        let done = ledger::append_manual_entry(&s.pool, input).await;
        done.unwrap().entry_id
    };
    let credit = entry(ManualEntryKind::Credit, 100, None, "k1").await;
    let debit = entry(ManualEntryKind::Debit, 30, None, "k2").await;
    entry(ManualEntryKind::Reverse, 30, Some(&debit), "k3").await;
    entry(ManualEntryKind::Reverse, 40, Some(&credit), "k4").await;
    dispatch(&s.pool, Duration::zero()).await;

    let week = Period::trailing(Utc::now().date_naive() + Duration::days(1), 7);
    let report = reports::load(&s.pool, &s.est, week, Compare::None, SourceFilter::Live)
        .await
        .unwrap();
    let points = (
        report.current.points_granted,
        report.current.points_reversed,
    );
    assert_eq!(points, (100, 40));
}

#[tokio::test]
async fn days_follow_the_time_zone_of_the_establishment() {
    let s = suite("analytics-zone", Lifecycle::InternalPreview).await;
    // 01:30 UTC is still the previous evening in Brazil.
    order(&s.pool, &s.est, "o1", "delivery", "2026-12-11T01:30:00Z").await;
    dispatch(&s.pool, Duration::zero()).await;
    let report = december(&s.pool, &s.est, SourceFilter::Live).await;
    assert_eq!(report.current.daily[0].local_date, day("2026-12-10"));
    assert_eq!(report.weekday_hours[0].hour, 22);
}

#[tokio::test]
async fn establishments_never_share_counts() {
    let s = suite("analytics-a", Lifecycle::InternalPreview).await;
    let (_, other) = support::owner(&s.pool, "analytics-b").await;
    let at = "2026-12-10T15:00:00Z";
    order(&s.pool, &s.est, "mine", "delivery", at).await;
    order(&s.pool, &other, "theirs", "table", at).await;
    paid(&s.pool, &other, "theirs", "cash", 9_000, at).await;
    dispatch(&s.pool, Duration::zero()).await;

    let mine = december(&s.pool, &s.est, SourceFilter::Live).await;
    assert_eq!(mine.current.sales.gross_centavos, 0);
    assert_eq!(mine.channels.len(), 1);
    let theirs = december(&s.pool, &other, SourceFilter::Live).await;
    assert_eq!(theirs.current.sales.gross_centavos, 9_000);
    assert!(theirs.channels.iter().all(|row| row.channel == "table"));
}

#[tokio::test]
async fn completed_orders_rank_products_and_a_rebuild_gives_the_same_report() {
    use qrcardapio::application::commerce::{order_creation, order_transitions};
    use qrcardapio::domain::commerce::order::{OrderAction, TransitionOrder};
    use qrcardapio::domain::commerce::state_machine::Actor;

    let h = support::harness(false).await;
    let (owner, est) = support::owner(&h.pool, "analytics-products").await;
    let now = order_fixtures::at("2026-12-10T15:00:00Z");
    let placement = order_fixtures::catalog(&h, &est, now).await;
    let mut order = order_creation::create(&h.pool, &est, &placement, now)
        .await
        .unwrap();
    for action in [
        OrderAction::Accept {
            promised_at: now + Duration::minutes(35),
        },
        OrderAction::MarkReady,
        OrderAction::Complete,
    ] {
        let command = TransitionOrder {
            expected_state: order.state,
            expected_version: order.version,
            action,
            actor: Actor::Owner,
            actor_account_id: Some(&owner.account.id),
            event_context: Default::default(),
        };
        order = order_transitions::transition(&h.pool, &est, &order.id, command, now)
            .await
            .unwrap();
    }
    dispatch(&h.pool, Duration::zero()).await;

    // Events carry the wall clock, so the period is the current week.
    let today = Utc::now().date_naive() + Duration::days(1);
    let week = Period::trailing(today, 7);
    let load = async || {
        reports::load(&h.pool, &est, week, Compare::Previous, SourceFilter::Live)
            .await
            .unwrap()
    };
    let before = load().await;
    assert_eq!(before.products.len(), 1);
    assert_eq!(before.products[0].product_label, "Sanduíche");
    assert_eq!(before.products[0].quantity, 2);
    // The ranking ignores the order discount and the delivery fee.
    assert_eq!(
        before.products[0].gross_centavos,
        order.items_subtotal_centavos
    );

    jobs::rebuild(&h.pool).await.unwrap();
    let empty = load().await;
    assert!(!empty.has_live && empty.products.is_empty());
    dispatch(&h.pool, Duration::zero()).await;
    assert_eq!(format!("{:?}", load().await), format!("{before:?}"));
}
