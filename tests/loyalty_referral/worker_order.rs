//! The outbox worker handles every completion, then every payment, and a failed event later. The
//! order that became valid (completed and paid) first settles the invitation all the same.

use qrcardapio::application::commerce::worker::CONSUMERS;
use qrcardapio::application::outbox;
use qrcardapio::domain::events::{EventType, NewEvent};
use qrcardapio::error::AppError;
use qrcardapio::infrastructure::database::queries::{domain_events, loyalty_referral_orders};
use qrcardapio::infrastructure::events::dispatcher::{Consumer, dispatch_batch};
use sqlx::AssertSqlSafe;

use super::settlement::{Scene, scene};
use super::*;

/// What happens to the first (`A`) or to the second (`B`) order of the friend.
#[derive(Clone, Copy)]
enum Step {
    Pay(usize),
    Complete(usize),
    Refund(usize),
    Worker,
}
use Step::{Complete, Pay, Refund, Worker};
const A: usize = 0;
const B: usize = 1;

/// The Loyalty consumers in the order of the worker.
fn loyalty_consumers() -> Vec<Consumer> {
    let loyalty = CONSUMERS.iter().filter(|c| c.name.starts_with("loyalty."));
    loyalty.copied().collect()
}

impl Scene {
    /// A new customer with two open orders that nobody paid. The first came with the code.
    async fn friend_with_two_orders(&self, number: usize) -> (String, [String; 2]) {
        let (est, now) = (&self.shop.id, Utc::now());
        let phone = format!("+55119000002{number:02}");
        let customer = create_customer(self.pool(), est, "Amigo", &phone).await;
        let a = self.open_order(&customer).await;
        attach(self.pool(), est, &customer, &a, Some(&self.code), now).await;
        let b = self.open_order(&customer).await;
        (customer, [a, b])
    }

    async fn open_order(&self, customer: &str) -> String {
        let (est, at) = (
            &self.shop.id,
            (Utc::now() - Duration::hours(2)).to_rfc3339(),
        );
        let order = insert_order(self.pool(), est, customer, "placed", 5_000, 0, 0, &at).await;
        sqlx::query(
            "INSERT INTO order_payments (
                id, public_id, establishment_id, order_id, requested_method, method, state,
                version, amount_centavos, created_at, updated_at
             ) VALUES (?1, ?1, ?2, ?3, 'cash', 'cash', 'pending', 1, 5000, ?4, ?4)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(est)
        .bind(&order)
        .bind(&at)
        .execute(self.pool())
        .await
        .unwrap();
        order
    }

