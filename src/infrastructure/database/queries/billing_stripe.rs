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

/// Closes the establishment's unpaid Payment Link checkout so another cycle can be chosen.
/// Only a link that never produced a Stripe session is closed; a later payment for it is
/// still honoured by [`revive_discarded_checkout`].
pub async fn discard_link_checkout(pool: &SqlitePool, env: &str, est: &str) -> AppResult<bool> {
    let result = sqlx::query(
        "UPDATE billing_checkouts SET checkout_status = 'closed'
         WHERE environment = ? AND establishment_id = ? AND provider = 'stripe'
           AND checkout_status = 'open' AND checkout_id IS NULL AND subscription_id IS NULL",
    )
    .bind(env)
    .bind(est)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// A customer may pay a Payment Link after discarding it (another tab, a late webhook).
/// The payment wins over an unpaid replacement: the replacement is closed and the paid
/// reference reopened, so the regular checkout events link it. Returns `false` when the
/// establishment already has a paid checkout (a duplicate purchase the operator refunds).
pub async fn revive_discarded_checkout(
    tx: &mut Transaction<'_, Sqlite>,
    env: &str,
    reference: &str,
) -> AppResult<bool> {
    let establishment: Option<String> = sqlx::query_scalar(
        "SELECT establishment_id FROM billing_checkouts
         WHERE environment = ? AND reference = ? AND provider = 'stripe'
           AND checkout_status = 'closed' AND checkout_id IS NULL AND subscription_id IS NULL",
    )
    .bind(env)
    .bind(reference)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(establishment) = establishment else {
        return Ok(true);
    };
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM billing_checkouts
         WHERE environment = ? AND establishment_id = ? AND reference <> ?
           AND checkout_status <> 'closed' AND subscription_status <> 'deleted'
           AND (checkout_id IS NOT NULL OR subscription_id IS NOT NULL
                OR checkout_status NOT IN ('creating', 'open')))",
    )
    .bind(env)
    .bind(&establishment)
    .bind(reference)
    .fetch_one(&mut **tx)
    .await?;
    if blocked {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE billing_checkouts SET checkout_status = 'closed'
         WHERE environment = ? AND establishment_id = ? AND reference <> ?
           AND checkout_status IN ('creating', 'open') AND checkout_id IS NULL
           AND subscription_id IS NULL",
    )
    .bind(env)
    .bind(&establishment)
    .bind(reference)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE billing_checkouts SET checkout_status = 'open'
         WHERE environment = ? AND reference = ? AND establishment_id = ?
           AND checkout_status = 'closed' AND checkout_id IS NULL AND subscription_id IS NULL",
    )
    .bind(env)
    .bind(reference)
    .bind(&establishment)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}
