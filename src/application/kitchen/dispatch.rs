//! Kitchen dispatch view aggregation and atomic all-or-station hand-off.

use std::collections::{BTreeMap, HashMap};

use chrono::Utc;
use sqlx::SqlitePool;

use super::revisions::KitchenRevisions;
use super::transitions::{DeviceActorRef, ScopedTransitionInput, apply_item_transition_in};
use crate::application::kitchen::revisions::UPCOMING_HORIZON_SECS;
use crate::domain::commerce::state_machine::{Actor, PreparationState};
use crate::domain::delivery::schedule::normalize_slot_utc;
use crate::domain::kitchen::dispatch::{
    DispatchSortKey, can_handoff_all, compare_dispatch_cards, encode_item_versions,
    parse_item_versions,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::kitchen_dispatch::{
    self, DispatchItemRow, DispatchTicketRow,
};
use crate::infrastructure::database::queries::kitchen_order_details::{
    self, KitchenOrderDetails, KitchenOrderItemAddon, KitchenOrderItemHalf,
};
use crate::infrastructure::events::dispatcher::notify_committed;

#[derive(Debug, Clone)]
pub struct DispatchCardItem {
    pub id: String,
    pub order_item_id: Option<String>,
    pub product_id: Option<String>,
    pub item_name: String,
    pub name_en: String,
    pub name_es: String,
    pub variation_name: Option<String>,
    pub variation_name_en: Option<String>,
    pub variation_name_es: Option<String>,
    pub quantity: i64,
    pub notes: String,
    pub state: String,
    pub version: i64,
    pub addons: Vec<KitchenOrderItemAddon>,
    pub halves: Vec<KitchenOrderItemHalf>,
}

#[derive(Debug, Clone)]
pub struct DispatchStationBlock {
    pub ticket_id: String,
    pub station_id: String,
    pub station_name: String,
    pub status: String,
    pub items: Vec<DispatchCardItem>,
    pub can_handoff_station: bool,
    pub ready_items_encoded: String,
}

#[derive(Debug, Clone)]
pub struct DispatchCard {
    pub card_id: String,
    pub is_order: bool,
    pub target_id: String,
    pub label: String,
    pub table_label: String,
    pub order_note: String,
    pub channel: Option<String>,
    pub promised_at: Option<String>,
    pub release_at: Option<String>,
    pub scheduled_for: Option<String>,
    pub created_at: String,
    pub all_ready: bool,
    pub all_items_encoded: String,
    pub stations: Vec<DispatchStationBlock>,
}

pub enum HandoffScope {
    Order,
    Ticket,
}

impl HandoffScope {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "order" => Some(Self::Order),
            "station" | "ticket" => Some(Self::Ticket),
            _ => None,
        }
    }
}

