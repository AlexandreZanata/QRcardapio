//! Kitchen ticket lifecycle, manual creation, item transitions, delay alerts,
//! and transactional outbox consumers linking Commerce Core orders with Kitchen stations.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::revisions::KitchenRevisions;
use crate::domain::commerce::order::{OrderAction, TransitionOrder};
use crate::domain::commerce::state_machine::{
    Actor, Machine, OrderState, PreparationState, can_transition,
};
use crate::domain::commercial::{GrantPolicy, catalog};
use crate::domain::delivery::schedule::{
    clamped_ticket_release_at, normalize_slot_utc, scheduled_lead_minutes, truncate_to_minute,
};
use crate::domain::delivery::storefront::DEFAULT_PREP_MINUTES;
use crate::domain::entitlements::{Capability, GrantKind, OperationalStatus};
use crate::domain::events::{EventType, NewEvent};
use crate::domain::kitchen::{
    DelayKind, TicketSource, derive_ticket_status, evaluate_delay, resolve_station,
    validate_manual_ticket,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::{
    delivery_orders, delivery_schedule, domain_events, entitlements as entitlement_queries,
    kitchen_stations, kitchen_tickets, orders,
};
use crate::infrastructure::events::dispatcher::notify_committed;

pub struct ManualTicketInput<'a> {
    pub establishment_id: &'a str,
    pub station_id: &'a str,
    pub label: &'a str,
    pub notes: &'a str,
    pub item_name: &'a str,
    pub quantity: i64,
    pub item_notes: &'a str,
    pub priority: i64,
}

/// Creates a standalone manual production ticket (works with QR Core only).
pub async fn create_manual_ticket(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    input: ManualTicketInput<'_>,
) -> AppResult<String> {
    let (label, notes, item_name, quantity, item_notes) = validate_manual_ticket(
        input.label,
        input.notes,
        input.item_name,
        input.quantity,
        input.item_notes,
    )
    .map_err(AppError::Validation)?;
    if !(0..=10).contains(&input.priority) {
        return Err(AppError::Validation("kitchen.error.invalid_ticket"));
    }
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let station = kitchen_stations::get_station(&mut *tx, input.establishment_id, input.station_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if station.is_active == 0 {
        return Err(AppError::Conflict("kitchen.error.station_inactive"));
    }
    let ticket_id = kitchen_tickets::insert_ticket_with_items_in(
        &mut tx,
        kitchen_tickets::NewTicket {
            establishment_id: input.establishment_id,
            station_id: &station.id,
            order_id: None,
            order_number: None,
            source: TicketSource::Manual.as_str(),
            label,
            notes,
            priority: input.priority,
            promised_at: None,
            created_at: &now_iso,
        },
        &[kitchen_tickets::NewTicketItem {
            order_item_id: None,
            product_id: None,
            item_name,
            quantity,
            notes: item_notes,
        }],
    )
    .await?
    .ok_or(AppError::Internal(
        "manual ticket insert returned empty".into(),
    ))?;
    append_created_event(
        &mut tx,
        input.establishment_id,
        &ticket_id,
        None,
        &station.id,
        None,
    )
    .await?;
    let rev =
        kitchen_stations::bump_station_revision_in(&mut tx, input.establishment_id, &station.id)
            .await?;
    tx.commit().await?;
    revisions.set(input.establishment_id, &station.id, rev);
    notify_committed();
    Ok(ticket_id)
}

pub struct TransitionItemInput<'a> {
    pub establishment_id: &'a str,
    pub item_id: &'a str,
    pub to_state: PreparationState,
    pub expected_version: i64,
    pub actor: Actor,
    pub actor_account_id: Option<&'a str>,
}

