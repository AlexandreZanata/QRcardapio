//! Stripe Payment Links checkouts and the local payment-intent → invoice mapping
//! used when no Stripe API key is configured.

use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::error::AppResult;

/// Finishes a links-mode reservation: the hosted URL is the embedded Payment
/// Link with our reference, and there is no provider checkout id yet (the
/// webhook supplies it). Only the `creating` row for this reference moves.
pub async fn store_link_checkout(
    pool: &SqlitePool,
    env: &str,
    est: &str,
    reference: &str,
    checkout_url: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE billing_checkouts SET checkout_status = 'open', checkout_url = ?, checkout_id = NULL
         WHERE environment = ? AND establishment_id = ? AND reference = ? AND checkout_status = 'creating'",
    )
    .bind(checkout_url)
    .bind(env)
    .bind(est)
    .bind(reference)
    .execute(pool)
    .await?;
    Ok(())
}

/// Upserts the provider-qualified (`stripe:pi_…` → `stripe:in_…`) mapping.
pub async fn record_invoice_payment(
    tx: &mut Transaction<'_, Sqlite>,
    env: &str,
    payment_intent_id: &str,
    invoice_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO billing_stripe_invoice_payments (environment, payment_intent_id, invoice_id, recorded_at)
         VALUES (?, ?, ?, datetime('now'))
         ON CONFLICT(environment, payment_intent_id) DO UPDATE
         SET invoice_id = excluded.invoice_id, recorded_at = excluded.recorded_at",
    )
    .bind(env)
    .bind(payment_intent_id)
    .bind(invoice_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The locally recorded invoice for a payment intent, if `invoice_payment.paid`
/// has been seen.
pub async fn invoice_for_payment_intent(
    tx: &mut Transaction<'_, Sqlite>,
    env: &str,
    payment_intent_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT invoice_id FROM billing_stripe_invoice_payments
         WHERE environment = ? AND payment_intent_id = ?",
    )
    .bind(env)
    .bind(payment_intent_id)
    .fetch_optional(&mut **tx)
    .await?)
}

/// `(checkout_id, checkout_status)` for a billing reference, used to warn when a
/// second paid checkout session arrives for an already-paid reference.
pub async fn checkout_for_reference(
    tx: &mut Transaction<'_, Sqlite>,
    env: &str,
    reference: &str,
) -> AppResult<Option<(Option<String>, String)>> {
    Ok(sqlx::query_as(
        "SELECT checkout_id, checkout_status FROM billing_checkouts
         WHERE environment = ? AND reference = ?",
    )
    .bind(env)
    .bind(reference)
    .fetch_optional(&mut **tx)
    .await?)
}