pub async fn load_dispatch_cards(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<DispatchCard>> {
    let tickets = kitchen_dispatch::list_dispatch_tickets(pool, establishment_id).await?;
    build_cards_from_tickets(pool, establishment_id, tickets, true).await
}

pub async fn load_upcoming_dispatch_cards(
    pool: &SqlitePool,
    establishment_id: &str,
    now: chrono::DateTime<Utc>,
) -> AppResult<Vec<DispatchCard>> {
    let now_iso = normalize_slot_utc(now);
    let horizon_iso = normalize_slot_utc(now + chrono::Duration::seconds(UPCOMING_HORIZON_SECS));
    let tickets = kitchen_dispatch::list_upcoming_dispatch_tickets(
        pool,
        establishment_id,
        &now_iso,
        &horizon_iso,
    )
    .await?;
    build_cards_from_tickets(pool, establishment_id, tickets, false).await
}

async fn build_cards_from_tickets(
    pool: &SqlitePool,
    establishment_id: &str,
    tickets: Vec<DispatchTicketRow>,
    sort_for_active: bool,
) -> AppResult<Vec<DispatchCard>> {
    if tickets.is_empty() {
        return Ok(Vec::new());
    }
    let ticket_ids: Vec<String> = tickets.iter().map(|t| t.id.clone()).collect();
    let items = kitchen_dispatch::list_dispatch_items(pool, establishment_id, &ticket_ids).await?;
    let order_ids: Vec<String> = tickets.iter().filter_map(|t| t.order_id.clone()).collect();
    let order_item_ids: Vec<String> = items
        .iter()
        .filter_map(|i| i.order_item_id.clone())
        .collect();
    let details =
        kitchen_order_details::load_for_board(pool, establishment_id, &order_ids, &order_item_ids)
            .await?;
    let mut items_by_ticket: HashMap<String, Vec<DispatchItemRow>> = HashMap::new();
    for item in items {
        items_by_ticket
            .entry(item.ticket_id.clone())
            .or_default()
            .push(item);
    }

    let mut order_groups: BTreeMap<String, Vec<DispatchTicketRow>> = BTreeMap::new();
    let mut manual_tickets: Vec<DispatchTicketRow> = Vec::new();
    for ticket in tickets {
        if let Some(order_id) = &ticket.order_id {
            order_groups
                .entry(order_id.clone())
                .or_default()
                .push(ticket);
        } else {
            manual_tickets.push(ticket);
        }
    }

    let mut cards = Vec::new();
    for (order_id, group) in order_groups {
        cards.push(build_card(
            order_id.clone(),
            true,
            order_id,
            group,
            &mut items_by_ticket,
            &details,
        ));
    }
    for ticket in manual_tickets {
        let tid = ticket.id.clone();
        cards.push(build_card(
            format!("manual:{tid}"),
            false,
            tid,
            vec![ticket],
            &mut items_by_ticket,
            &details,
        ));
    }

    if sort_for_active {
        cards.sort_by(|a, b| {
            let ka = DispatchSortKey {
                all_ready: a.all_ready,
                promised_at: a.promised_at.as_deref(),
                created_at: a.release_at.as_deref().unwrap_or(&a.created_at),
                card_id: &a.card_id,
            };
            let kb = DispatchSortKey {
                all_ready: b.all_ready,
                promised_at: b.promised_at.as_deref(),
                created_at: b.release_at.as_deref().unwrap_or(&b.created_at),
                card_id: &b.card_id,
            };
            compare_dispatch_cards(&ka, &kb)
        });
    } else {
        cards.sort_by(|a, b| {
            a.release_at
                .cmp(&b.release_at)
                .then(a.card_id.cmp(&b.card_id))
        });
    }
    Ok(cards)
}

fn build_card(
    card_id: String,
    is_order: bool,
    target_id: String,
    group: Vec<DispatchTicketRow>,
    items_by_ticket: &mut HashMap<String, Vec<DispatchItemRow>>,
    details: &KitchenOrderDetails,
) -> DispatchCard {
    let first = &group[0];
    let order_ctx = first
        .order_id
        .as_deref()
        .and_then(|oid| details.orders.get(oid));
    let label = if let Some(number) = first.order_number {
        format!("#{number}")
    } else if !first.label.is_empty() {
        first.label.clone()
    } else {
        "—".into()
    };
    let table_label = order_ctx
        .map(kitchen_order_details::KitchenOrderContext::table_and_tab_label)
        .unwrap_or_default();
    let order_note = if is_order {
        order_ctx
            .map(|ctx| ctx.order_note.clone())
            .unwrap_or_default()
    } else {
        first.notes.clone()
    };
    let channel = if is_order {
        order_ctx
            .map(|ctx| ctx.channel.clone())
            .or_else(|| first.order_channel.clone())
    } else {
        None
    };
    let promised_at = group.iter().filter_map(|t| t.promised_at.clone()).min();
    let release_at = group.iter().filter_map(|t| t.release_at.clone()).min();
    let scheduled_for = group.iter().filter_map(|t| t.scheduled_for.clone()).min();
    let created_at = group
        .iter()
        .map(|t| t.created_at.clone())
        .min()
        .unwrap_or_default();

    let mut all_states = Vec::new();
    let mut all_ready_pairs: Vec<(String, i64)> = Vec::new();
    let mut stations = Vec::new();

    for ticket in group {
        let raw_items = items_by_ticket.remove(&ticket.id).unwrap_or_default();
        let mut station_ready_pairs = Vec::new();
        let mut items = Vec::with_capacity(raw_items.len());
        for item in raw_items {
            if let Ok(state) = item.state.parse::<PreparationState>() {
                all_states.push(state);
                if state == PreparationState::Ready {
                    station_ready_pairs.push((item.id.clone(), item.version));
                    all_ready_pairs.push((item.id.clone(), item.version));
                }
            }
            let detail = item
                .order_item_id
                .as_deref()
                .and_then(|oid| details.items.get(oid));
            let (
                item_name,
                name_en,
                name_es,
                variation_name,
                variation_name_en,
                variation_name_es,
                notes,
                addons,
                halves,
            ) = match detail {
                Some(d) => (
                    d.name.clone(),
                    d.name_en.clone(),
                    d.name_es.clone(),
                    d.variation_name.clone(),
                    d.variation_name_en.clone(),
                    d.variation_name_es.clone(),
                    d.note.clone(),
                    d.addons.clone(),
                    d.halves.clone(),
                ),
                None => (
                    item.item_name,
                    String::new(),
                    String::new(),
                    None,
                    None,
                    None,
                    item.notes,
                    Vec::new(),
                    Vec::new(),
                ),
            };
            items.push(DispatchCardItem {
                id: item.id,
                order_item_id: item.order_item_id,
                product_id: item.product_id,
                item_name,
                name_en,
                name_es,
                variation_name,
                variation_name_en,
                variation_name_es,
                quantity: item.quantity,
                notes,
                state: item.state,
                version: item.version,
                addons,
                halves,
            });
        }
        let ready_items_encoded =
            encode_item_versions(station_ready_pairs.iter().map(|(id, v)| (id.as_str(), *v)));
        stations.push(DispatchStationBlock {
            ticket_id: ticket.id,
            station_id: ticket.station_id,
            station_name: ticket.station_name,
            status: ticket.status,
            items,
            can_handoff_station: !station_ready_pairs.is_empty(),
            ready_items_encoded,
        });
    }

    let all_ready = can_handoff_all(&all_states);
    let all_items_encoded = if all_ready {
        encode_item_versions(all_ready_pairs.iter().map(|(id, v)| (id.as_str(), *v)))
    } else {
        String::new()
    };

    DispatchCard {
        card_id,
        is_order,
        target_id,
        label,
        table_label,
        order_note,
        channel,
        promised_at,
        release_at,
        scheduled_for,
        created_at,
        all_ready,
        all_items_encoded,
        stations,
    }
}

pub struct HandoffInput<'a> {
    pub establishment_id: &'a str,
    pub scope: HandoffScope,
    pub target_id: &'a str,
    pub encoded_items: &'a str,
    pub actor: Actor,
    pub actor_account_id: Option<&'a str>,
    pub device: Option<DeviceActorRef<'a>>,
}

