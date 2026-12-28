//! SQLite queries that decide which order of a customer settles an invitation.

use sqlx::SqliteExecutor;

use crate::error::AppResult;

/// The worker runs this inside its write transaction, so it has to start from the customer.
/// `CROSS JOIN` keeps the written order: without statistics SQLite would start from every payment
/// of the establishment. Tests check the plan.
pub const FIRST_VALID_ORDER_SQL: &str = "SELECT o.id
    FROM order_customers oc
    CROSS JOIN orders o
      ON o.establishment_id = oc.establishment_id AND o.id = oc.order_id
    CROSS JOIN order_payments p
      ON p.establishment_id = o.establishment_id AND p.order_id = o.id
     AND p.state IN ('confirmed', 'partially_refunded', 'refunded')
    WHERE oc.establishment_id = ?1
      AND oc.customer_id = ?2
      AND o.state = 'completed'
      AND o.total_centavos > 0
    GROUP BY o.id
    HAVING SUM(p.amount_centavos) >= o.total_centavos
    ORDER BY max(julianday(COALESCE(o.completed_at, o.updated_at)),
                 max(COALESCE(
                     (SELECT min(julianday(t.occurred_at)) FROM order_payment_transitions t
                      WHERE t.establishment_id = p.establishment_id
                        AND t.payment_id = p.id AND t.to_state = 'confirmed'),
                     julianday(p.created_at)))) NULLS LAST,
             o.id
    LIMIT 1";

/// The order of the customer that became valid (completed and fully paid) before the others.
/// The moment is the later of the completion and the payment. Stored timestamps mix `Z` and
/// `+00:00`, so they are compared as dates; the order id decides a tie.
pub async fn first_valid_order_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    customer_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(FIRST_VALID_ORDER_SQL)
        .bind(est_id)
        .bind(customer_id)
        .fetch_optional(executor)
        .await?)
}

/// Only a confirmed payment counts: an order with a refund cannot be credited any more, so nothing
/// waits for it. The `+` keeps SQLite from reading every event of the establishment.
pub const CREDIT_EVENT_WAITS_SQL: &str = "SELECT EXISTS (
    SELECT 1
    FROM (
        SELECT 'order' AS aggregate_type, p.order_id AS aggregate_id,
               'OrderCompleted' AS event_type, ?3 AS consumer
        FROM order_payments p
        WHERE p.establishment_id = ?1 AND p.order_id = ?2 AND p.state = 'confirmed'
        UNION ALL
        SELECT 'order_payment', p.id, 'PaymentConfirmed', ?4
        FROM order_payments p
        WHERE p.establishment_id = ?1 AND p.order_id = ?2 AND p.state = 'confirmed'
    ) AS due
    CROSS JOIN domain_events e
      ON e.aggregate_type = due.aggregate_type AND e.aggregate_id = due.aggregate_id
     AND e.event_type = due.event_type AND +e.establishment_id = ?1
    WHERE NOT EXISTS (
        SELECT 1 FROM event_consumer_receipts r
        WHERE r.consumer = due.consumer AND r.event_id = e.event_id
    )
)";

/// Names of the Loyalty consumers that credit an order.
#[derive(Clone, Copy)]
pub struct CreditConsumers {
    pub order_completed: &'static str,
    pub payment_confirmed: &'static str,
}

/// Whether an event that can credit this order has no receipt yet: its consumer did not reach it,
/// or it failed and waits for a retry or for an operator.
pub async fn credit_event_waits_in<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_id: &str,
    consumers: CreditConsumers,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(CREDIT_EVENT_WAITS_SQL)
        .bind(est_id)
        .bind(order_id)
        .bind(consumers.order_completed)
        .bind(consumers.payment_confirmed)
        .fetch_one(executor)
        .await?)
}
