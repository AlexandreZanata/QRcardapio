//! The notice of a new order next to the automatic acceptance of QR Connect: the text is the same
//! whichever of the two background loops comes first.

use serde_json::json;

use super::*;
use qrcardapio::application::connect::automations::runner::{RunnerCtx, run_due};

/// A shop with every module, one phone of the owner and one acceptance rule.
async fn shop(slug: &str, amount: i64) -> (Fixture, DateTime<Utc>) {
    let f = Fixture::new(slug).await;
    let now = Utc::now();
    f.grant_all_modules(&f.est, &f.owner.account.id).await;
    f.register_team_device(
        &f.owner.account.id,
        MemberRole::Owner,
        &sub_endpoint("google", slug),
        now,
    )
    .await;
    rule(&f, amount, now).await;
    // The events of the test carry the real time and are read a moment later.
    (f, now + Duration::seconds(5))
}

async fn rule(f: &Fixture, amount: i64, now: DateTime<Utc>) {
    sqlx::query(
        "INSERT INTO connect_automations (id, establishment_id, recipe, trigger_event,
             amount_centavos, enabled, enabled_at_ms, created_by, created_at, updated_at)
         VALUES ('rule', ?1, 'accept_up_to', 'OrderCreated', ?2, 1, ?3, ?4, ?5, ?5)",
    )
    .bind(&f.est)
    .bind(amount)
    .bind((now - Duration::hours(1)).timestamp_millis())
    .bind(&f.owner.account.id)
    .bind(now.to_rfc3339())
    .execute(&f.pool)
    .await
    .unwrap();
}

async fn place(f: &Fixture, order_id: &str, number: i64, now: DateTime<Utc>) {
    f.seed_order(
        &f.est,
        order_id,
        &new_public_id(),
        number,
        "pickup",
        "pickup",
        "placed",
        now,
    )
    .await;
    f.append_and_dispatch(
        EventType::OrderCreated,
        &f.est,
        order_id,
        json!({
            "order_id": order_id, "channel": "pickup", "total_centavos": 2500,
            "item_count": 1, "catalog_version": 1
        }),
        now,
    )
    .await;
}

async fn run_rules(f: &Fixture, now: DateTime<Utc>) -> usize {
    let ctx = RunnerCtx {
        catalog: Arc::new(f.cat.clone()),
        enforcement: ENFORCEMENT,
        webhook_key_present: true,
    };
    run_due(&f.pool, &ctx, || now).await.unwrap()
}

fn bodies(sent: &[Outgoing]) -> Vec<&str> {
    sent.iter()
        .map(|notice| notice.body["body"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn the_notice_says_whether_an_automation_already_accepted_the_order() {
    let (f, now) = shop("aceite-automatico", 3_000).await;

    // The sender comes first: it waits, without using an attempt.
    place(&f, "first", 1, now).await;
    assert!(f.drain_fake(now).await.is_empty());
    let attempts: i64 = sqlx::query_scalar("SELECT SUM(attempts) FROM notification_queue")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 0);
    assert_eq!(run_rules(&f, now).await, 1);
    let sent = f.drain_fake(now).await;
    assert_eq!(bodies(&sent), ["Pedido #1 aceito automaticamente."]);

    // The automation comes first: same text.
    place(&f, "second", 2, now).await;
    assert_eq!(run_rules(&f, now).await, 1);
    let sent = f.drain_fake(now).await;
    assert_eq!(bodies(&sent), ["Pedido #2 aceito automaticamente."]);

    // The kitchen has started, still the first notice of this order.
    place(&f, "third", 3, now).await;
    assert_eq!(run_rules(&f, now).await, 1);
    sqlx::query("UPDATE orders SET state = 'preparing', version = version + 1 WHERE id = 'third'")
        .execute(&f.pool)
        .await
        .unwrap();
    let sent = f.drain_fake(now).await;
    assert_eq!(bodies(&sent), ["Pedido #3 aceito automaticamente."]);

    // A person accepted: nobody needs a notice.
    sqlx::query("UPDATE connect_automations SET enabled = 0")
        .execute(&f.pool)
        .await
        .unwrap();
    place(&f, "fourth", 4, now).await;
    sqlx::query("UPDATE orders SET state = 'accepted', version = version + 1 WHERE id = 'fourth'")
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f.drain_fake(now).await.is_empty());
}

#[tokio::test]
async fn an_order_that_the_rule_leaves_for_a_person_is_told_as_waiting() {
    let (f, now) = shop("aceite-manual", 2_000).await;

    // Above the amount of the rule: no run, no wait.
    place(&f, "above", 1, now).await;
    let sent = f.drain_fake(now).await;
    assert_eq!(bodies(&sent), ["Pedido #1 aguardando confirmação."]);

    // The automation does not run at all: the notice waits half a minute, not more.
    sqlx::query("UPDATE connect_automations SET amount_centavos = 9000")
        .execute(&f.pool)
        .await
        .unwrap();
    place(&f, "stuck", 2, now).await;
    assert!(f.drain_fake(now + Duration::seconds(20)).await.is_empty());
    let sent = f.drain_fake(now + Duration::seconds(40)).await;
    assert_eq!(bodies(&sent), ["Pedido #2 aguardando confirmação."]);

    // A failed first try does not hold the notice either.
    place(&f, "failed", 3, now).await;
    sqlx::query("UPDATE connect_automation_runs SET attempts = 1 WHERE order_id = 'failed'")
        .execute(&f.pool)
        .await
        .unwrap();
    let sent = f.drain_fake(now).await;
    assert_eq!(bodies(&sent), ["Pedido #3 aguardando confirmação."]);
}