/// Hands off all ready items of an order or a single station ticket in one transaction,
/// enforcing exact versions and refusing partial state drift with `409`.
/// Never changes Commerce Core `orders.state`.
pub async fn handoff_items(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    input: HandoffInput<'_>,
) -> AppResult<usize> {
    let submitted = parse_item_versions(input.encoded_items).map_err(AppError::Conflict)?;
    let now_iso = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;

    let expected_rows = match input.scope {
        HandoffScope::Order => {
            let rows = kitchen_dispatch::list_order_item_states_in(
                &mut tx,
                input.establishment_id,
                input.target_id,
            )
            .await?;
            if rows.is_empty() {
                return Err(AppError::NotFound("error.not_found"));
            }
            let states: Vec<PreparationState> = rows
                .iter()
                .map(|r| {
                    r.state
                        .parse::<PreparationState>()
                        .map_err(|_| AppError::Internal("invalid stored kitchen item state".into()))
                })
                .collect::<AppResult<_>>()?;
            if !can_handoff_all(&states) {
                return Err(AppError::Conflict("kitchen.error.state_conflict"));
            }
            rows
        }
        HandoffScope::Ticket => {
            let rows = kitchen_dispatch::list_ticket_item_states_in(
                &mut tx,
                input.establishment_id,
                input.target_id,
            )
            .await?;
            if rows.is_empty() {
                return Err(AppError::NotFound("error.not_found"));
            }
            rows
        }
    };

    let current_ready: HashMap<&str, i64> = expected_rows
        .iter()
        .filter(|r| r.state == PreparationState::Ready.as_str())
        .map(|r| (r.item_id.as_str(), r.version))
        .collect();

    if matches!(input.scope, HandoffScope::Order) && current_ready.len() != submitted.len() {
        return Err(AppError::Conflict("kitchen.error.state_conflict"));
    }

    for (item_id, expected_version) in &submitted {
        match current_ready.get(item_id.as_str()) {
            Some(actual_ver) if actual_ver == expected_version => {}
            _ => return Err(AppError::Conflict("kitchen.error.state_conflict")),
        }
    }

    let mut bumped: Vec<(String, i64)> = Vec::new();
    for (item_id, expected_version) in &submitted {
        let (station_id, rev) = apply_item_transition_in(
            &mut tx,
            ScopedTransitionInput {
                establishment_id: input.establishment_id,
                required_station_id: None,
                item_id,
                to_state: PreparationState::HandedOff,
                expected_version: *expected_version,
                actor: input.actor,
                actor_account_id: input.actor_account_id,
                device: input.device,
            },
            &now_iso,
        )
        .await?;
        bumped.push((station_id, rev));
    }

    tx.commit().await?;
    for (station_id, rev) in bumped {
        revisions.set(input.establishment_id, &station_id, rev);
    }
    notify_committed();
    Ok(submitted.len())
}
