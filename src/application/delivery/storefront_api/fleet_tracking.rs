//! What the customer's order page shows about the Fleet delivery of the order (ADR-027).

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;

use super::types::{TrackingCourier, TrackingCourierLocation};
use crate::application::fleet::locations::CourierLocationStore;
use crate::domain::commerce::order::Fulfillment;
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::fleet::dispatch::{
    PREVIOUS_STOP_COOLDOWN_SECS, STOP_END_LOOKBACK_SECS, consumer_first_name,
    consumer_tracking_status, parse_timestamp_utc,
};
use crate::domain::fleet::location::CourierCoordinates;
use crate::error::AppResult;
use crate::infrastructure::database::queries::fleet_dispatch;
use crate::infrastructure::security::sha256_hex;

#[derive(Default)]
pub(super) struct FleetTracking {
    pub proof_code: Option<String>,
    pub courier: Option<TrackingCourier>,
    /// A courier has the delivery (`assigned` or `picked_up`).
    pub in_progress: bool,
    /// Everything above that must invalidate the tracking ETag.
    pub marker: String,
}

/// The store may complete the order by hand while the courier is still out. The customer then
/// keeps the code, which the courier must ask for, but the courier's name and position stay
/// limited to a `ready` order.
pub(super) async fn resolve_fleet_tracking(
    pool: &SqlitePool,
    courier_locations: Option<&CourierLocationStore>,
    establishment_id: &str,
    order_id: &str,
    fulfillment: Fulfillment,
    order_state: OrderState,
    now: DateTime<Utc>,
) -> AppResult<FleetTracking> {
    if fulfillment != Fulfillment::Delivery
        || !matches!(order_state, OrderState::Ready | OrderState::Completed)
    {
        return Ok(FleetTracking::default());
    }
    let Some(delivery) =
        fleet_dispatch::get_tracking_delivery(pool, establishment_id, order_id).await?
    else {
        return Ok(FleetTracking::default());
    };
    let in_progress = matches!(delivery.state.as_str(), "assigned" | "picked_up");
    let proof_code = if matches!(delivery.state.as_str(), "assigned" | "picked_up" | "failed") {
        delivery.proof_code.clone()
    } else {
        None
    };

    let settings = fleet_dispatch::get_settings(pool, establishment_id).await?;
    let courier = if order_state == OrderState::Ready && settings.customer_tracking_enabled != 0 {
        if let Some(status) = consumer_tracking_status(&delivery.state) {
            let first_name = if matches!(status, "assigned" | "picked_up") {
                delivery
                    .courier_name
                    .as_deref()
                    .and_then(consumer_first_name)
            } else {
                None
            };
            let mut stops_before = None;
            let mut location = None;
            if status == "picked_up"
                && let Some(courier_id) = delivery.courier_id.as_deref()
            {
                let stops =
                    fleet_dispatch::list_picked_up_stops(pool, establishment_id, courier_id)
                        .await?;
                let trip_ids: std::collections::HashSet<&str> =
                    stops.iter().filter_map(|s| s.trip_id.as_deref()).collect();
                let has_loose = stops.iter().any(|s| s.trip_id.is_none());
                let multiple_groups = trip_ids.len() > 1 || (trip_ids.len() == 1 && has_loose);
                if !multiple_groups {
                    let before = if trip_ids.len() == 1 {
                        let my_pos = stops
                            .iter()
                            .find(|s| s.delivery_id == delivery.id)
                            .and_then(|s| s.position);
                        my_pos.map_or(0, |pos| {
                            stops
                                .iter()
                                .filter(|s| s.position.is_some_and(|p| p < pos))
                                .count() as i64
                        })
                    } else {
                        let mut ordered = stops;
                        ordered.sort_by(|a, b| {
                            let ta = a.picked_up_at.as_deref().and_then(parse_timestamp_utc);
                            let tb = b.picked_up_at.as_deref().and_then(parse_timestamp_utc);
                            ta.cmp(&tb).then_with(|| a.delivery_id.cmp(&b.delivery_id))
                        });
                        ordered
                            .iter()
                            .position(|s| s.delivery_id == delivery.id)
                            .unwrap_or(0) as i64
                    };
                    stops_before = Some(before);
                    if before == 0
                        && delivery.courier_active != 0
                        && delivery.courier_account_id.is_some()
                        && delivery.base_location_opted_in != 0
                        && delivery.customer_location_opted_in != 0
                        && let Some(store) = courier_locations
                        && let Some(pos) =
                            store.peek(establishment_id, &delivery.id, courier_id, now.timestamp())
                        && latest_stop_end(pool, establishment_id, &delivery, courier_id, now)
                            .await?
                            .is_none_or(|ended| {
                                pos.recorded_at_unix
                                    >= ended
                                        .timestamp()
                                        .saturating_add(PREVIOUS_STOP_COOLDOWN_SECS)
                            })
                    {
                        location = Some(TrackingCourierLocation {
                            latitude_e6: CourierCoordinates::round_e6_to_100m(pos.latitude_e6),
                            longitude_e6: CourierCoordinates::round_e6_to_100m(pos.longitude_e6),
                            recorded_at_unix: pos.recorded_at_unix,
                        });
                    }
                }
            }
            Some(TrackingCourier {
                status: status.to_owned(),
                first_name,
                stops_before,
                location,
            })
        } else {
            None
        }
    } else {
        None
    };

    let marker_raw = format!(
        "{}:{}:{}:{}:{}:{}:{}:{}",
        delivery.id,
        delivery.state,
        delivery.version,
        proof_code.as_deref().unwrap_or(""),
        courier.as_ref().map_or("", |c| c.status.as_str()),
        courier
            .as_ref()
            .and_then(|c| c.first_name.as_deref())
            .unwrap_or(""),
        courier
            .as_ref()
            .and_then(|c| c.stops_before)
            .map_or(String::new(), |n| n.to_string()),
        courier
            .as_ref()
            .and_then(|c| c.location.as_ref())
            .map_or(String::new(), |l| format!(
                "{},{},{}",
                l.latitude_e6, l.longitude_e6, l.recorded_at_unix
            )),
    );
    Ok(FleetTracking {
        proof_code,
        courier,
        in_progress,
        marker: sha256_hex(&marker_raw),
    })
}

/// Latest end of another stop of this courier that can still hide the position.
async fn latest_stop_end(
    pool: &SqlitePool,
    establishment_id: &str,
    delivery: &fleet_dispatch::TrackingDeliveryRow,
    courier_id: &str,
    now: DateTime<Utc>,
) -> AppResult<Option<DateTime<Utc>>> {
    let not_before = (now - Duration::seconds(STOP_END_LOOKBACK_SECS)).to_rfc3339();
    let ends = fleet_dispatch::list_recent_stop_ends(
        pool,
        establishment_id,
        &delivery.id,
        courier_id,
        delivery.courier_account_id.as_deref(),
        &not_before,
    )
    .await?;
    Ok(ends.iter().filter_map(|raw| parse_timestamp_utc(raw)).max())
}
