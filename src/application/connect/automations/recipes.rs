//! Execution of each QR Connect automation recipe inside the runner's savepoint.

use chrono::{DateTime, Duration, Utc};
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use crate::application::commerce::order_transitions;
use crate::application::connect::consumers::envelope_json;
use crate::application::delivery::acceptance::acceptance_promise_in;
use crate::domain::commerce::order::{
    Fulfillment, OrderAction, OrderChannel, OrderEventContext, TransitionOrder,
};
use crate::domain::commerce::state_machine::{Actor, OrderPaymentState, OrderState};
use crate::domain::connect::automations::{
    AutomationRecipe, RunReason, is_auto_acceptable_order, is_auto_completable_pickup,
};
use crate::domain::connect::next_delivery_deadline_ms;
use crate::domain::delivery::storefront::DEFAULT_PREP_MINUTES;
use crate::error::AppResult;
use crate::infrastructure::database::queries::connect_automations::{
    AutomationRow, AutomationRunRow,
};
use crate::infrastructure::database::queries::connect_deliveries::{self, NewDelivery};
use crate::infrastructure::database::queries::{
    connect_webhooks, domain_events, order_payments, orders,
};

pub(super) enum RecipeOutcome {
    Succeeded { notify_outbox: bool },
    Skipped(RunReason),
}

pub(super) async fn execute_recipe_in(
    sp: &mut Transaction<'_, Sqlite>,
    run: &AutomationRunRow,
    automation: &AutomationRow,
    recipe: AutomationRecipe,
    webhook_key_present: bool,
    now: DateTime<Utc>,
) -> AppResult<RecipeOutcome> {
    match recipe {
        AutomationRecipe::AcceptUpTo => accept_order_in(sp, run, now).await,
        AutomationRecipe::WebhookAbove => {
            enqueue_webhook_in(sp, run, automation, webhook_key_present, now).await
        }
        AutomationRecipe::CompletePickupOnPayment => complete_pickup_in(sp, run, now).await,
    }
}

async fn accept_order_in(
    sp: &mut Transaction<'_, Sqlite>,
    run: &AutomationRunRow,
    now: DateTime<Utc>,
) -> AppResult<RecipeOutcome> {
    let Some(order) = orders::get(&mut **sp, &run.establishment_id, &run.order_id).await? else {
        return Ok(RecipeOutcome::Skipped(RunReason::OrderChanged));
    };
    if !is_auto_acceptable_order(&order) {
        return Ok(RecipeOutcome::Skipped(RunReason::UnsupportedChannel));
    }
    if order.state != OrderState::Placed {
        return Ok(RecipeOutcome::Skipped(RunReason::OrderChanged));
    }
    let promised_at = if order.channel == OrderChannel::External {
        now + Duration::minutes(DEFAULT_PREP_MINUTES)
    } else {
        acceptance_promise_in(
            sp,
            &run.establishment_id,
            &order.id,
            order.fulfillment == Fulfillment::Delivery,
            None,
            now,
        )
        .await?
    };
    let causation_id = Uuid::parse_str(&run.event_id).ok();
    order_transitions::transition_in(
        sp,
        &run.establishment_id,
        &order.id,
        TransitionOrder {
            expected_state: OrderState::Placed,
            expected_version: order.version,
            action: OrderAction::Accept { promised_at },
            actor: Actor::System,
            actor_account_id: None,
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id,
            },
        },
        now,
    )
    .await?;
    Ok(RecipeOutcome::Succeeded {
        notify_outbox: true,
    })
}

async fn enqueue_webhook_in(
    sp: &mut Transaction<'_, Sqlite>,
    run: &AutomationRunRow,
    automation: &AutomationRow,
    webhook_key_present: bool,
    now: DateTime<Utc>,
) -> AppResult<RecipeOutcome> {
    if !webhook_key_present {
        return Ok(RecipeOutcome::Skipped(RunReason::KeyMissing));
    }
    let Some(endpoint_id) = automation.webhook_endpoint_id.as_deref() else {
        return Ok(RecipeOutcome::Skipped(RunReason::EndpointMissing));
    };
    let Some(endpoint) =
        connect_webhooks::find_for_est_in(sp, &run.establishment_id, endpoint_id).await?
    else {
        return Ok(RecipeOutcome::Skipped(RunReason::EndpointMissing));
    };
    if endpoint.enabled != 1 {
        return Ok(RecipeOutcome::Skipped(RunReason::EndpointOff));
    }
    let Some(event) =
        domain_events::get_by_id(&mut **sp, &run.establishment_id, &run.event_id).await?
    else {
        return Ok(RecipeOutcome::Skipped(RunReason::Stale));
    };
    let envelope = envelope_json(&event)?;
    let now_ms = now.timestamp_millis();
    let now_str = now.to_rfc3339();
    let delivery_id = Uuid::now_v7().to_string();
    let inserted = connect_deliveries::enqueue_in(
        sp,
        &NewDelivery {
            id: &delivery_id,
            establishment_id: &run.establishment_id,
            endpoint_id: &endpoint.id,
            event_id: &event.event_id,
            event_seq: event.seq,
            event_type: &event.event_type,
            aggregate_type: &event.aggregate_type,
            aggregate_id: &event.aggregate_id,
            envelope_json: &envelope,
            next_attempt_at_ms: now_ms,
            first_attempt_deadline_ms: next_delivery_deadline_ms(now_ms),
            created_at_ms: now_ms,
            now: &now_str,
        },
    )
    .await?;
    Ok(if inserted {
        RecipeOutcome::Succeeded {
            notify_outbox: false,
        }
    } else {
        RecipeOutcome::Skipped(RunReason::AlreadySent)
    })
}

async fn complete_pickup_in(
    sp: &mut Transaction<'_, Sqlite>,
    run: &AutomationRunRow,
    now: DateTime<Utc>,
) -> AppResult<RecipeOutcome> {
    let Some(order) = orders::get(&mut **sp, &run.establishment_id, &run.order_id).await? else {
        return Ok(RecipeOutcome::Skipped(RunReason::OrderChanged));
    };
    if !is_auto_completable_pickup(&order) {
        return Ok(RecipeOutcome::Skipped(RunReason::UnsupportedChannel));
    }
    if order.state != OrderState::Ready {
        return Ok(RecipeOutcome::Skipped(RunReason::OrderNotReady));
    }
    let Some(event) =
        domain_events::get_by_id(&mut **sp, &run.establishment_id, &run.event_id).await?
    else {
        return Ok(RecipeOutcome::Skipped(RunReason::Stale));
    };
    let payment = order_payments::get(
        &mut **sp,
        &run.establishment_id,
        &order.id,
        &event.aggregate_id,
    )
    .await?;
    if payment.is_none_or(|p| p.state != OrderPaymentState::Confirmed) {
        return Ok(RecipeOutcome::Skipped(RunReason::PaymentNotConfirmed));
    }
    let causation_id = Uuid::parse_str(&run.event_id).ok();
    order_transitions::transition_in(
        sp,
        &run.establishment_id,
        &order.id,
        TransitionOrder {
            expected_state: OrderState::Ready,
            expected_version: order.version,
            action: OrderAction::Complete,
            actor: Actor::System,
            actor_account_id: None,
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id,
            },
        },
        now,
    )
    .await?;
    Ok(RecipeOutcome::Succeeded {
        notify_outbox: true,
    })
}
