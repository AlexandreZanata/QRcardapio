//! Tier bonus grant and proportional refund reversal helpers called inside Loyalty consumers.

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use crate::domain::events::{EventType, NewEvent};
use crate::domain::loyalty::growth::compute_tier_bonus_points;
use crate::domain::loyalty::{EntryKind, compute_earned_points};
use crate::error::AppResult;
use crate::infrastructure::database::queries::domain_events;
use crate::infrastructure::database::queries::loyalty_growth::{self, NewBonusEntry};
use crate::infrastructure::database::queries::loyalty_ledger::{self, NewLedgerEntry};
use crate::infrastructure::database::queries::loyalty_wallets::LoyaltyOrderView;
use crate::infrastructure::database::queries::{loyalty_programs, loyalty_wallets};

#[allow(clippy::too_many_arguments)]
pub(super) async fn append_tier_bonus_if_eligible_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    wallet_id: &str,
    order_id: &str,
    base_points: i64,
    next_seq: i64,
    rule_version: i64,
    expires_on: &str,
    tier: &crate::domain::loyalty::growth::TierDefinition,
    now_iso: &str,
) -> AppResult<i64> {
    let bonus = compute_tier_bonus_points(base_points, tier.multiplier_bps);
    if bonus <= 0 {
        return Ok(0);
    }
    let idem_key = format!("tier_bonus:{order_id}");
    if loyalty_ledger::find_by_idempotency(&mut **tx, est_id, &idem_key)
        .await?
        .is_some()
    {
        return Ok(0);
    }
    let entry_id = Uuid::now_v7().to_string();
    // Keep source_event_id and source_order_id NULL so unique indexes on the main order credit
    // never collide and the previous binary still handles open credit lots/expiration cleanly.
    loyalty_ledger::insert_entry_in(
        tx,
        NewLedgerEntry {
            id: &entry_id,
            establishment_id: est_id,
            wallet_id,
            seq: next_seq,
            kind: EntryKind::OrderCredit.as_str(),
            points: bonus,
            source_event_id: None,
            idempotency_key: Some(&idem_key),
            source_order_id: None,
            reverses_entry_id: None,
            redemption_id: None,
            campaign_id: None,
            rule_version: Some(rule_version),
            expires_on: Some(expires_on),
            reason: "tier_bonus",
            created_by: None,
            occurred_at: now_iso,
        },
    )
    .await?;
    loyalty_growth::insert_bonus_entry_in(
        tx,
        NewBonusEntry {
            entry_id: &entry_id,
            establishment_id: est_id,
            wallet_id,
            bonus_kind: "tier_bonus",
            order_id: Some(order_id),
            base_points,
            multiplier_bps: tier.multiplier_bps,
            tier_id: Some(&tier.id),
            tier_name_pt: &tier.name_pt,
            tier_name_en: &tier.name_en,
            tier_name_es: &tier.name_es,
            bonus_year: None,
            created_at: now_iso,
        },
    )
    .await?;
    domain_events::append(
        tx,
        &NewEvent::new(
            EventType::LoyaltyPointsGranted,
            est_id,
            wallet_id,
            json!({
                "wallet_id": wallet_id,
                "entry_id": entry_id,
                "points": bonus,
                "source_event_id": null,
            }),
        )
        .deduplicated(format!("loyalty_tier_bonus:{order_id}")),
    )
    .await?;
    Ok(bonus)
}

pub(super) async fn reverse_tier_bonus_on_refund_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    event_id: &str,
    view: &LoyaltyOrderView,
    now_iso: &str,
) -> AppResult<()> {
    let Some(bonus) =
        loyalty_growth::find_tier_bonus_for_order(&mut **tx, est_id, order_id).await?
    else {
        return Ok(());
    };
    let idem_key = format!("tier_bonus_reversal:{event_id}");
    if loyalty_ledger::find_by_idempotency(&mut **tx, est_id, &idem_key)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let Some(wallet) = loyalty_wallets::get_wallet(&mut **tx, est_id, &bonus.wallet_id).await?
    else {
        return Ok(());
    };
    let (already_rev, already_exp) =
        loyalty_ledger::sum_reversed_and_expired_for_credit(&mut **tx, est_id, &bonus.entry_id)
            .await?;
    let (points_per_real, min_eligible) = match bonus.rule_version {
        Some(ver) => loyalty_programs::get_program_version(&mut **tx, est_id, ver)
            .await?
            .unwrap_or((1, 0)),
        None => (1, 0),
    };
    let original_eligible = (view.items_subtotal_centavos - view.discount_centavos)
        .max(0)
        .min(view.confirmed_centavos);
    let remaining_eligible = (original_eligible - view.refunded_centavos).max(0);
    let remaining_base =
        compute_earned_points(remaining_eligible, points_per_real, min_eligible, None);
    let should_remain = compute_tier_bonus_points(remaining_base, bonus.multiplier_bps);
    let max_reversible = (bonus.credited_points - already_rev - already_exp).max(0);
    let to_reverse = (bonus.credited_points - already_rev - already_exp - should_remain)
        .max(0)
        .min(max_reversible);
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
            source_order_id: Some(order_id),
            reverses_entry_id: Some(&bonus.entry_id),
            redemption_id: None,
            campaign_id: None,
            rule_version: bonus.rule_version,
            expires_on: None,
            reason: "tier_bonus_reversal",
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
                "reverses_entry_id": bonus.entry_id,
                "points": to_reverse,
            }),
        )
        .deduplicated(format!("loyalty_tier_bonus_reversal:{event_id}")),
    )
    .await?;
    Ok(())
}

/// Evaluates the wallet's tier before the new order credit is appended.
/// Uses `event_dt` for the window start and `upper_bound` so late-processed credits are included.
pub(super) async fn current_tier_before_credit_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    wallet_id: &str,
    event_dt: DateTime<Utc>,
    upper_bound: DateTime<Utc>,
) -> AppResult<Option<crate::domain::loyalty::growth::TierDefinition>> {
    Ok(super::growth::wallet_tier_status_for_window_in(
        tx,
        est_id,
        wallet_id,
        event_dt,
        upper_bound,
    )
    .await?
    .and_then(|status| status.current))
}
