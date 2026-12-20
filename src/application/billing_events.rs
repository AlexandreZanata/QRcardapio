//! Applies normalized gateway events (Asaas, Stripe, Inter) to billing state, affiliate
//! commissions and contract activation in one transaction per delivery.

use chrono::Utc;
use sqlx::SqlitePool;

use crate::application::billing::provider_error;
use crate::domain::billing::billing_now;
use crate::domain::payments::{
    CheckoutState, GatewayEvent, PRIORITY_REVERSED, PRIORITY_SETTLED, PaymentProvider,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::asaas::Webhook;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::{
    affiliate_ledger, billing as queries, billing_stripe, commercial_changes, commercial_contracts,
};
use crate::infrastructure::stripe::StripeClient;
use crate::infrastructure::stripe::webhook::{Event as StripeEvent, Parsed as StripeParsed};

/// Stripe webhook: verified and deduplicated by event id. Refunds and disputes
/// resolve to the paid invoice through the local intent→invoice mapping when
/// `invoice_payment.paid` was seen, through the Stripe API when a key is
/// configured, or wait as a pending fact on the payment intent otherwise.
pub async fn process_stripe_event(
    pool: &SqlitePool,
    client: &StripeClient,
    event: StripeEvent,
) -> AppResult<()> {
    let env = client.config().environment.as_str();
    let live = env == "production";
    if event.livemode != live {
        return Err(AppError::Validation("error.invalid_billing_event"));
    }
    let key = event
        .dedupe_key()
        .ok_or(AppError::Validation("error.invalid_billing_event"))?;
    let parsed = event.into_parsed().map_err(|reason| {
        tracing::warn!(reason, "invalid Stripe event");
        AppError::Validation("error.invalid_billing_event")
    })?;
    match parsed {
        StripeParsed::Ignore => Ok(()),
        StripeParsed::Apply(events) => apply_events(pool, env, Some(&key), events).await,
        StripeParsed::InvoicePayment {
            payment_intent,
            invoice,
        } => {
            let Some(mut tx) = queries::begin_event(pool, env, &key).await? else {
                return Ok(());
            };
            let payment_intent = PaymentProvider::Stripe.qualify(&payment_intent);
            let invoice = PaymentProvider::Stripe.qualify(&invoice);
            billing_stripe::record_invoice_payment(&mut tx, env, &payment_intent, &invoice).await?;
            if let Some(change) =
                queries::take_payment_change(&mut tx, env, &payment_intent).await?
            {
                let restore = change.restore;
                let subscription = apply_payment_change(
                    &mut tx,
                    env,
                    &invoice,
                    &change.event_at,
                    restore,
                    billing_now().date_naive(),
                    &Utc::now().to_rfc3339(),
                )
                .await?;
                if restore && let Some(subscription) = subscription {
                    commercial_contracts::activate_for_subscription(
                        &mut tx,
                        env,
                        &subscription,
                        Some(&key),
                    )
                    .await?;
                }
            }
            tx.commit().await?;
            Ok(())
        }
        StripeParsed::Charge {
            payment_intent,
            restore,
            at,
        } => {
            let qualified = PaymentProvider::Stripe.qualify(&payment_intent);
            let Some(mut tx) = queries::begin_event(pool, env, &key).await? else {
                return Ok(());
            };
            if let Some(invoice) =
                billing_stripe::invoice_for_payment_intent(&mut tx, env, &qualified).await?
            {
                let subscription = apply_payment_change(
                    &mut tx,
                    env,
                    &invoice,
                    &at,
                    restore,
                    billing_now().date_naive(),
                    &Utc::now().to_rfc3339(),
                )
                .await?;
                if restore && let Some(subscription) = subscription {
                    commercial_contracts::activate_for_subscription(
                        &mut tx,
                        env,
                        &subscription,
                        Some(&key),
                    )
                    .await?;
                }
                tx.commit().await?;
                return Ok(());
            }
            if client.has_api_key() {
                // Network lookup before the write transaction, as before: release
                // the deduplication transaction and re-enter through apply_events.
                tx.rollback().await?;
                let Some(invoice) = client
                    .invoice_for_payment_intent(&payment_intent)
                    .await
                    .map_err(provider_error)?
                else {
                    return Ok(());
                };
                let payment_id = PaymentProvider::Stripe.qualify(&invoice);
                let event = if restore {
                    GatewayEvent::PaymentRestored { payment_id, at }
                } else {
                    GatewayEvent::PaymentReversed { payment_id, at }
                };
                return apply_events(pool, env, Some(&key), vec![event]).await;
            }
            queries::remember_payment_change(&mut tx, env, &qualified, &at, restore).await?;
            tx.commit().await?;
            Ok(())
        }
    }
}

/// Asaas webhook entry point: parses, deduplicates by event id and applies the event.
pub async fn process_webhook(pool: &SqlitePool, env: &str, event: Webhook) -> AppResult<()> {
    let event_id = event.id.clone();
    let Some(change) = event.into_change().map_err(|reason| {
        tracing::warn!(reason, "invalid Asaas event");
        AppError::Validation("error.invalid_billing_event")
    })?
    else {
        return Ok(());
    };
    apply_events(pool, env, Some(&event_id), vec![change]).await
}

/// Applies normalized gateway events in a single `BEGIN IMMEDIATE` transaction: billing
/// state, affiliate commissions and contract activation (outbox) commit together.
/// `dedupe_key` (provider-qualified event id) makes redelivery a no-op; state-based providers
/// (Inter re-fetch) pass `None` because applying the same state twice is idempotent.
pub async fn apply_events(
    pool: &SqlitePool,
    env: &str,
    dedupe_key: Option<&str>,
    events: Vec<GatewayEvent>,
) -> AppResult<()> {
    let mut tx = match dedupe_key {
        Some(key) => match queries::begin_event(pool, env, key).await? {
            Some(tx) => tx,
            None => return Ok(()),
        },
        None => begin_immediate(pool).await?,
    };
    apply_in_transaction(&mut tx, env, dedupe_key, events).await?;
    tx.commit().await?;
    Ok(())
}

/// Applies gateway facts inside a caller's write transaction, such as an Inter charge snapshot.
pub(super) async fn apply_in_transaction(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    env: &str,
    correlation: Option<&str>,
    events: Vec<GatewayEvent>,
) -> AppResult<()> {
    for event in events {
        apply_one(tx, env, correlation, event).await?;
    }
    Ok(())
}

async fn apply_one(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    env: &str,
    correlation: Option<&str>,
    event: GatewayEvent,
) -> AppResult<()> {
    let today = billing_now().date_naive();
    let now = Utc::now().to_rfc3339();
    match event {
        GatewayEvent::Checkout {
            id,
            reference,
            state,
        } => {
            if state == CheckoutState::Paid
                && id.starts_with("stripe:")
                && let Some(reference) = reference.as_deref()
                && let Some((existing_id, existing_status)) =
                    billing_stripe::checkout_for_reference(tx, env, reference).await?
                && existing_status == "paid"
                && existing_id
                    .as_deref()
                    .is_some_and(|existing| existing != id)
            {
                tracing::warn!(session_id = %id, "duplicate paid Stripe checkout session for an already paid checkout");
            }
            if state == CheckoutState::Paid
                && id.starts_with("stripe:")
                && let Some(reference) = reference.as_deref()
                && !billing_stripe::revive_discarded_checkout(tx, env, reference).await?
            {
                tracing::warn!(session_id = %id, "paid Stripe session for a discarded checkout while another checkout is paid");
            }
            queries::record_checkout(tx, env, &id, reference.as_deref(), state.as_str()).await?;
        }
        GatewayEvent::Subscription {
            id,
            checkout,
            state,
            at,
        } => {
            if let Some(checkout) = checkout {
                queries::link_subscription(tx, env, &checkout, &id).await?;
                affiliate_ledger::sync_subscription_commissions(tx, env, &id, today, &now).await?;
            }
            queries::record_subscription(tx, env, &id, state.as_str(), &at).await?;
            commercial_contracts::activate_for_subscription(tx, env, &id, correlation).await?;
        }
        GatewayEvent::Payment {
            id,
            checkout,
            subscription_id,
            confirmed_centavos,
            due_date,
            priority,
            at,
        } => {
            let linked_checkout = checkout.is_some();
            if let Some(checkout) = checkout {
                queries::link_subscription(tx, env, &checkout, &subscription_id).await?;
            }
            let payment = queries::Payment {
                id: &id,
                subscription: &subscription_id,
                due_date,
                confirmed_centavos,
                at: &at,
                priority,
            };
            queries::record_payment(tx, env, payment).await?;
            if let Some(confirmed) = confirmed_centavos {
                commercial_changes::bind_payment_in_tx(
                    tx,
                    env,
                    &subscription_id,
                    &id,
                    due_date,
                    confirmed,
                )
                .await?;
            }
            if confirmed_centavos.is_some()
                && let Some(change) = queries::take_payment_change(tx, env, &id).await?
            {
                record_payment_change(tx, env, &id, &change.event_at, change.restore).await?;
            }
            if linked_checkout {
                affiliate_ledger::sync_subscription_commissions(
                    tx,
                    env,
                    &subscription_id,
                    today,
                    &now,
                )
                .await?;
            } else {
                affiliate_ledger::sync_payment_commissions(tx, env, &id, today, &now).await?;
            }
            commercial_contracts::activate_for_subscription(tx, env, &subscription_id, correlation)
                .await?;
        }
        GatewayEvent::PaymentReversed { payment_id, at } => {
            apply_payment_change(tx, env, &payment_id, &at, false, today, &now).await?;
        }
        GatewayEvent::PaymentRestored { payment_id, at } => {
            if let Some(subscription) =
                apply_payment_change(tx, env, &payment_id, &at, true, today, &now).await?
            {
                commercial_contracts::activate_for_subscription(
                    tx,
                    env,
                    &subscription,
                    correlation,
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// Reverses or restores a recorded payment. Returns its subscription when something changed.
async fn apply_payment_change(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    env: &str,
    payment_id: &str,
    at: &str,
    restore: bool,
    today: chrono::NaiveDate,
    now: &str,
) -> AppResult<Option<String>> {
    let subscription = record_payment_change(tx, env, payment_id, at, restore).await?;
    if subscription.is_some() {
        affiliate_ledger::sync_payment_commissions(tx, env, payment_id, today, now).await?;
    }
    Ok(subscription)
}

/// If settlement has not arrived, retain the fact rather than committing an ignored event.
/// Settlement drains this record before granting coverage or evaluating commissions.
async fn record_payment_change(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    env: &str,
    payment_id: &str,
    at: &str,
    restore: bool,
) -> AppResult<Option<String>> {
    let Some(found) = queries::payment_by_id(tx, env, payment_id).await? else {
        queries::remember_payment_change(tx, env, payment_id, at, restore).await?;
        return Ok(None);
    };
    let (confirmed, priority) = match (restore, found.settled_centavos) {
        (true, Some(settled)) => (Some(settled), PRIORITY_SETTLED),
        (true, None) => {
            queries::remember_payment_change(tx, env, payment_id, at, restore).await?;
            return Ok(None);
        }
        (false, _) => (None, PRIORITY_REVERSED),
    };
    let payment = queries::Payment {
        id: &found.payment_id,
        subscription: &found.subscription_id,
        due_date: found.due_date,
        confirmed_centavos: confirmed,
        at,
        priority,
    };
    queries::record_payment(tx, env, payment).await?;
    Ok(Some(found.subscription_id))
}
