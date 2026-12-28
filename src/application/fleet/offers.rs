//! Automatic sequential delivery offers, fair courier selection, timeout sweep,
//! and courier accept/decline actions.

use chrono::{DateTime, Utc};
use sqlx::{Acquire, Sqlite, SqlitePool, Transaction};

use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::application::fleet::deliveries::assign_in;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::{Actor, OrderState};
use crate::domain::commercial::catalog;
use crate::domain::entitlements::{Capability, OperationalStatus};
use crate::domain::fleet::dispatch::{
    MAX_OFFER_DELIVERY_AGE_SECS, MAX_TRIP_STOPS, parse_timestamp_utc,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::fleet_offers::{
    self, CourierOfferListRow, EligibleCourierRow,
};
use crate::infrastructure::database::queries::{
    entitlements as entitlement_queries, fleet_couriers, fleet_deliveries, fleet_dispatch,
    fleet_trips, orders,
};
use crate::infrastructure::database::{begin_immediate, commerce_writes};
use crate::infrastructure::events::dispatcher::notify_committed;

const BATCH_SIZE: i64 = 32;

/// Orders eligible couriers by fewest assigned deliveries, oldest last assignment
/// (never-assigned first), then courier id. Timestamps are parsed so `Z` and `+00:00` compare accurately.
pub fn pick_fairest_courier(mut couriers: Vec<EligibleCourierRow>) -> Option<String> {
    if couriers.is_empty() {
        return None;
    }
    couriers.sort_by(|a, b| {
        let a_ts = a.last_assigned_at.as_deref().and_then(parse_timestamp_utc);
        let b_ts = b.last_assigned_at.as_deref().and_then(parse_timestamp_utc);
        a.assigned_count
            .cmp(&b.assigned_count)
            .then_with(|| a_ts.cmp(&b_ts))
            .then_with(|| a.id.cmp(&b.id))
    });
    Some(couriers.remove(0).id)
}

/// Checks `created_at >= auto_assign_since` and age limit (`<= 6 h`) using parsed UTC instants.
pub fn is_delivery_eligible_for_auto_assign(
    created_at_raw: &str,
    auto_assign_since_raw: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    let Some(since_raw) = auto_assign_since_raw else {
        return false;
    };
    let (Some(created_at), Some(since)) = (
        parse_timestamp_utc(created_at_raw),
        parse_timestamp_utc(since_raw),
    ) else {
        return false;
    };
    if created_at < since {
        return false;
    }
    let age_secs = now.signed_duration_since(created_at).num_seconds();
    age_secs <= MAX_OFFER_DELIVERY_AGE_SECS
}

async fn establishment_can_auto_assign<'e>(
    executor: impl sqlx::SqliteExecutor<'e> + Copy,
    enforcement: Enforcement,
    establishment_id: &str,
) -> AppResult<bool> {
    let op_raw = entitlement_queries::operational_status(executor, establishment_id).await?;
    if OperationalStatus::parse(&op_raw).unwrap_or(OperationalStatus::Active)
        != OperationalStatus::Active
    {
        return Ok(false);
    }
    let decision = resolve_capability_with_catalog(
        executor,
        catalog(),
        enforcement,
        establishment_id,
        Capability::FleetDeliveryAssign,
        billing_now().date_naive(),
    )
    .await?;
    Ok(decision.is_allowed())
}

async fn establishment_has_offer_pair(
    pool: &SqlitePool,
    enforcement: Enforcement,
    est_id: &str,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    if !establishment_can_auto_assign(pool, enforcement, est_id).await? {
        return Ok(false);
    }
    let settings = fleet_dispatch::get_settings(pool, est_id).await?;
    if settings.auto_assign_enabled == 0 {
        return Ok(false);
    }
    let candidates = fleet_offers::list_candidate_deliveries(pool, est_id).await?;
    for delivery in candidates {
        if !is_delivery_eligible_for_auto_assign(
            &delivery.created_at,
            settings.auto_assign_since.as_deref(),
            now,
        ) {
            continue;
        }
        let eligible = fleet_offers::list_eligible_couriers(
            pool,
            est_id,
            &delivery.id,
            settings.max_active_per_courier,
        )
        .await?;
        if !eligible.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn has_offer_pair(
    pool: &SqlitePool,
    enforcement: Enforcement,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    let est_ids = fleet_offers::list_auto_assign_establishments(pool).await?;
    for est_id in est_ids {
        match establishment_has_offer_pair(pool, enforcement, &est_id, now).await {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    establishment_id = %est_id,
                    error_key = error.i18n_key(),
                    "Fleet offer eligibility check failed; skipping establishment"
                );
            }
        }
    }
    Ok(false)
}

