//! Outbox consumers for QR Loyalty: automatic order credits, refund reversals and cancellations.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{Value, json};
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use super::earning::{OrderEarning, order_earning_in};
use super::{growth_consumers, referral_consumers};
use crate::domain::commercial::{CommercialCatalog, GrantPolicy, catalog};
use crate::domain::entitlements::{
    AccessSource, Capability, CoveragePeriod, GrantKind, OperationalStatus, resolve,
};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::loyalty::{
    EntryKind, ProgramStatus, RefundReversalInput, compute_earned_points, compute_refund_reversal,
    local_date_for_tz,
};
use crate::error::AppResult;
use crate::infrastructure::database::queries::domain_events::{self, StoredEvent};
use crate::infrastructure::database::queries::entitlements as ent_queries;
use crate::infrastructure::database::queries::loyalty_ledger::{self, NewLedgerEntry};
use crate::infrastructure::database::queries::loyalty_referral_orders::CreditConsumers;
use crate::infrastructure::database::queries::{
    analytics_aggregates, loyalty_programs, loyalty_wallets,
};

/// Names of the outbox consumers that credit an order.
pub const CREDIT_CONSUMERS: CreditConsumers = CreditConsumers {
    order_completed: "loyalty.order_completed",
    payment_confirmed: "loyalty.payment_confirmed",
};

pub async fn handle_order_completed(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    evaluate_order_credit_with_catalog(tx, event, catalog(), Some("production")).await
}

pub async fn handle_payment_confirmed(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    evaluate_order_credit_with_catalog(tx, event, catalog(), Some("production")).await
}

pub async fn handle_order_cancelled(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let payload: Value = serde_json::from_str(&event.payload).unwrap_or(Value::Null);
    let Some(order_id) = payload.get("order_id").and_then(Value::as_str) else {
        return Ok(());
    };
    loyalty_wallets::mark_order_ineligible_in(
        tx,
        &event.establishment_id,
        order_id,
        &event.occurred_at,
    )
    .await
}

