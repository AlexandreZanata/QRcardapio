//! Manual attribution of an existing account to an affiliate by an administrator.
//!
//! The checks and the insert share one `BEGIN IMMEDIATE` transaction, so they serialize with
//! billing webhooks (which accrue commissions in their own immediate transactions): a payment
//! confirmed concurrently is either seen here (refusal) or arrives after the referral exists.

use sqlx::{Sqlite, SqlitePool, Transaction};

use super::affiliate_referrals::{NewReferral, insert_referral_in};
use crate::domain::affiliate::AttributionSource;
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

pub struct AdminAttach<'a> {
    pub referral_id: &'a str,
    pub affiliate_id: &'a str,
    pub affiliate_account_id: &'a str,
    pub referred_account_id: &'a str,
    pub admin_account_id: &'a str,
    pub now: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AttachOutcome {
    /// Referral created; bound to the account's first owned establishment when it has one.
    Attached { establishment_id: Option<String> },
    /// The account (or its establishment) already has a referral.
    AlreadyReferred,
    /// The affiliate's account is a member of an establishment of the referred account.
    SharesEstablishment,
    /// An owned establishment already has a confirmed or affiliate-evaluated payment.
    HasPayments,
}

pub async fn attach_existing_account(
    pool: &SqlitePool,
    input: AdminAttach<'_>,
) -> AppResult<AttachOutcome> {
    let mut tx = begin_immediate(pool).await?;
    let outcome = attach_in(&mut tx, &input).await?;
    if matches!(outcome, AttachOutcome::Attached { .. }) {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(outcome)
}

async fn attach_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: &AdminAttach<'_>,
) -> AppResult<AttachOutcome> {
    let referred: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM affiliate_referrals WHERE referred_account_id = ?)",
    )
    .bind(input.referred_account_id)
    .fetch_one(&mut **tx)
    .await?;
    if referred {
        return Ok(AttachOutcome::AlreadyReferred);
    }

    let shares: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM establishment_members m
            INNER JOIN establishment_members aff ON aff.establishment_id = m.establishment_id
            WHERE m.account_id = ? AND aff.account_id = ?
         )",
    )
    .bind(input.referred_account_id)
    .bind(input.affiliate_account_id)
    .fetch_one(&mut **tx)
    .await?;
    if shares {
        return Ok(AttachOutcome::SharesEstablishment);
    }

    // Commissions only accrue on establishments the referred account owns. Any payment there
    // that was confirmed (even if refunded since) or already evaluated for affiliate accrual
    // predates the attribution: refusing keeps commissions strictly non-retroactive.
    let paid: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM establishment_members m
            INNER JOIN billing_checkouts c ON c.establishment_id = m.establishment_id
            INNER JOIN billing_payments p
                ON p.environment = c.environment AND p.subscription_id = c.subscription_id
            WHERE m.account_id = ? AND m.member_role = 'owner'
              AND (p.confirmed_centavos IS NOT NULL OR EXISTS (
                  SELECT 1 FROM affiliate_evaluated_payments ev
                  WHERE ev.environment = p.environment AND ev.payment_id = p.payment_id
              ))
         )",
    )
    .bind(input.referred_account_id)
    .fetch_one(&mut **tx)
    .await?;
    if paid {
        return Ok(AttachOutcome::HasPayments);
    }

    // Same choice as the sign-up path: the account's first owned establishment.
    let establishment_id: Option<String> = sqlx::query_scalar(
        "SELECT establishment_id FROM establishment_members
         WHERE account_id = ? AND member_role = 'owner'
         ORDER BY created_at ASC LIMIT 1",
    )
    .bind(input.referred_account_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(est) = establishment_id.as_deref() {
        let bound: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM affiliate_referrals WHERE referred_establishment_id = ?)",
        )
        .bind(est)
        .fetch_one(&mut **tx)
        .await?;
        if bound {
            return Ok(AttachOutcome::AlreadyReferred);
        }
    }

    let inserted = insert_referral_in(
        tx,
        NewReferral {
            id: input.referral_id,
            affiliate_id: input.affiliate_id,
            referred_account_id: input.referred_account_id,
            referred_establishment_id: establishment_id.as_deref(),
            source: AttributionSource::Admin,
            attributed_by_account_id: Some(input.admin_account_id),
            now: input.now,
        },
    )
    .await?;
    if !inserted {
        return Ok(AttachOutcome::AlreadyReferred);
    }
    Ok(AttachOutcome::Attached { establishment_id })
}