async fn process_establishment_offers(
    tx: &mut Transaction<'_, Sqlite>,
    enforcement: Enforcement,
    est_id: &str,
    now: DateTime<Utc>,
    now_iso: &str,
    now_unix: i64,
    budget: usize,
) -> AppResult<usize> {
    let op_raw = entitlement_queries::operational_status(&mut **tx, est_id).await?;
    if OperationalStatus::parse(&op_raw).unwrap_or(OperationalStatus::Active)
        != OperationalStatus::Active
    {
        return Ok(0);
    }
    let allowed = resolve_capability_with_catalog(
        &mut **tx,
        catalog(),
        enforcement,
        est_id,
        Capability::FleetDeliveryAssign,
        billing_now().date_naive(),
    )
    .await?
    .is_allowed();
    if !allowed {
        return Ok(0);
    }
    let settings = fleet_dispatch::get_settings(&mut **tx, est_id).await?;
    if settings.auto_assign_enabled == 0 {
        return Ok(0);
    }
    let candidates = fleet_offers::list_candidate_deliveries(&mut **tx, est_id).await?;
    let mut created = 0usize;
    for delivery in candidates {
        if created >= budget {
            break;
        }
        if !is_delivery_eligible_for_auto_assign(
            &delivery.created_at,
            settings.auto_assign_since.as_deref(),
            now,
        ) {
            continue;
        }
        let eligible = fleet_offers::list_eligible_couriers(
            &mut **tx,
            est_id,
            &delivery.id,
            settings.max_active_per_courier,
        )
        .await?;
        let Some(courier_id) = pick_fairest_courier(eligible) else {
            continue;
        };
        let expires_at = now_unix.saturating_add(settings.offer_timeout_seconds);
        let mut attempt = tx.begin().await?;
        match fleet_offers::insert_offer_in(
            &mut attempt,
            est_id,
            &delivery.id,
            &courier_id,
            delivery.version,
            now_iso,
            expires_at,
        )
        .await
        {
            Ok(true) => {
                attempt.commit().await?;
                crate::application::notifications::feed::enqueue_courier_offer_in(
                    tx,
                    est_id,
                    &delivery.id,
                    &courier_id,
                    expires_at,
                    now_unix,
                )
                .await;
                created += 1;
            }
            Ok(false) => {
                attempt.rollback().await?;
            }
            Err(error) => {
                attempt.rollback().await?;
                tracing::warn!(
                    establishment_id = %est_id,
                    delivery_id = %delivery.id,
                    error_key = error.i18n_key(),
                    "Fleet offer creation deferred after failure"
                );
            }
        }
    }
    Ok(created)
}