/// Evaluates whether a completed and fully paid order earns automatic loyalty points.
/// Re-checks operational status and `loyalty.points.manage` coverage as of `event.occurred_at`.
pub async fn evaluate_order_credit_with_catalog(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    commercial_catalog: &CommercialCatalog,
    billing_env: Option<&str>,
) -> AppResult<()> {
    let payload: Value = serde_json::from_str(&event.payload).unwrap_or(Value::Null);
    let Some(order_id) = payload.get("order_id").and_then(Value::as_str) else {
        return Ok(());
    };
    let est_id = &event.establishment_id;

    if loyalty_wallets::is_order_ineligible(&mut **tx, est_id, order_id).await? {
        return Ok(());
    }
    if loyalty_ledger::find_order_credit(&mut **tx, est_id, order_id)
        .await?
        .is_some()
    {
        return Ok(());
    }

    let Some(view) = loyalty_wallets::order_view(&mut **tx, est_id, order_id).await? else {
        return Ok(());
    };
    if view.state != "completed" {
        return Ok(());
    }
    let net_confirmed = view.confirmed_centavos - view.refunded_centavos;
    if view.total_centavos <= 0 || net_confirmed < view.total_centavos {
        return Ok(());
    }
    let Some(customer_id) = view.customer_id.as_deref() else {
        return Ok(());
    };

    let Some(program) = loyalty_programs::get_program(&mut **tx, est_id).await? else {
        return Ok(());
    };
    if program.status != ProgramStatus::Active.as_str() {
        return Ok(());
    }

    let event_dt = parse_event_time(&event.occurred_at);
    let event_date = local_date_for_tz(event_dt, &program.timezone);
    if !has_credit_entitlement(tx, commercial_catalog, billing_env, est_id, event_date).await? {
        return Ok(());
    }

    let Some(wallet) =
        loyalty_wallets::find_wallet_by_customer(&mut **tx, est_id, customer_id).await?
    else {
        return Ok(());
    };
    if wallet.closed_at.is_some() {
        return Ok(());
    }

    let eligible = (view.items_subtotal_centavos - view.discount_centavos)
        .max(0)
        .min(net_confirmed);
    let now_dt = Utc::now();
    let current_tier = growth_consumers::current_tier_before_credit_in(
        tx,
        est_id,
        &wallet.id,
        event_dt,
        event_dt.max(now_dt),
    )
    .await?;
    let base_points = compute_earned_points(
        eligible,
        program.points_per_real,
        program.min_eligible_centavos,
        None,
    );
    // The payment can be confirmed on a later day: the campaign is the one of the completion.
    let completed_at = view
        .completed_at
        .as_deref()
        .map_or(event_dt, parse_event_time);
    let OrderEarning { campaign, points } =
        order_earning_in(tx, est_id, &program, eligible, completed_at).await?;
    let expires_on = (event_date + Duration::days(program.expiration_days))
        .format("%Y-%m-%d")
        .to_string();
    let now = now_dt.to_rfc3339();
    let business_tz = analytics_aggregates::time_zone(&mut **tx, est_id)
        .await?
        .unwrap_or_else(|| program.timezone.clone());
    if points <= 0 {
        referral_consumers::settle_referral_on_order_credit_in(
            tx,
            est_id,
            &wallet.id,
            customer_id,
            order_id,
            eligible,
            program.rule_version,
            &expires_on,
            event_dt,
            &business_tz,
            &now,
        )
        .await?;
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
            kind: EntryKind::OrderCredit.as_str(),
            points,
            source_event_id: Some(&event.event_id),
            idempotency_key: Some(&format!("order_credit:{order_id}")),
            source_order_id: Some(order_id),
            reverses_entry_id: None,
            redemption_id: None,
            campaign_id: campaign.as_ref().map(|c| c.id.as_str()),
            rule_version: Some(program.rule_version),
            expires_on: Some(&expires_on),
            reason: "order_completed",
            created_by: None,
            occurred_at: &now,
        },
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
                "source_event_id": event.event_id,
            }),
        )
        .deduplicated(format!("loyalty_credit:{}", event.event_id)),
    )
    .await?;
    let mut total_delta = points;
    let mut next_seq = wallet.next_seq + 1;
    if let Some(tier) = current_tier.as_ref() {
        let bonus = growth_consumers::append_tier_bonus_if_eligible_in(
            tx,
            est_id,
            &wallet.id,
            order_id,
            base_points,
            next_seq,
            program.rule_version,
            &expires_on,
            tier,
            &now,
        )
        .await?;
        if bonus > 0 {
            total_delta = total_delta.saturating_add(bonus);
            next_seq += 1;
        }
    }
    loyalty_wallets::update_wallet_projection_in(tx, est_id, &wallet.id, total_delta, next_seq)
        .await?;
    referral_consumers::settle_referral_on_order_credit_in(
        tx,
        est_id,
        &wallet.id,
        customer_id,
        order_id,
        eligible,
        program.rule_version,
        &expires_on,
        event_dt,
        &business_tz,
        &now,
    )
    .await?;
    Ok(())
}