    /// Changes the order and writes the event in one transaction, like the application.
    async fn step(&self, orders: &[String; 2], step: Step, at: DateTime<Utc>) {
        let (order, changes, kind) = match step {
            Worker => {
                dispatch_batch(self.pool(), &loyalty_consumers(), Utc::now())
                    .await
                    .unwrap();
                return;
            }
            Complete(order) => (
                &orders[order],
                &["UPDATE orders SET state = 'completed', completed_at = ?2 WHERE id = ?1"][..],
                EventType::OrderCompleted,
            ),
            Pay(order) => (
                &orders[order],
                &[
                    "UPDATE order_payments SET state = 'confirmed', version = 2, updated_at = ?2
                     WHERE order_id = ?1",
                    "INSERT INTO order_payment_transitions (establishment_id, payment_id, version,
                        from_state, to_state, actor_kind, occurred_at)
                     SELECT establishment_id, id, 2, 'pending', 'confirmed', 'staff', ?2
                     FROM order_payments WHERE order_id = ?1",
                ][..],
                EventType::PaymentConfirmed,
            ),
            Refund(order) => (
                &orders[order],
                &["UPDATE order_payments SET state = 'refunded', version = 3,
                    refunded_centavos = amount_centavos, updated_at = ?2 WHERE order_id = ?1"][..],
                EventType::PaymentRefunded,
            ),
        };
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await.unwrap();
        for sql in changes {
            sqlx::query(*sql)
                .bind(order)
                .bind(at.to_rfc3339())
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        let aggregate = if kind == EventType::OrderCompleted {
            order.clone()
        } else {
            sqlx::query_scalar("SELECT id FROM order_payments WHERE order_id = ?")
                .bind(order)
                .fetch_one(&mut *tx)
                .await
                .unwrap()
        };
        let payload = json!({ "order_id": order });
        let event = NewEvent::new(kind, &self.shop.id, &aggregate, payload);
        domain_events::append(&mut tx, &event).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The steps happen one minute after the other, the first at `minute`.
    async fn play(&self, orders: &[String; 2], minute: i64, steps: &[Step]) {
        let start = Utc::now() - Duration::hours(1);
        for (minute, step) in (minute..).zip(steps) {
            let at = start + Duration::minutes(minute);
            self.step(orders, *step, at).await;
        }
    }
}

#[tokio::test]
async fn the_first_valid_order_settles_the_invitation_in_the_order_of_the_worker() {
    let s = scene("ref-late-worker", 20, 10, 50).await;
    let cases: [(&str, &[Step], usize); 6] = [
        (
            "both valid before the worker runs",
            &[Pay(A), Complete(A), Pay(B), Complete(B), Worker],
            A,
        ),
        (
            "completed first and paid last",
            &[Complete(A), Complete(B), Pay(B), Pay(A), Worker],
            B,
        ),
        (
            "one is valid by its payment, then the other by its completion",
            &[Complete(A), Pay(B), Worker, Pay(A), Complete(B), Worker],
            A,
        ),
        (
            "one is valid by its completion, then the other by its payment",
            &[Pay(A), Complete(B), Worker, Complete(A), Pay(B), Worker],
            A,
        ),
        (
            "both valid by their payment",
            &[Complete(A), Complete(B), Worker, Pay(B), Pay(A), Worker],
            B,
        ),
        (
            "the worker ran between the two",
            &[Pay(B), Complete(B), Worker, Pay(A), Complete(A), Worker],
            B,
        ),
    ];
    for (number, (name, steps, winner)) in cases.into_iter().enumerate() {
        let (friend, orders) = s.friend_with_two_orders(number).await;
        s.play(&orders, 0, steps).await;
        assert_eq!(
            s.invitation(&friend).await,
            (
                "rewarded".to_owned(),
                Some(orders[winner].clone()),
                true,
                true
            ),
            "{name}"
        );
        let paid = 20 * (number as i64 + 1);
        let referrer = balance(s.pool(), &s.shop.id, &s.referrer_wallet).await;
        assert_eq!(referrer, paid, "{name}: paid once");
    }
}

/// Nothing waits for the first order here: its events were handled, or it was refunded before
/// that. The second order closes the invitation, and nobody is paid.
#[tokio::test]
async fn a_first_order_that_gave_nothing_closes_the_invitation_at_the_next_order() {
    let s = scene("ref-gave-nothing", 20, 10, 50).await;
    let cases: [(&str, &[Step]); 2] = [
        (
            "refunded before the worker runs",
            &[Pay(A), Complete(A), Refund(A), Pay(B), Complete(B), Worker],
        ),
        (
            "refunded, and handled before the second order",
            &[
                Pay(A),
                Complete(A),
                Refund(A),
                Worker,
                Pay(B),
                Complete(B),
                Worker,
            ],
        ),
    ];
    for (number, (name, steps)) in cases.into_iter().enumerate() {
        let (friend, orders) = s.friend_with_two_orders(number).await;
        s.play(&orders, 0, steps).await;
        let closed = (
            "not_first".to_owned(),
            Some(orders[B].clone()),
            false,
            false,
        );
        assert_eq!(s.invitation(&friend).await, closed, "{name}");
    }

    // The program was paused when both events of the first order were handled.
    let (friend, orders) = s.friend_with_two_orders(9).await;
    let program = "UPDATE loyalty_programs SET status = ? WHERE establishment_id = ?";
    for (status, order, minute) in [("paused", A, 0), ("active", B, 10)] {
        sqlx::query(program)
            .bind(status)
            .bind(&s.shop.id)
            .execute(s.pool())
            .await
            .unwrap();
        s.play(&orders, minute, &[Pay(order), Complete(order), Worker])
            .await;
    }
    assert_eq!(s.state(&friend).await, "not_first");
    assert_eq!(balance(s.pool(), &s.shop.id, &s.referrer_wallet).await, 0);
}

/// The event of the first order waits for a retry, or for an operator after the last attempt.
/// The invitation waits too, and that event settles it.
#[tokio::test]
async fn a_failed_event_of_the_first_order_still_settles_the_invitation() {
    let s = scene("ref-retry", 20, 10, 50).await;
    let failing: Vec<Consumer> = loyalty_consumers()
        .into_iter()
        .map(|consumer| Consumer {
            handle: |_, _| Box::pin(async { Err(AppError::Internal("test".into())) }),
            ..consumer
        })
        .collect();
    for (number, attempts) in [1, 10].into_iter().enumerate() {
        let (friend, orders) = s.friend_with_two_orders(number).await;
        s.play(&orders, 0, &[Pay(A), Worker, Complete(A)]).await;
        // In the future, so that no retry is due while the worker handles the second order.
        let mut now = Utc::now() + Duration::hours(2);
        for _ in 0..attempts {
            dispatch_batch(s.pool(), &failing, now).await.unwrap();
            now += Duration::hours(2);
        }
        s.play(&orders, 10, &[Pay(B), Complete(B), Worker]).await;
        assert_eq!(s.state(&friend).await, "pending", "{attempts} attempts");

        if attempts == 10 {
            let (event, consumer): (String, String) = sqlx::query_as(
                "SELECT e.event_id, f.consumer FROM event_consumer_failures f
                 JOIN domain_events e ON e.seq = f.event_seq WHERE f.status = 'dead'",
            )
            .fetch_one(s.pool())
            .await
            .unwrap();
            let operator = &s.shop.owner.account.id;
            outbox::schedule_replay(s.pool(), operator, &consumer, &event, 0, now)
                .await
                .unwrap();
        }
        dispatch_batch(s.pool(), &loyalty_consumers(), now)
            .await
            .unwrap();
        assert_eq!(
            s.invitation(&friend).await,
            ("rewarded".to_owned(), Some(orders[A].clone()), true, true),
            "{attempts} attempts"
        );
    }
}

/// Both queries run inside the write transaction of the worker. They read the orders of one
/// customer and the events of one order, never the history of the establishment.
#[tokio::test]
async fn the_queries_of_the_first_valid_order_start_from_the_customer_and_the_order() {
    let h = harness(false).await;
    for (sql, expected) in [
        (
            loyalty_referral_orders::FIRST_VALID_ORDER_SQL,
            "idx_order_customers_customer (establishment_id=? AND customer_id=?)",
        ),
        (
            loyalty_referral_orders::CREDIT_EVENT_WAITS_SQL,
            "idx_domain_events_aggregate (aggregate_type=? AND aggregate_id=?)",
        ),
    ] {
        let plan: Vec<(i64, i64, i64, String)> =
            sqlx::query_as(AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
                .fetch_all(&h.pool)
                .await
                .unwrap();
        let steps: Vec<&str> = plan.iter().map(|step| step.3.as_str()).collect();
        assert!(
            steps.iter().any(|step| step.contains(expected)),
            "{steps:#?}"
        );
        let constant = ["SCAN CONSTANT ROW", "SCAN due"];
        for step in steps.iter().filter(|step| !constant.contains(step)) {
            assert!(!step.contains("(establishment_id=?)"), "{steps:#?}");
            assert!(!step.starts_with("SCAN"), "{steps:#?}");
        }
    }
}