/// Advances a ticket item using the `preparation` state machine, recomputes ticket status,
/// resolves delay alerts on ready/terminal states, and emits ticket-level events once.
pub async fn transition_item(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    input: TransitionItemInput<'_>,
) -> AppResult<String> {
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let ctx = kitchen_tickets::get_item_context_in(&mut tx, input.establishment_id, input.item_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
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
        &mut tx,
        kitchen_tickets::ItemStateUpdate {
            establishment_id: input.establishment_id,
            item_id: &ctx.id,
            expected_version: input.expected_version,
            from_state,
            to_state: input.to_state,
            actor_role: input.actor.as_str(),
            actor_account_id: input.actor_account_id,
            now_iso: &now_iso,
        },
    )
    .await?;
    if !updated {
        return Err(AppError::Conflict("kitchen.error.state_conflict"));
    }
    sync_ticket_after_item_change(
        &mut tx,
        input.establishment_id,
        &ctx.ticket_id,
        ctx.order_id.as_deref(),
        &ctx.ticket_status,
        &now_iso,
        None,
    )
    .await?;
    let rev = kitchen_stations::bump_station_revision_in(
        &mut tx,
        input.establishment_id,
        &ctx.station_id,
    )
    .await?;
    tx.commit().await?;
    revisions.set(input.establishment_id, &ctx.station_id, rev);
    notify_committed();
    Ok(ctx.station_id)
}

async fn sync_ticket_after_item_change(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
    order_id: Option<&str>,
    previous_status_raw: &str,
    now_iso: &str,
    causation_id: Option<String>,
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
            causation_id: causation_id.clone(),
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
            causation_id,
            payload: json!({ "ticket_id": ticket_id, "order_id": order_id }),
            dedupe_key: Some(format!("kitchen_ticket:{ticket_id}:ready")),
        };
        domain_events::append(tx, &event).await?;
    }
    Ok(derived)
}

async fn append_created_event(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
    order_id: Option<&str>,
    station_id: &str,
    causation_id: Option<String>,
) -> AppResult<()> {
    let event = NewEvent {
        event_type: EventType::KitchenTicketCreated,
        establishment_id: establishment_id.to_owned(),
        aggregate_id: ticket_id.to_owned(),
        correlation_id: order_id.map(str::to_owned),
        causation_id,
        payload: json!({
            "ticket_id": ticket_id,
            "order_id": order_id,
            "station_id": station_id,
        }),
        dedupe_key: Some(format!("kitchen_ticket:{ticket_id}:created")),
    };
    domain_events::append(tx, &event).await?;
    Ok(())
}

pub async fn acknowledge_alert(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    establishment_id: &str,
    alert_id: &str,
    account_id: &str,
) -> AppResult<String> {
    super::transitions::acknowledge_alert_for_member(
        pool,
        revisions,
        establishment_id,
        alert_id,
        account_id,
    )
    .await
}

