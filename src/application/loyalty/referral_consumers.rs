//! Referral bonus settlement and full-refund reversal run inside the existing Loyalty consumers.
//!
//! No new consumer or event type is registered: replaying historical outbox events from seq 0 is
//! harmless because older events have no `pending` row in `loyalty_referrals`.

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use super::consumers::CREDIT_CONSUMERS;
use super::growth::local_date_for_business_tz;
use crate::domain::events::{EventType, NewEvent};
use crate::domain::loyalty::EntryKind;
use crate::domain::loyalty::referral::{
    REFERRAL_BONUS_REASON, REFERRAL_BONUS_REVERSAL_REASON, ReferralState,
};
use crate::error::AppResult;
use crate::infrastructure::database::queries::domain_events;
use crate::infrastructure::database::queries::loyalty_ledger::{self, NewLedgerEntry};
use crate::infrastructure::database::queries::loyalty_referral_orders::{
    credit_event_waits_in, first_valid_order_in,
};
use crate::infrastructure::database::queries::loyalty_referrals::{self, SettleReferral};
use crate::infrastructure::database::queries::{loyalty_referral_settings, loyalty_wallets};

#[allow(clippy::too_many_arguments)]
pub(super) async fn settle_referral_on_order_credit_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    referred_wallet_id: &str,
    customer_id: &str,
    order_id: &str,
    eligible_centavos: i64,
    rule_version: i64,
    expires_on: &str,
    event_dt: DateTime<Utc>,
    business_tz: &str,
    now_iso: &str,
) -> AppResult<()> {
    let Some(pending) =
        loyalty_referrals::find_pending_by_referred_in(&mut **tx, est_id, referred_wallet_id)
            .await?
    else {
        return Ok(());
    };
    let refused = match first_valid_order_in(&mut **tx, est_id, customer_id).await? {
        Some(first) if first != order_id => {
            // The worker handles completions before payments, and a failed event comes back
            // later: the first order settles the invitation when its own event is handled.
            if credit_event_waits_in(&mut **tx, est_id, &first, CREDIT_CONSUMERS).await? {
                return Ok(());
            }
            Some(ReferralState::NotFirst)
        }
        _ if eligible_centavos < pending.min_order_centavos => Some(ReferralState::BelowMinimum),
        _ => None,
    };
    if let Some(state) = refused {
        let _ = loyalty_referrals::settle_pending_in(
            tx,
            SettleReferral {
                id: &pending.id,
                establishment_id: est_id,
                state: state.as_str(),
                settled_order_id: order_id,
                settled_month: None,
                referrer_entry_id: None,
                referred_entry_id: None,
                closed_at: now_iso,
            },
        )
        .await?;
        return Ok(());
    }

    let settled_month = local_date_for_business_tz(event_dt, business_tz)
        .format("%Y-%m")
        .to_string();
    let settings = loyalty_referral_settings::get_settings_or_default(&mut **tx, est_id).await?;
    let used_in_month = loyalty_referrals::count_rewarded_in_month_in(
        &mut **tx,
        est_id,
        &pending.referrer_wallet_id,
        &settled_month,
    )
    .await?;
    let referrer_wallet_open =
        loyalty_wallets::get_wallet(&mut **tx, est_id, &pending.referrer_wallet_id)
            .await?
            .is_some_and(|w| w.closed_at.is_none());

    let credit_referrer = pending.referrer_points > 0
        && referrer_wallet_open
        && used_in_month < settings.monthly_limit;
    let credit_referred = pending.referred_points > 0;

    let referrer_entry_id = if credit_referrer {
        append_referral_credit_in(
            tx,
            est_id,
            &pending.id,
            "referrer",
            &pending.referrer_wallet_id,
            pending.referrer_points,
            rule_version,
            expires_on,
            now_iso,
        )
        .await?
    } else {
        None
    };
    let referred_entry_id = if credit_referred {
        append_referral_credit_in(
            tx,
            est_id,
            &pending.id,
            "referred",
            &pending.referred_wallet_id,
            pending.referred_points,
            rule_version,
            expires_on,
            now_iso,
        )
        .await?
    } else {
        None
    };

    // `Rewarded` means that every side with points in the rules received them.
    let new_state = match (&referrer_entry_id, &referred_entry_id) {
        (Some(_), _) => ReferralState::Rewarded,
        (None, Some(_)) if pending.referrer_points == 0 => ReferralState::Rewarded,
        (None, Some(_)) => ReferralState::ReferredOnly,
        (None, None) => ReferralState::Unrewarded,
    };
    let _ = loyalty_referrals::settle_pending_in(
        tx,
        SettleReferral {
            id: &pending.id,
            establishment_id: est_id,
            state: new_state.as_str(),
            settled_order_id: order_id,
            settled_month: Some(&settled_month),
            referrer_entry_id: referrer_entry_id.as_deref(),
            referred_entry_id: referred_entry_id.as_deref(),
            closed_at: now_iso,
        },
    )
    .await?;
    Ok(())
}

