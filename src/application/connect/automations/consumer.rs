//! Outbox consumer that queues pending QR Connect automation runs without network calls.
//!
//! Starts at seq 0 when first deployed (do not seed the checkpoint). The staleness check
//! drops events older than 10 minutes so replaying history creates no runs.

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use crate::domain::commerce::order::Order;
use crate::domain::connect::automations::{
    AUTOMATION_EVENTS, AutomationRecipe, DisabledReason, HOUR_WINDOW_MS, MAX_RUNS_PER_HOUR,
    STALENESS_WINDOW_MS, extract_trigger_facts, is_acceptable_event_channel,
    is_auto_completable_pickup, matches_condition,
};
use crate::domain::events::EventType;
use crate::error::AppResult;
use crate::infrastructure::database::queries::connect_automations::{self, NewAutomationRun};
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::orders;

pub const NAME: &str = "connect.automations";
pub const EVENT_TYPES: &[EventType] = &AUTOMATION_EVENTS;

pub async fn handle(tx: &mut Transaction<'_, Sqlite>, event: &StoredEvent) -> AppResult<()> {
    handle_at(tx, event, Utc::now()).await
}

pub async fn handle_at(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let now_ms = now.timestamp_millis();
    let Ok(occurred_at) = DateTime::parse_from_rfc3339(&event.occurred_at) else {
        return Ok(());
    };
    let occurred_at_ms = occurred_at.to_utc().timestamp_millis();
    // Layer 0 (staleness): first deployment and roll-forward ignore history older than 10 min.
    if now_ms.saturating_sub(occurred_at_ms) > STALENESS_WINDOW_MS {
        return Ok(());
    }

    let automations = connect_automations::list_enabled_for_event_in(
        tx,
        &event.establishment_id,
        &event.event_type,
    )
    .await?;
    if automations.is_empty() {
        return Ok(());
    }

    let Some(facts) = extract_trigger_facts(&event.event_type, &event.aggregate_id, &event.payload)
    else {
        return Ok(());
    };

    // Layer 1 (causation): skip events caused by an earlier run on the same order.
    if let Some(causation_id) = event.causation_id.as_deref()
        && connect_automations::event_caused_by_run_in(
            tx,
            &event.establishment_id,
            &facts.order_id,
            causation_id,
        )
        .await?
    {
        return Ok(());
    }

    let hour_ago_ms = now_ms.saturating_sub(HOUR_WINDOW_MS);
    let now_str = now.to_rfc3339();
    let mut loaded_order: Option<Option<Order>> = None;
    for automation in automations {
        if occurred_at_ms < automation.enabled_at_ms {
            continue;
        }
        let Some(recipe) = AutomationRecipe::parse(&automation.recipe) else {
            continue;
        };
        if !matches_condition(recipe, automation.amount_centavos, facts.amount_centavos) {
            continue;
        }
        // Skip orders this recipe can never act on before counting against the hourly cap.
        match recipe {
            AutomationRecipe::AcceptUpTo => {
                if !is_acceptable_event_channel(facts.channel.as_deref()) {
                    continue;
                }
            }
            AutomationRecipe::CompletePickupOnPayment => {
                let order = match &loaded_order {
                    Some(cached) => cached.as_ref(),
                    None => {
                        let fetched =
                            orders::get(&mut **tx, &event.establishment_id, &facts.order_id)
                                .await?;
                        loaded_order.insert(fetched).as_ref()
                    }
                };
                if !order.is_some_and(is_auto_completable_pickup) {
                    continue;
                }
            }
            AutomationRecipe::WebhookAbove => {}
        }
        // Duplicate delivery of the same event must not count against the hourly cap.
        if connect_automations::has_run_for_event_in(
            tx,
            &event.establishment_id,
            &automation.id,
            &event.event_id,
        )
        .await?
        {
            continue;
        }
        // Layer 3 (hourly cap): disable the rule at 200 runs/hour since the last enable. Sales
        // of the counter cannot be part of a loop and neither count nor meet the cap.
        let cap_since_ms = hour_ago_ms.max(automation.enabled_at_ms);
        let recent = connect_automations::count_runs_since_in(
            tx,
            &event.establishment_id,
            &automation.id,
            cap_since_ms,
        )
        .await?;
        if recent >= MAX_RUNS_PER_HOUR
            && !connect_automations::is_counter_order_in(
                tx,
                &event.establishment_id,
                &facts.order_id,
            )
            .await?
        {
            connect_automations::disable_in(
                tx,
                &event.establishment_id,
                &automation.id,
                DisabledReason::HourlyLimit.as_str(),
                &now_str,
            )
            .await?;
            continue;
        }
        let run_id = Uuid::now_v7().to_string();
        connect_automations::enqueue_run_in(
            tx,
            &NewAutomationRun {
                id: &run_id,
                establishment_id: &event.establishment_id,
                automation_id: &automation.id,
                event_id: &event.event_id,
                event_seq: event.seq,
                event_type: &event.event_type,
                order_id: &facts.order_id,
                occurred_at_ms,
                next_attempt_at_ms: now_ms,
                created_at_ms: now_ms,
            },
        )
        .await?;
    }
    Ok(())
}