/// Runs one bounded tick of automatic offer expiry, stale offer withdrawal, and next-courier
/// offering. Performs a cheap read-only check first and opens no write transaction when idle.
/// One failing establishment is isolated in a savepoint so expiries and other tenants proceed.
pub async fn run_due(
    pool: &SqlitePool,
    enforcement: Enforcement,
    now: DateTime<Utc>,
) -> AppResult<usize> {
    let now_unix = now.timestamp();
    let has_due = !fleet_offers::list_due_open_offers(pool, now_unix, 1)
        .await?
        .is_empty();
    if !has_due && !has_offer_pair(pool, enforcement, now).await? {
        return Ok(0);
    }

    let now_iso = now.to_rfc3339();
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let mut actions = 0usize;

    let due_offers = fleet_offers::list_due_open_offers(&mut *tx, now_unix, BATCH_SIZE).await?;
    for offer in due_offers {
        let mut attempt = tx.begin().await?;
        let new_state = if offer.is_stale != 0 {
            "withdrawn"
        } else {
            "expired"
        };
        let res = fleet_offers::set_offer_state_in(
            &mut attempt,
            &offer.establishment_id,
            &offer.id,
            "open",
            new_state,
            &now_iso,
        )
        .await;
        match res {
            Ok(true) => {
                attempt.commit().await?;
                actions += 1;
            }
            Ok(false) => {
                attempt.rollback().await?;
            }
            Err(error) => {
                attempt.rollback().await?;
                tracing::warn!(
                    offer_id = %offer.id,
                    error_key = error.i18n_key(),
                    "Fleet offer expiry deferred after failure"
                );
            }
        }
    }

    let est_ids = fleet_offers::list_auto_assign_establishments(&mut *tx).await?;
    for est_id in est_ids {
        if actions >= BATCH_SIZE as usize {
            break;
        }
        let budget = (BATCH_SIZE as usize).saturating_sub(actions);
        let mut est_tx = tx.begin().await?;
        match process_establishment_offers(
            &mut est_tx,
            enforcement,
            &est_id,
            now,
            &now_iso,
            now_unix,
            budget,
        )
        .await
        {
            Ok(created) => {
                est_tx.commit().await?;
                actions += created;
            }
            Err(error) => {
                est_tx.rollback().await?;
                tracing::warn!(
                    establishment_id = %est_id,
                    error_key = error.i18n_key(),
                    "Fleet offer processing failed; skipping establishment"
                );
            }
        }
    }

    tx.commit().await?;
    Ok(actions)
}

pub async fn list_courier_offers(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    now_unix: i64,
) -> AppResult<Vec<CourierOfferListRow>> {
    fleet_offers::list_open_offers_for_courier(pool, establishment_id, courier_id, now_unix).await
}