/// Reverses both referral bonus entries only when the settled order is fully refunded.
/// Allowed after module expiry, matching other Loyalty reversals.
pub(super) async fn reverse_referral_on_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    now_iso: &str,
) -> AppResult<()> {
    let Some(referral) =
        loyalty_referrals::find_by_settled_order_in(&mut **tx, est_id, order_id).await?
    else {
        return Ok(());
    };
    let Some(view) = loyalty_wallets::order_view(&mut **tx, est_id, order_id).await? else {
        return Ok(());
    };
    if view.confirmed_centavos <= 0 || view.refunded_centavos < view.confirmed_centavos {
        return Ok(());
    }
    for (side, entry_id_opt) in [
        ("referrer", referral.referrer_entry_id.as_deref()),
        ("referred", referral.referred_entry_id.as_deref()),
    ] {
        if let Some(orig_entry_id) = entry_id_opt {
            reverse_side_in(tx, est_id, &referral.id, side, orig_entry_id, now_iso).await?;
        }
    }
    let _ = loyalty_referrals::mark_reversed_in(tx, est_id, &referral.id, now_iso).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn append_referral_credit_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    referral_id: &str,
    side: &str,
    wallet_id: &str,
    points: i64,
    rule_version: i64,
    expires_on: &str,
    now_iso: &str,
) -> AppResult<Option<String>> {
    let idem_key = format!("referral_bonus:{referral_id}:{side}");
    if let Some(existing) =
        loyalty_ledger::find_by_idempotency(&mut **tx, est_id, &idem_key).await?
    {
        return Ok(Some(existing.id));
    }
    // Always re-read the wallet so next_seq reflects any order credit or tier bonus written above.
    let Some(wallet) = loyalty_wallets::get_wallet(&mut **tx, est_id, wallet_id).await? else {
        return Ok(None);
    };
    if wallet.closed_at.is_some() {
        return Ok(None);
    }
    let entry_id = Uuid::now_v7().to_string();
    loyalty_ledger::insert_entry_in(
        tx,
        NewLedgerEntry {
            id: &entry_id,
            establishment_id: est_id,
            wallet_id: &wallet.id,
            seq: wallet.next_seq,
            kind: EntryKind::OrderCredit.as_str(),
            points,
            source_event_id: None,
            idempotency_key: Some(&idem_key),
            source_order_id: None,
            reverses_entry_id: None,
            redemption_id: None,
            campaign_id: None,
            rule_version: Some(rule_version),
            expires_on: Some(expires_on),
            reason: REFERRAL_BONUS_REASON,
            created_by: None,
            occurred_at: now_iso,
        },
    )
    .await?;
    loyalty_wallets::update_wallet_projection_in(
        tx,
        est_id,
        &wallet.id,
        points,
        wallet.next_seq + 1,
    )
    .await?;
    domain_events::append(
        tx,
        &NewEvent::new(
            EventType::LoyaltyPointsGranted,
            est_id,
            &wallet.id,
            json!({
                "wallet_id": wallet.id,
                "entry_id": entry_id,
                "points": points,
                "source_event_id": null,
            }),
        )
        .deduplicated(format!("loyalty_referral_bonus:{referral_id}:{side}")),
    )
    .await?;
    Ok(Some(entry_id))
}

async fn reverse_side_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    referral_id: &str,
    side: &str,
    orig_entry_id: &str,
    now_iso: &str,
) -> AppResult<()> {
    let idem_key = format!("referral_bonus_reversal:{referral_id}:{side}");
    if loyalty_ledger::find_by_idempotency(&mut **tx, est_id, &idem_key)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let Some(orig) = loyalty_ledger::get_entry(&mut **tx, est_id, orig_entry_id).await? else {
        return Ok(());
    };
    let Some(wallet) = loyalty_wallets::get_wallet(&mut **tx, est_id, &orig.wallet_id).await?
    else {
        return Ok(());
    };
    if wallet.closed_at.is_some() {
        return Ok(());
    }
    let (already_rev, already_exp) =
        loyalty_ledger::sum_reversed_and_expired_for_credit(&mut **tx, est_id, &orig.id).await?;
    let to_reverse = (orig.points - already_rev - already_exp).max(0);
    if to_reverse <= 0 {
        return Ok(());
    }
    let entry_id = Uuid::now_v7().to_string();
    loyalty_ledger::insert_entry_in(
        tx,
        NewLedgerEntry {
            id: &entry_id,
            establishment_id: est_id,
            wallet_id: &wallet.id,
            seq: wallet.next_seq,
            kind: EntryKind::Reversal.as_str(),
            points: -to_reverse,
            source_event_id: None,
            idempotency_key: Some(&idem_key),
            source_order_id: None,
            reverses_entry_id: Some(&orig.id),
            redemption_id: None,
            campaign_id: None,
            rule_version: orig.rule_version,
            expires_on: None,
            reason: REFERRAL_BONUS_REVERSAL_REASON,
            created_by: None,
            occurred_at: now_iso,
        },
    )
    .await?;
    loyalty_wallets::update_wallet_projection_in(
        tx,
        est_id,
        &wallet.id,
        -to_reverse,
        wallet.next_seq + 1,
    )
    .await?;
    domain_events::append(
        tx,
        &NewEvent::new(
            EventType::LoyaltyPointsReversed,
            est_id,
            &wallet.id,
            json!({
                "wallet_id": wallet.id,
                "entry_id": entry_id,
                "reverses_entry_id": orig.id,
                "points": to_reverse,
            }),
        )
        .deduplicated(format!("loyalty_referral_reversal:{referral_id}:{side}")),
    )
    .await?;
    Ok(())
}