/// Evaluates delay thresholds for active tickets on a station and inserts missing alerts once.
pub async fn sync_delay_alerts(
    pool: &SqlitePool,
    establishment_id: &str,
    tickets: &[kitchen_tickets::KitchenTicketRow],
    warn_minutes: i64,
    critical_minutes: i64,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let now_iso = now.to_rfc3339();
    for ticket in tickets {
        let Ok(status) = ticket.status.parse::<PreparationState>() else {
            continue;
        };
        let timer_start_iso = ticket.release_at.as_deref().unwrap_or(&ticket.created_at);
        let Ok(timer_start) = DateTime::parse_from_rfc3339(timer_start_iso) else {
            continue;
        };
        if let Some(kind) = evaluate_delay(
            status,
            timer_start.with_timezone(&Utc),
            now,
            warn_minutes,
            critical_minutes,
        ) {
            kitchen_tickets::ensure_delay_alert(pool, establishment_id, &ticket.id, kind, &now_iso)
                .await?;
            if kind == DelayKind::Critical {
                kitchen_tickets::ensure_delay_alert(
                    pool,
                    establishment_id,
                    &ticket.id,
                    DelayKind::Warn,
                    &now_iso,
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// Checks if the establishment holds `kitchen.ticket.create` at `occurred_at` and is operationally active.
async fn system_can_create_ticket_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    occurred_at: DateTime<Utc>,
) -> AppResult<bool> {
    let policy = catalog()
        .capability_lifecycle(Capability::KitchenTicketCreate)
        .grants();
    if policy == GrantPolicy::Never {
        return Ok(false);
    }
    let op_raw = entitlement_queries::operational_status(&mut **tx, establishment_id).await?;
    if OperationalStatus::parse(&op_raw).unwrap_or(OperationalStatus::Active)
        != OperationalStatus::Active
    {
        return Ok(false);
    }
    let date = occurred_at.date_naive();
    let rows = entitlement_queries::coverage_rows(&mut **tx, None, establishment_id).await?;
    let mut entitled = false;
    for row in rows {
        if date < row.starts_on || date > row.ends_on {
            continue;
        }
        match (row.source.as_str(), row.capability.as_deref()) {
            ("contract", Some(cap)) if cap == Capability::KitchenTicketCreate.as_str() => {
                entitled = true;
                break;
            }
            ("grant", _) => {
                if let Some(kind) = row.grant_kind.as_deref().and_then(GrantKind::parse) {
                    let allowed = match policy {
                        GrantPolicy::Always => true,
                        GrantPolicy::ExplicitGrantOnly => kind == GrantKind::InternalPreview,
                        GrantPolicy::Never => false,
                    };
                    if allowed
                        && catalog()
                            .offer_capabilities(&row.offer_code)
                            .contains(&Capability::KitchenTicketCreate)
                    {
                        entitled = true;
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(entitled)
}

/// Outbox consumer: creates idempotent routed kitchen tickets when an order is accepted.
pub async fn handle_order_accepted(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let occurred_at = DateTime::parse_from_rfc3339(&event.occurred_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    if !system_can_create_ticket_in(tx, &event.establishment_id, occurred_at).await? {
        return Ok(());
    }
    let (rules, default_station) =
        kitchen_stations::load_domain_routing_rules_in(tx, &event.establishment_id).await?;
    if default_station.is_none() && rules.is_empty() {
        return Ok(());
    }
    let Some((info, items)) =
        kitchen_stations::accepted_order_items_in(tx, &event.establishment_id, &event.aggregate_id)
            .await?
    else {
        return Ok(());
    };
    let mut grouped: BTreeMap<String, Vec<kitchen_tickets::NewTicketItem<'_>>> = BTreeMap::new();
    for item in &items {
        let Some(station_id) = resolve_station(
            Some(item.product_id.as_str()),
            item.category_id.as_deref(),
            &rules,
            default_station.as_deref(),
        ) else {
            continue;
        };
        grouped
            .entry(station_id.to_owned())
            .or_default()
            .push(kitchen_tickets::NewTicketItem {
                order_item_id: Some(item.id.as_str()),
                product_id: Some(item.product_id.as_str()),
                item_name: item.name.as_str(),
                quantity: item.quantity.clamp(1, 99),
                notes: "",
            });
    }
    let now = Utc::now();
    let scheduled_for =
        delivery_schedule::get_for_order(&mut **tx, &event.establishment_id, &event.aggregate_id)
            .await?;
    let release_at_utc = if let Some(sched) = scheduled_for {
        let is_delivery = info.fulfillment == "delivery";
        let (default_prep, zone_eta) = delivery_orders::acceptance_estimates(
            &mut **tx,
            &event.establishment_id,
            &event.aggregate_id,
            is_delivery,
        )
        .await?;
        let prep = default_prep
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_PREP_MINUTES);
        let lead = scheduled_lead_minutes(prep, is_delivery, Some(zone_eta));
        Some(normalize_slot_utc(clamped_ticket_release_at(
            sched, lead, now,
        )))
    } else {
        None
    };
    let now_iso = now.to_rfc3339();
    for (station_id, station_items) in grouped {
        let inserted = kitchen_tickets::insert_ticket_with_items_in(
            tx,
            kitchen_tickets::NewTicket {
                establishment_id: &event.establishment_id,
                station_id: &station_id,
                order_id: Some(&event.aggregate_id),
                order_number: Some(info.order_number),
                source: TicketSource::Order.as_str(),
                label: &format!("#{}", info.order_number),
                notes: "",
                priority: 0,
                promised_at: info.promised_at.as_deref(),
                created_at: &now_iso,
            },
            &station_items,
        )
        .await?;
        if let Some(ticket_id) = inserted {
            if let Some(release_at) = &release_at_utc {
                kitchen_tickets::insert_ticket_release_in(
                    tx,
                    &event.establishment_id,
                    &ticket_id,
                    release_at,
                )
                .await?;
            }
            append_created_event(
                tx,
                &event.establishment_id,
                &ticket_id,
                Some(&event.aggregate_id),
                &station_id,
                Some(event.event_id.clone()),
            )
            .await?;
            kitchen_stations::bump_station_revision_in(tx, &event.establishment_id, &station_id)
                .await?;
        }
    }
    Ok(())
}

/// Outbox consumer: brings any future scheduled release forward when an order moves
/// to `preparing` or `ready` before its release time, so it appears on kitchen boards at once.
pub async fn handle_order_started_early(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let target_iso = normalize_slot_utc(truncate_to_minute(Utc::now()));
    let affected: BTreeSet<String> = kitchen_tickets::advance_future_releases_for_order_in(
        tx,
        &event.establishment_id,
        &event.aggregate_id,
        &target_iso,
    )
    .await?
    .into_iter()
    .collect();
    for station_id in affected {
        kitchen_stations::bump_station_revision_in(tx, &event.establishment_id, &station_id)
            .await?;
    }
    Ok(())
}

/// Outbox consumer: cancels `queued`, `in_progress`, and `ready` items of a cancelled order.
/// Already `handed_off` or `cancelled` items are left untouched.
pub async fn handle_order_cancelled(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let tickets = kitchen_tickets::list_tickets_for_order_in(
        tx,
        &event.establishment_id,
        &event.aggregate_id,
    )
    .await?;
    let now_iso = Utc::now().to_rfc3339();
    for (ticket_id, station_id, ticket_status) in tickets {
        let items = kitchen_tickets::list_cancellable_items_for_ticket_in(
            tx,
            &event.establishment_id,
            &ticket_id,
        )
        .await?;
        if items.is_empty() {
            continue;
        }
        for (item_id, state_raw, version) in items {
            let Ok(from_state) = state_raw.parse::<PreparationState>() else {
                continue;
            };
            kitchen_tickets::update_item_state_in(
                tx,
                kitchen_tickets::ItemStateUpdate {
                    establishment_id: &event.establishment_id,
                    item_id: &item_id,
                    expected_version: version,
                    from_state,
                    to_state: PreparationState::Cancelled,
                    actor_role: Actor::System.as_str(),
                    actor_account_id: None,
                    now_iso: &now_iso,
                },
            )
            .await?;
        }
        sync_ticket_after_item_change(
            tx,
            &event.establishment_id,
            &ticket_id,
            Some(&event.aggregate_id),
            &ticket_status,
            &now_iso,
            Some(event.event_id.clone()),
        )
        .await?;
        kitchen_stations::bump_station_revision_in(tx, &event.establishment_id, &station_id)
            .await?;
    }
    Ok(())
}

/// Commerce Core outbox consumer: moves `accepted -> preparing` on `KitchenTicketStarted`.
pub async fn handle_kitchen_ticket_started(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let payload: serde_json::Value = serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal("invalid KitchenTicketStarted payload".into()))?;
    let Some(order_id) = payload.get("order_id").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    let Some(order) = orders::get(&mut **tx, &event.establishment_id, order_id).await? else {
        return Ok(());
    };
    if order.state != OrderState::Accepted {
        return Ok(());
    }
    let _ = crate::application::commerce::order_transitions::transition_in(
        tx,
        &event.establishment_id,
        order_id,
        TransitionOrder {
            expected_state: OrderState::Accepted,
            expected_version: order.version,
            action: OrderAction::Prepare,
            actor: Actor::System,
            actor_account_id: None,
            event_context: Default::default(),
        },
        Utc::now(),
    )
    .await?;
    Ok(())
}

/// Commerce Core outbox consumer: moves `preparing -> ready` when every non-cancelled ticket is ready.
pub async fn handle_kitchen_ticket_ready(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let payload: serde_json::Value = serde_json::from_str(&event.payload)
        .map_err(|_| AppError::Internal("invalid KitchenTicketReady payload".into()))?;
    let Some(order_id) = payload.get("order_id").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    if !kitchen_tickets::all_order_tickets_ready_in(tx, &event.establishment_id, order_id).await? {
        return Ok(());
    }
    let Some(order) = orders::get(&mut **tx, &event.establishment_id, order_id).await? else {
        return Ok(());
    };
    if order.state != OrderState::Preparing {
        return Ok(());
    }
    let _ = crate::application::commerce::order_transitions::transition_in(
        tx,
        &event.establishment_id,
        order_id,
        TransitionOrder {
            expected_state: OrderState::Preparing,
            expected_version: order.version,
            action: OrderAction::MarkReady,
            actor: Actor::System,
            actor_account_id: None,
            event_context: Default::default(),
        },
        Utc::now(),
    )
    .await?;
    Ok(())
}
