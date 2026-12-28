//! Trip creation, stop reordering, and atomic bulk pickup for QR Fleet.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::fleet::deliveries::{assign_in, pickup_in};
use crate::domain::commerce::state_machine::Actor;
use crate::domain::fleet::dispatch::{MAX_TRIP_STOPS, MIN_TRIP_STOPS};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::{fleet_couriers, fleet_deliveries, fleet_trips};
use crate::infrastructure::events::dispatcher::notify_committed;

/// Assigns 2 to 10 pending deliveries to one courier and groups them into an ordered trip.
/// All or nothing: a single stale version or non-pending delivery returns `409`.
pub async fn create_trip(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    stops: &[(String, i64)],
    actor: Actor,
    actor_account_id: &str,
    now: DateTime<Utc>,
) -> AppResult<String> {
    let cid = courier_id.trim();
    if cid.is_empty() {
        return Err(AppError::Validation("fleet.error.courier_required"));
    }
    if !(MIN_TRIP_STOPS..=MAX_TRIP_STOPS).contains(&stops.len()) {
        return Err(AppError::Validation("fleet.error.invalid_trip"));
    }
    let mut seen = HashSet::with_capacity(stops.len());
    for (id, ver) in stops {
        if id.trim().is_empty() || *ver < 1 || !seen.insert(id.as_str()) {
            return Err(AppError::Validation("fleet.error.invalid_trip"));
        }
    }

    let now_iso = now.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let courier = fleet_couriers::get_courier(&mut *tx, establishment_id, cid)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if courier.is_active == 0 {
        return Err(AppError::Validation("fleet.error.courier_inactive"));
    }

    let mut loaded = Vec::with_capacity(stops.len());
    for (delivery_id, expected_version) in stops {
        let delivery = fleet_deliveries::get_delivery_in(&mut tx, establishment_id, delivery_id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
        if delivery.state != "pending" || delivery.version != *expected_version {
            return Err(AppError::Conflict("fleet.error.trip_conflict"));
        }
        loaded.push(delivery);
    }

    let trip_id = Uuid::now_v7().to_string();
    fleet_trips::create_trip_in(
        &mut tx,
        &trip_id,
        establishment_id,
        &courier.id,
        Some(actor_account_id),
        &now_iso,
    )
    .await?;

    for (idx, delivery) in loaded.iter().enumerate() {
        let next_assign_no = assign_in(
            &mut tx,
            establishment_id,
            delivery,
            &courier,
            actor,
            Some(actor_account_id),
            None,
            &now_iso,
        )
        .await?;
        fleet_trips::insert_trip_stop_in(
            &mut tx,
            &trip_id,
            establishment_id,
            &delivery.id,
            next_assign_no,
            (idx + 1) as i64,
        )
        .await?;
    }

    tx.commit().await?;
    notify_committed();
    Ok(trip_id)
}

/// Reorders the currently valid stops of a trip. If `courier_scope` is set, restricts the trip
/// to that courier (`404` otherwise). Uses optimistic `trip.version` (`409` on mismatch).
pub async fn reorder_trip_stops(
    pool: &SqlitePool,
    establishment_id: &str,
    trip_id: &str,
    expected_version: i64,
    ordered_delivery_ids: &[String],
    courier_scope: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let now_iso = now.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let trip = fleet_trips::get_trip_in(&mut tx, establishment_id, trip_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if let Some(cid) = courier_scope
        && trip.courier_id != cid
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    if trip.version != expected_version {
        return Err(AppError::Conflict("fleet.error.trip_conflict"));
    }

    let valid_stops = fleet_trips::list_valid_stops_in(&mut tx, establishment_id, trip_id).await?;
    let has_active = valid_stops.iter().any(|s| {
        !matches!(
            s.delivery_state.as_str(),
            "delivered" | "returned" | "cancelled"
        )
    });
    if !has_active || valid_stops.is_empty() {
        return Err(AppError::Conflict("fleet.error.trip_conflict"));
    }

    let mut by_delivery: HashMap<&str, i64> = HashMap::with_capacity(valid_stops.len());
    for s in &valid_stops {
        by_delivery.insert(&s.delivery_id, s.assignment_no);
    }
    if ordered_delivery_ids.len() != valid_stops.len() {
        return Err(AppError::Conflict("fleet.error.trip_conflict"));
    }
    let mut seen = HashSet::with_capacity(ordered_delivery_ids.len());
    let mut replacement = Vec::with_capacity(ordered_delivery_ids.len());
    for (idx, delivery_id) in ordered_delivery_ids.iter().enumerate() {
        let trimmed = delivery_id.trim();
        let Some(&assignment_no) = by_delivery.get(trimmed) else {
            return Err(AppError::Conflict("fleet.error.trip_conflict"));
        };
        if !seen.insert(trimmed) {
            return Err(AppError::Conflict("fleet.error.trip_conflict"));
        }
        replacement.push((trimmed.to_owned(), assignment_no, (idx + 1) as i64));
    }

    let bumped = fleet_trips::bump_trip_version_in(
        &mut tx,
        establishment_id,
        trip_id,
        expected_version,
        &now_iso,
    )
    .await?;
    if !bumped {
        return Err(AppError::Conflict("fleet.error.trip_conflict"));
    }
    fleet_trips::replace_trip_stops_in(&mut tx, establishment_id, trip_id, &replacement).await?;
    tx.commit().await?;
    Ok(())
}

/// Moves every `assigned` valid stop of the courier's trip to `picked_up` in one transaction.
/// Reuses the client's `idempotency_key` across stops (unique per delivery).
pub async fn pickup_trip(
    pool: &SqlitePool,
    establishment_id: &str,
    trip_id: &str,
    courier_id: &str,
    account_id: &str,
    idempotency_key: &str,
    now: DateTime<Utc>,
) -> AppResult<usize> {
    let idem = Some(idempotency_key.trim()).filter(|s| !s.is_empty());
    let now_iso = now.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let trip = fleet_trips::get_trip_in(&mut tx, establishment_id, trip_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if trip.courier_id != courier_id {
        return Err(AppError::NotFound("error.not_found"));
    }
    let valid_stops = fleet_trips::list_valid_stops_in(&mut tx, establishment_id, trip_id).await?;
    let assigned: Vec<_> = valid_stops
        .iter()
        .filter(|s| s.delivery_state == "assigned")
        .collect();
    if assigned.is_empty() {
        if let Some(key) = idem {
            for s in &valid_stops {
                if fleet_deliveries::transition_exists_for_idem_in(
                    &mut tx,
                    establishment_id,
                    &s.delivery_id,
                    key,
                )
                .await?
                {
                    return Ok(0);
                }
            }
        }
        return Err(AppError::Conflict("fleet.error.trip_conflict"));
    }

    let mut picked = 0usize;
    for stop in assigned {
        let Some(delivery) =
            fleet_deliveries::get_delivery_in(&mut tx, establishment_id, &stop.delivery_id).await?
        else {
            return Err(AppError::Conflict("fleet.error.trip_conflict"));
        };
        if let Some(key) = idem
            && fleet_deliveries::transition_exists_for_idem_in(
                &mut tx,
                establishment_id,
                &delivery.id,
                key,
            )
            .await?
        {
            continue;
        }
        if !pickup_in(
            &mut tx,
            establishment_id,
            &delivery,
            Some(account_id),
            idem,
            &now_iso,
        )
        .await?
        {
            return Err(AppError::Conflict("fleet.error.trip_conflict"));
        }
        picked += 1;
    }
    tx.commit().await?;
    if picked > 0 {
        notify_committed();
    }
    Ok(picked)
}