/// Appends an automatic proportional reversal on `PaymentRefunded` (allowed even after expiry/suspension).
pub async fn handle_payment_refunded(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let payload: Value = serde_json::from_str(&event.payload).unwrap_or(Value::Null);
    let Some(order_id) = payload.get("order_id").and_then(Value::as_str) else {
        return Ok(());
    };
    let est_id = &event.establishment_id;

    let refund_now = Utc::now().to_rfc3339();
    referral_consumers::reverse_referral_on_refund_in(tx, est_id, order_id, &refund_now).await?;

    let Some(credit) = loyalty_ledger::find_order_credit(&mut **tx, est_id, order_id).await? else {
        return Ok(());
    };
    let Some(view) = loyalty_wallets::order_view(&mut **tx, est_id, order_id).await? else {
        return Ok(());
    };
    let Some(wallet) = loyalty_wallets::get_wallet(&mut **tx, est_id, &credit.wallet_id).await?
    else {
        return Ok(());
    };

    let (already_rev, already_exp) =
        loyalty_ledger::sum_reversed_and_expired_for_credit(&mut **tx, est_id, &credit.id).await?;
    let (points_per_real, min_eligible) = match credit.rule_version {
        Some(ver) => loyalty_programs::get_program_version(&mut **tx, est_id, ver)
            .await?
            .unwrap_or((1, 0)),
        None => (1, 0),
    };
    let campaign = match credit.campaign_id.as_deref() {
        Some(cid) => loyalty_programs::get_campaign(&mut **tx, est_id, cid)
            .await?
            .and_then(|c| c.as_boost()),
        None => None,
    };

    let original_eligible = (view.items_subtotal_centavos - view.discount_centavos)
        .max(0)
        .min(view.confirmed_centavos);
    let to_reverse = compute_refund_reversal(RefundReversalInput {
        original_eligible_centavos: original_eligible,
        cumulative_refunded_centavos: view.refunded_centavos,
        credited_points: credit.points,
        already_reversed: already_rev,
        already_expired: already_exp,
        points_per_real,
        min_eligible_centavos: min_eligible,
        campaign,
    });
    let now = Utc::now().to_rfc3339();
    if to_reverse > 0 {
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
                source_event_id: Some(&event.event_id),
                idempotency_key: Some(&format!("refund_reversal:{}", event.event_id)),
                source_order_id: Some(order_id),
                reverses_entry_id: Some(&credit.id),
                redemption_id: None,
                campaign_id: None,
                rule_version: credit.rule_version,
                expires_on: None,
                reason: "payment_refunded",
                created_by: None,
                occurred_at: &now,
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
                    "reverses_entry_id": credit.id,
                    "points": to_reverse,
                }),
            )
            .deduplicated(format!("loyalty_reversal:{}", event.event_id)),
        )
        .await?;
    }
    growth_consumers::reverse_tier_bonus_on_refund_in(
        tx,
        est_id,
        order_id,
        &event.event_id,
        &view,
        &now,
    )
    .await?;
    Ok(())
}

pub(crate) async fn has_credit_entitlement(
    tx: &mut Transaction<'_, Sqlite>,
    commercial_catalog: &CommercialCatalog,
    billing_env: Option<&str>,
    establishment_id: &str,
    event_date: NaiveDate,
) -> AppResult<bool> {
    let policy = commercial_catalog
        .capability_lifecycle(Capability::LoyaltyPointsManage)
        .grants();
    if policy == GrantPolicy::Never {
        return Ok(false);
    }
    let op_status = ent_queries::operational_status(&mut **tx, establishment_id).await?;
    if OperationalStatus::parse(&op_status) != Some(OperationalStatus::Active) {
        return Ok(false);
    }
    let mut periods = Vec::new();
    for row in ent_queries::coverage_rows(&mut **tx, billing_env, establishment_id).await? {
        match (row.source.as_str(), row.capability) {
            ("contract", Some(cap)) if cap == Capability::LoyaltyPointsManage.as_str() => {
                periods.push(CoveragePeriod {
                    source: AccessSource::Contract {
                        contract_id: row.source_id,
                    },
                    starts_on: row.starts_on,
                    ends_on: row.ends_on,
                    renewing: row.renewing,
                });
            }
            ("grant", _) => {
                if let Some(kind) = row.grant_kind.as_deref().and_then(GrantKind::parse)
                    && commercial_catalog
                        .offer_capabilities(&row.offer_code)
                        .contains(&Capability::LoyaltyPointsManage)
                {
                    periods.push(CoveragePeriod {
                        source: AccessSource::Grant {
                            grant_id: row.source_id,
                            kind,
                        },
                        starts_on: row.starts_on,
                        ends_on: row.ends_on,
                        renewing: false,
                    });
                }
            }
            _ => {}
        }
    }
    let allowed: Vec<CoveragePeriod> = periods
        .into_iter()
        .filter(|p| match policy {
            GrantPolicy::Never => false,
            GrantPolicy::ExplicitGrantOnly => matches!(p.source, AccessSource::Grant { .. }),
            GrantPolicy::Always => true,
        })
        .collect();
    Ok(resolve(&allowed, event_date, 0).is_allowed())
}

fn parse_event_time(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}