/// Accepts an open offer atomically. Repeating an accept for an already-accepted offer by the
/// same courier returns `Ok(())`. If the courier has an unstarted trip with room, the accepted
/// delivery joins it as the last stop.
pub async fn accept_offer(
    pool: &SqlitePool,
    establishment_id: &str,
    offer_id: &str,
    courier: &fleet_couriers::FleetCourierRow,
    account_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let now_iso = now.to_rfc3339();
    let now_unix = now.timestamp();
    let mut tx = begin_immediate(pool).await?;
    let offer =
        fleet_offers::get_offer_for_courier_in(&mut tx, establishment_id, offer_id, &courier.id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
    if offer.state == "accepted" {
        return Ok(());
    }
    if offer.state != "open" {
        return Err(AppError::Conflict("fleet.error.offer_unavailable"));
    }
    if offer.expires_at <= now_unix {
        fleet_offers::set_offer_state_in(
            &mut tx,
            establishment_id,
            &offer.id,
            "open",
            "expired",
            &now_iso,
        )
        .await?;
        tx.commit().await?;
        return Err(AppError::Conflict("fleet.error.offer_expired"));
    }
    let Some(courier) =
        fleet_couriers::get_courier(&mut *tx, establishment_id, &courier.id).await?
    else {
        fleet_offers::set_offer_state_in(
            &mut tx,
            establishment_id,
            &offer.id,
            "open",
            "withdrawn",
            &now_iso,
        )
        .await?;
        tx.commit().await?;
        return Err(AppError::Conflict("fleet.error.offer_unavailable"));
    };
    if courier.is_active == 0
        || courier.availability != "available"
        || courier.account_id.as_deref() != Some(account_id)
    {
        fleet_offers::set_offer_state_in(
            &mut tx,
            establishment_id,
            &offer.id,
            "open",
            "withdrawn",
            &now_iso,
        )
        .await?;
        tx.commit().await?;
        return Err(AppError::Conflict("fleet.error.offer_unavailable"));
    }
    let delivery = fleet_deliveries::get_delivery_in(&mut tx, establishment_id, &offer.delivery_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if delivery.state != "pending"
        || delivery.assignment_no != 0
        || delivery.version != offer.delivery_version
    {
        fleet_offers::set_offer_state_in(
            &mut tx,
            establishment_id,
            &offer.id,
            "open",
            "withdrawn",
            &now_iso,
        )
        .await?;
        tx.commit().await?;
        return Err(AppError::Conflict("fleet.error.state_conflict"));
    }
    if delivery.source == "order" {
        let order_ready = match delivery.order_id.as_deref() {
            Some(oid) => orders::get(&mut *tx, establishment_id, oid)
                .await?
                .is_some_and(|o| o.state == OrderState::Ready),
            None => false,
        };
        if !order_ready {
            fleet_offers::set_offer_state_in(
                &mut tx,
                establishment_id,
                &offer.id,
                "open",
                "withdrawn",
                &now_iso,
            )
            .await?;
            tx.commit().await?;
            return Err(AppError::Conflict("fleet.error.offer_unavailable"));
        }
    }
    let settings = fleet_dispatch::get_settings(&mut *tx, establishment_id).await?;
    let (assigned_count, has_picked_up) =
        fleet_offers::courier_active_load_in(&mut tx, establishment_id, &courier.id).await?;
    if settings.auto_assign_enabled == 0
        || has_picked_up
        || assigned_count >= settings.max_active_per_courier
    {
        fleet_offers::set_offer_state_in(
            &mut tx,
            establishment_id,
            &offer.id,
            "open",
            "withdrawn",
            &now_iso,
        )
        .await?;
        tx.commit().await?;
        return Err(AppError::Conflict("fleet.error.offer_unavailable"));
    }

    // Transition the offer before `assign_in` so `assign_in`'s withdrawal of open offers
    // does not overwrite this offer as `withdrawn`.
    let claimed = fleet_offers::set_offer_state_in(
        &mut tx,
        establishment_id,
        &offer.id,
        "open",
        "accepted",
        &now_iso,
    )
    .await?;
    if !claimed {
        return Err(AppError::Conflict("fleet.error.offer_unavailable"));
    }
    let next_assign_no = assign_in(
        &mut tx,
        establishment_id,
        &delivery,
        &courier,
        Actor::Courier,
        Some(account_id),
        Some(&format!("offer:{}", offer.id)),
        &now_iso,
    )
    .await?;
    if let Some((trip_id, trip_version, next_pos)) =
        fleet_trips::find_unstarted_trip_for_courier_in(
            &mut tx,
            establishment_id,
            &courier.id,
            MAX_TRIP_STOPS as i64,
        )
        .await?
    {
        fleet_trips::insert_trip_stop_in(
            &mut tx,
            &trip_id,
            establishment_id,
            &delivery.id,
            next_assign_no,
            next_pos,
        )
        .await?;
        fleet_trips::bump_trip_version_in(
            &mut tx,
            establishment_id,
            &trip_id,
            trip_version,
            &now_iso,
        )
        .await?;
    }
    tx.commit().await?;
    notify_committed();
    Ok(())
}

/// Declines an open offer. Repeating a decline on an already-declined offer returns `Ok(())`.
pub async fn decline_offer(
    pool: &SqlitePool,
    establishment_id: &str,
    offer_id: &str,
    courier_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let now_iso = now.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let offer =
        fleet_offers::get_offer_for_courier_in(&mut tx, establishment_id, offer_id, courier_id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
    if offer.state == "declined" {
        return Ok(());
    }
    if offer.state != "open" {
        return Err(AppError::Conflict("fleet.error.offer_unavailable"));
    }
    fleet_offers::set_offer_state_in(
        &mut tx,
        establishment_id,
        &offer.id,
        "open",
        "declined",
        &now_iso,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Returns `true` when no active, linked, available courier without a prior offer for this
/// delivery could still be asked once any open offer for another delivery ends.
pub async fn delivery_has_no_courier_left(
    pool: &SqlitePool,
    establishment_id: &str,
    delivery_id: &str,
    max_active_per_courier: i64,
) -> AppResult<bool> {
    let has_candidate = fleet_offers::has_eligible_courier_ignoring_open_offers(
        pool,
        establishment_id,
        delivery_id,
        max_active_per_courier,
    )
    .await?;
    Ok(!has_candidate)
}
