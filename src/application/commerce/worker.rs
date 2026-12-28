use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sqlx::SqlitePool;
use tokio::time::{MissedTickBehavior, interval, sleep};

use super::{notifications, order_expiry, payments};
use crate::application::connect::consumers as connect;
use crate::application::entitlements::Enforcement;
use crate::application::kitchen::revisions::{self, KitchenRevisions};
use crate::domain::events::EventType;
use crate::infrastructure::database::queries::{checkout_attempts, commerce_notifications};
use crate::infrastructure::events::dispatcher::{Consumer, dispatch_batch, wait_for_commit};
use crate::infrastructure::web_push::WebPushSender;

pub const CONSUMERS: &[Consumer] = &[
    Consumer {
        name: "commerce.payments",
        event_types: &[EventType::OrderRejected, EventType::OrderCancelled],
        handle: |tx, event| Box::pin(payments::compensate_cancelled_order_in(tx, event)),
    },
    Consumer {
        name: "commerce.notifications",
        event_types: &[EventType::OrderCreated],
        handle: |tx, event| Box::pin(notifications::enqueue_order(tx, event)),
    },
    Consumer {
        name: "kitchen.tickets.accepted",
        event_types: &[EventType::OrderAccepted],
        handle: |tx, event| {
            Box::pin(crate::application::kitchen::tickets::handle_order_accepted(
                tx, event,
            ))
        },
    },
    Consumer {
        name: "kitchen.tickets.started_early",
        event_types: &[EventType::OrderPreparing, EventType::OrderReady],
        handle: |tx, event| {
            Box::pin(crate::application::kitchen::tickets::handle_order_started_early(tx, event))
        },
    },
    Consumer {
        name: "kitchen.tickets.cancelled",
        event_types: &[EventType::OrderCancelled],
        handle: |tx, event| {
            Box::pin(crate::application::kitchen::tickets::handle_order_cancelled(tx, event))
        },
    },
    Consumer {
        name: "commerce.kitchen_started",
        event_types: &[EventType::KitchenTicketStarted],
        handle: |tx, event| {
            Box::pin(crate::application::kitchen::tickets::handle_kitchen_ticket_started(tx, event))
        },
    },
    Consumer {
        name: "commerce.kitchen_ready",
        event_types: &[EventType::KitchenTicketReady],
        handle: |tx, event| {
            Box::pin(crate::application::kitchen::tickets::handle_kitchen_ticket_ready(tx, event))
        },
    },
    Consumer {
        name: "fleet.deliveries.ready",
        event_types: &[EventType::OrderReady],
        handle: |tx, event| {
            Box::pin(crate::application::fleet::deliveries::handle_order_ready(
                tx, event,
            ))
        },
    },
    Consumer {
        name: "fleet.deliveries.cancelled",
        event_types: &[EventType::OrderCancelled],
        handle: |tx, event| {
            Box::pin(crate::application::fleet::deliveries::handle_order_cancelled(tx, event))
        },
    },
    Consumer {
        name: "fleet.deliveries.order_completed",
        event_types: &[EventType::OrderCompleted],
        handle: |tx, event| {
            Box::pin(crate::application::fleet::order_completed::handle_order_completed(tx, event))
        },
    },
    Consumer {
        name: crate::application::notifications::events::CONSUMER_NAME,
        event_types: &[
            EventType::OrderCreated,
            EventType::OrderAccepted,
            EventType::OrderRejected,
            EventType::OrderReady,
            EventType::OrderCancelled,
            EventType::PaymentRefunded,
        ],
        handle: |tx, event| Box::pin(crate::application::notifications::events::handle(tx, event)),
    },
    Consumer {
        name: "commerce.fleet_completed",
        event_types: &[EventType::DeliveryCompleted],
        handle: |tx, event| {
            Box::pin(crate::application::fleet::deliveries::handle_delivery_completed(tx, event))
        },
    },
    Consumer {
        name: crate::application::loyalty::consumers::CREDIT_CONSUMERS.order_completed,
        event_types: &[EventType::OrderCompleted],
        handle: |tx, event| {
            Box::pin(crate::application::loyalty::consumers::handle_order_completed(tx, event))
        },
    },
    Consumer {
        name: crate::application::loyalty::consumers::CREDIT_CONSUMERS.payment_confirmed,
        event_types: &[EventType::PaymentConfirmed],
        handle: |tx, event| {
            Box::pin(crate::application::loyalty::consumers::handle_payment_confirmed(tx, event))
        },
    },
    Consumer {
        name: "loyalty.payment_refunded",
        event_types: &[EventType::PaymentRefunded],
        handle: |tx, event| {
            Box::pin(crate::application::loyalty::consumers::handle_payment_refunded(tx, event))
        },
    },
    Consumer {
        name: "loyalty.order_cancelled",
        event_types: &[EventType::OrderCancelled],
        handle: |tx, event| {
            Box::pin(crate::application::loyalty::consumers::handle_order_cancelled(tx, event))
        },
    },
    Consumer {
        name: "pos.table_bill_closed",
        event_types: &[EventType::TableBillClosed],
        handle: |tx, event| {
            Box::pin(crate::application::pos::consumers::handle_table_bill_closed(tx, event))
        },
    },
    Consumer {
        name: "pos.payment_confirmed",
        event_types: &[EventType::PaymentConfirmed],
        handle: |tx, event| {
            Box::pin(crate::application::pos::late_payments::handle_payment_confirmed(tx, event))
        },
    },
    Consumer {
        name: "pos.payment_refunded",
        event_types: &[EventType::PaymentRefunded],
        handle: |tx, event| {
            Box::pin(crate::application::pos::consumers::handle_payment_refunded(
                tx, event,
            ))
        },
    },
    Consumer {
        name: crate::application::analytics::consumer::NAME,
        event_types: crate::application::analytics::consumer::EVENT_TYPES,
        handle: |tx, event| Box::pin(crate::application::analytics::consumer::handle(tx, event)),
    },
    Consumer {
        name: crate::application::analytics::operations::NAME,
        event_types: crate::application::analytics::operations::EVENT_TYPES,
        handle: |tx, event| Box::pin(crate::application::analytics::operations::handle(tx, event)),
    },
    Consumer {
        name: connect::NAME,
        event_types: &crate::domain::connect::WEBHOOK_EVENTS,
        // Replaced by `consumers` when this deployment does not bill in production.
        handle: |tx, event| connect::handler(connect::PRODUCTION)(tx, event),
    },
    Consumer {
        name: crate::application::connect::automations::consumer::NAME,
        event_types: crate::application::connect::automations::consumer::EVENT_TYPES,
        handle: |tx, event| {
            Box::pin(crate::application::connect::automations::consumer::handle(
                tx, event,
            ))
        },
    },
];

