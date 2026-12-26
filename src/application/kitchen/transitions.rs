//! Shared transactional kitchen item transitions with optional paired-device attribution
//! and scoped station alert acknowledgment.

use chrono::Utc;
use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::revisions::KitchenRevisions;
use crate::domain::commerce::state_machine::{Actor, Machine, PreparationState, can_transition};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::kitchen::derive_ticket_status;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::{
    domain_events, kitchen_devices, kitchen_dispatch, kitchen_stations, kitchen_tickets,
};
use crate::infrastructure::events::dispatcher::notify_committed;

#[derive(Debug, Clone, Copy)]
pub struct DeviceActorRef<'a> {
    pub id: &'a str,
    pub name: &'a str,
}

pub struct ScopedTransitionInput<'a> {
    pub establishment_id: &'a str,
    pub required_station_id: Option<&'a str>,
    pub item_id: &'a str,
    pub to_state: PreparationState,
    pub expected_version: i64,
    pub actor: Actor,
    pub actor_account_id: Option<&'a str>,
    pub device: Option<DeviceActorRef<'a>>,
}

/// Applies one preparation transition inside an existing `BEGIN IMMEDIATE` transaction,
/// optionally restricting the item to one station and recording the paired screen snapshot.
/// Returns `(station_id, new_station_revision)`.
pub(crate) async fn apply_item_transition_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: ScopedTransitionInput<'_>,
    now_iso: &str,
) -> AppResult<(String, i64)> {
    let ctx = kitchen_tickets::get_item_context_in(tx, input.establishment_id, input.item_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if let Some(required) = input.required_station_id
        && ctx.station_id != required
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    let from_state: PreparationState = ctx
        .state
        .parse()
        .map_err(|_| AppError::Internal("invalid stored kitchen item state".into()))?;
    if ctx.version != input.expected_version {
        return Err(AppError::Conflict("kitchen.error.state_conflict"));
    }
    if !can_transition(
        Machine::Preparation,
        from_state.into(),
        input.to_state.into(),
        input.actor,
    ) {
        return Err(AppError::Conflict("kitchen.error.state_conflict"));
    }
    let updated = kitchen_tickets::update_item_state_in(
        tx,
        kitchen_tickets::ItemStateUpdate {
            establishment_id: input.establishment_id,
            item_id: &ctx.id,
            expected_version: input.expected_version,
            from_state,
            to_state: input.to_state,
            actor_role: input.actor.as_str(),
            actor_account_id: input.actor_account_id,
            now_iso,
        },
    )
    .await?;
    if !updated {
        return Err(AppError::Conflict("kitchen.error.state_conflict"));
    }
    if let Some(device) = input.device {
        let transition_id =
            kitchen_devices::latest_transition_id_for_item_in(tx, input.establishment_id, &ctx.id)
                .await?
                .ok_or_else(|| AppError::Internal("missing kitchen transition row".into()))?;
        kitchen_devices::insert_transition_device_in(
            tx,
            &transition_id,
            input.establishment_id,
            device.id,
            device.name,
            now_iso,
        )
        .await?;
    }
    sync_ticket_status_in(
        tx,
        input.establishment_id,
        &ctx.ticket_id,
        ctx.order_id.as_deref(),
        &ctx.ticket_status,
        now_iso,
    )
    .await?;
    let rev =
        kitchen_stations::bump_station_revision_in(tx, input.establishment_id, &ctx.station_id)
            .await?;
    Ok((ctx.station_id, rev))
}

async fn sync_ticket_status_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
    order_id: Option<&str>,
    previous_status_raw: &str,
    now_iso: &str,
) -> AppResult<PreparationState> {
    let states = kitchen_tickets::ticket_item_states_in(tx, establishment_id, ticket_id).await?;
    let derived = derive_ticket_status(&states);
    let previous = previous_status_raw.parse::<PreparationState>().ok();
    if previous != Some(derived) {
        kitchen_tickets::update_ticket_status_in(tx, establishment_id, ticket_id, derived, now_iso)
            .await?;
    }
    if matches!(
        derived,
        PreparationState::Ready | PreparationState::HandedOff | PreparationState::Cancelled
    ) {
        kitchen_tickets::resolve_alerts_in(tx, establishment_id, ticket_id, now_iso).await?;
    }
    if derived == PreparationState::InProgress {
        let event = NewEvent {
            event_type: EventType::KitchenTicketStarted,
            establishment_id: establishment_id.to_owned(),
            aggregate_id: ticket_id.to_owned(),
            correlation_id: order_id.map(str::to_owned),
            causation_id: None,
            payload: json!({ "ticket_id": ticket_id, "order_id": order_id }),
            dedupe_key: Some(format!("kitchen_ticket:{ticket_id}:started")),
        };
        domain_events::append(tx, &event).await?;
    }
    if derived == PreparationState::Ready {
        let event = NewEvent {
            event_type: EventType::KitchenTicketReady,
            establishment_id: establishment_id.to_owned(),
            aggregate_id: ticket_id.to_owned(),
            correlation_id: order_id.map(str::to_owned),
            causation_id: None,
            payload: json!({ "ticket_id": ticket_id, "order_id": order_id }),
            dedupe_key: Some(format!("kitchen_ticket:{ticket_id}:ready")),
        };
        domain_events::append(tx, &event).await?;
    }
    Ok(derived)
}

pub struct DeviceTransitionInput<'a> {
    pub establishment_id: &'a str,
    pub required_station_id: &'a str,
    pub item_id: &'a str,
    pub to_state: PreparationState,
    pub expected_version: i64,
    pub device: DeviceActorRef<'a>,
}

pub async fn transition_item_with_device(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    input: DeviceTransitionInput<'_>,
) -> AppResult<String> {
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let (station_id, rev) = apply_item_transition_in(
        &mut tx,
        ScopedTransitionInput {
            establishment_id: input.establishment_id,
            required_station_id: Some(input.required_station_id),
            item_id: input.item_id,
            to_state: input.to_state,
            expected_version: input.expected_version,
            actor: Actor::KitchenOperator,
            actor_account_id: None,
            device: Some(input.device),
        },
        &now_iso,
    )
    .await?;
    tx.commit().await?;
    revisions.set(input.establishment_id, &station_id, rev);
    notify_committed();
    Ok(station_id)
}

pub async fn acknowledge_alert_for_station(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    establishment_id: &str,
    station_id: &str,
    alert_id: &str,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let ok = kitchen_dispatch::acknowledge_alert_for_station_in(
        &mut tx,
        establishment_id,
        station_id,
        alert_id,
        &now_iso,
    )
    .await?;
    if !ok {
        return Err(AppError::NotFound("error.not_found"));
    }
    let rev =
        kitchen_stations::bump_station_revision_in(&mut tx, establishment_id, station_id).await?;
    tx.commit().await?;
    revisions.set(establishment_id, station_id, rev);
    Ok(())
}

pub async fn acknowledge_alert_for_member(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    establishment_id: &str,
    alert_id: &str,
    account_id: &str,
) -> AppResult<String> {
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let station_id = kitchen_dispatch::acknowledge_alert_in(
        &mut tx,
        establishment_id,
        alert_id,
        account_id,
        &now_iso,
    )
    .await?
    .ok_or(AppError::NotFound("error.not_found"))?;
    let rev =
        kitchen_stations::bump_station_revision_in(&mut tx, establishment_id, &station_id).await?;
    tx.commit().await?;
    revisions.set(establishment_id, &station_id, rev);
    Ok(station_id)
}