/// `CONSUMERS` for the way this deployment bills.
pub fn consumers(enforcement: Enforcement) -> Vec<Consumer> {
    let mut consumers = CONSUMERS.to_vec();
    for consumer in &mut consumers {
        if consumer.name == connect::NAME {
            consumer.handle = connect::handler(enforcement);
        }
    }
    consumers
}

pub async fn run(
    pool: &SqlitePool,
    sender: Option<WebPushSender>,
    enforcement: Enforcement,
    kitchen_revisions: KitchenRevisions,
) {
    let consumers = consumers(enforcement);
    if let Some(sender) = sender {
        let sender = Arc::new(sender);
        tokio::join!(
            process_events(pool, &consumers, &kitchen_revisions, enforcement),
            deliver_push(pool, sender.clone()),
            crate::application::notifications::send::run(pool, sender, enforcement)
        );
    } else {
        process_events(pool, &consumers, &kitchen_revisions, enforcement).await;
    }
}

async fn process_events(
    pool: &SqlitePool,
    consumers: &[Consumer],
    kitchen_revisions: &KitchenRevisions,
    enforcement: Enforcement,
) {
    let mut dispatch = interval(Duration::from_millis(250));
    let mut deadlines = interval(Duration::from_secs(1));
    let mut cleanup = interval(Duration::from_secs(15));
    let mut loyalty_expiry = interval(Duration::from_secs(3600));
    for timer in [
        &mut dispatch,
        &mut deadlines,
        &mut cleanup,
        &mut loyalty_expiry,
    ] {
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    }
    loop {
        tokio::select! {
            _ = async {
                tokio::select! {
                    _ = dispatch.tick() => (),
                    // Group events from contiguous order writes before competing for the writer.
                    _ = wait_for_commit() => sleep(Duration::from_millis(100)).await,
                }
            } => {
                for _ in 0..8 {
                    match dispatch_batch(pool, consumers, Utc::now()).await {
                        Ok(0) => break,
                        Ok(_) => {
                            if let Err(error) =
                                revisions::refresh_from_db(pool, kitchen_revisions).await
                            {
                                tracing::warn!(%error, "Kitchen revision refresh failed");
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Commerce outbox dispatch failed");
                            break;
                        }
                    }
                }
            }
            _ = deadlines.tick() => {
                for _ in 0..8 {
                    match order_expiry::expire_due(pool, Utc::now()).await {
                        Ok(0) => break,
                        Ok(_) => (),
                        Err(error) => {
                            tracing::warn!(%error, "Commerce acceptance expiry failed");
                            break;
                        }
                    }
                }
                for _ in 0..8 {
                    match crate::application::fleet::offers::run_due(
                        pool,
                        enforcement,
                        Utc::now(),
                    )
                    .await
                    {
                        Ok(0) => break,
                        Ok(_) => (),
                        Err(error) => {
                            tracing::warn!(%error, "Fleet offer timer failed");
                            break;
                        }
                    }
                }
            }
            _ = cleanup.tick() => {
                let now = Utc::now();
                for _ in 0..8 {
                    match checkout_attempts::prune_expired(pool, now, 1000).await {
                        Ok(count) if count < 1000 => break,
                        Ok(_) => (),
                        Err(error) => {
                            tracing::warn!(%error, "Commerce checkout cleanup failed");
                            break;
                        }
                    }
                }
                let cutoff = (now - chrono::Duration::days(7)).timestamp();
                if let Err(error) = commerce_notifications::finish_expired(pool, now.timestamp()).await {
                    tracing::warn!(%error, "Commerce notification expiry failed");
                }
                if let Err(error) = commerce_notifications::prune(pool, cutoff).await {
                    tracing::warn!(%error, "Commerce notification cleanup failed");
                }
            }
            _ = loyalty_expiry.tick() => {
                let now = Utc::now();
                match crate::application::loyalty::ledger::expire_due_lots(pool, now).await {
                    Ok(0) => (),
                    Ok(count) => tracing::info!(expired_lots = count, "QR Loyalty expiration sweep completed"),
                    Err(error) => tracing::warn!(%error, "QR Loyalty expiration sweep failed"),
                }
                match crate::application::loyalty::birthday_sweep::grant_due_birthdays(
                    pool,
                    crate::domain::commercial::catalog(),
                    Some("production"),
                    now,
                )
                .await
                {
                    Ok(0) => (),
                    Ok(count) => tracing::info!(granted = count, "QR Loyalty birthday sweep completed"),
                    Err(error) => tracing::warn!(%error, "QR Loyalty birthday sweep failed"),
                }
            }
        }
    }
}

async fn deliver_push(pool: &SqlitePool, sender: Arc<WebPushSender>) {
    loop {
        match notifications::send_pending(pool, &sender).await {
            Ok(count) if count == commerce_notifications::MAX_IN_FLIGHT => continue,
            Ok(_) => (),
            Err(error) => tracing::warn!(%error, "Commerce notification batch failed"),
        }
        sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::fn_addr_eq;

    use super::*;

    #[test]
    fn webhooks_follow_the_billing_mode_of_the_deployment() {
        let sandbox = Enforcement::Enforced {
            environment: "sandbox",
        };
        let modes = [Enforcement::NotEnforced, sandbox, connect::PRODUCTION];
        let handlers = modes.map(|mode| {
            let consumers = consumers(mode);
            assert!(
                consumers
                    .iter()
                    .map(|consumer| consumer.name)
                    .eq(CONSUMERS.iter().map(|consumer| consumer.name))
            );
            let webhooks = consumers.iter().find(|c| c.name == connect::NAME).unwrap();
            assert!(fn_addr_eq(webhooks.handle, connect::handler(mode)));
            webhooks.handle
        });
        assert!(!fn_addr_eq(handlers[0], handlers[1]));
        assert!(!fn_addr_eq(handlers[0], handlers[2]));
        assert!(!fn_addr_eq(handlers[1], handlers[2]));
    }
}
