use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use super::types::{
    StorefrontTrackingView, TrackingCourier, TrackingCourierLocation, TrackingItem,
    TrackingItemOption, TrackingPayment, TrackingRatingView, TrackingTotals,
};
use crate::application::commerce::order_transitions;
use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::application::fleet::locations::CourierLocationStore;
use crate::application::loyalty::checkout as loyalty_checkout;
use crate::domain::billing::billing_now;
use crate::domain::commerce::order::{
    CancelReason, Fulfillment, Order, OrderAction, OrderEventContext, TransitionOrder,
};
use crate::domain::commerce::state_machine::{Actor, OrderState};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::delivery::ratings::is_within_rating_window;
use crate::domain::delivery::schedule::{format_scheduled_local, normalize_slot_utc};
use crate::domain::entitlements::{ActorRole, Operation};
use crate::domain::fleet::dispatch::{
    PREVIOUS_STOP_COOLDOWN_SECS, consumer_first_name, consumer_tracking_status, parse_timestamp_utc,
};
use crate::domain::fleet::location::CourierCoordinates;
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::{
    business_hours, delivery_orders, delivery_ratings, delivery_schedule, delivery_storefronts,
    fleet_dispatch, order_payments,
};
use crate::infrastructure::security::{constant_time_eq, sha256_hex};

pub async fn get_tracking(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    slug: &str,
    public_id: &str,
) -> AppResult<(StorefrontTrackingView, String)> {
    get_tracking_with_locations(
        pool,
        catalog,
        enforcement,
        None,
        slug,
        public_id,
        Utc::now(),
    )
    .await
}

pub async fn get_tracking_with_locations(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    courier_locations: Option<&CourierLocationStore>,
    slug: &str,
    public_id: &str,
    now: DateTime<Utc>,
) -> AppResult<(StorefrontTrackingView, String)> {
    validate_public_id(public_id)?;
    let est = delivery_orders_est(pool, slug).await?;
    let order = delivery_orders::find_order_by_public_id(pool, &est.id, public_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let storefront = delivery_storefronts::get_or_default(pool, &est.id).await?;
    let meta = delivery_orders::get_metadata(pool, &est.id, &order.id).await?;
    let payment = order_payments::latest_for_order(pool, &est.id, &order.id).await?;
    let raw_items = delivery_orders::list_order_items(pool, &est.id, &order.id).await?;
    let raw_options = delivery_orders::list_order_item_options(pool, &est.id, &order.id).await?;
    let scheduled_at = delivery_schedule::get_for_order(pool, &est.id, &order.id).await?;
    let time_zone = if scheduled_at.is_some() {
        business_hours::load(pool, &est.id)
            .await?
            .settings
            .time_zone
    } else {
        String::new()
    };
    let scheduled_for = scheduled_at.map(normalize_slot_utc);
    // Keep the API field locale-neutral (DD/MM HH:MM); storefront-tracking.js adapts English.
    let scheduled_local =
        scheduled_at.map(|dt| format_scheduled_local(dt, &time_zone, Locale::PtBr));
    let mut tx = pool.begin().await?;
    let estimated_loyalty_points = loyalty_checkout::estimate_order_points_in(
        &mut tx,
        catalog,
        enforcement,
        &est.id,
        order.items_subtotal_centavos,
        order.discount_centavos,
        order.completed_at.unwrap_or_else(Utc::now),
        order.state.as_str(),
    )
    .await?;
    tx.commit().await?;

    let (proof_code, courier, fleet_marker) = resolve_fleet_tracking(
        pool,
        courier_locations,
        &est.id,
        &order.id,
        order.fulfillment,
        order.state,
        now,
    )
    .await?;

    let existing_rating = delivery_ratings::get_for_order(pool, &est.id, &order.id).await?;
    let has_customer = if order.state == OrderState::Completed && existing_rating.is_none() {
        delivery_orders::get_customer_id_for_order(pool, &est.id, &order.id)
            .await?
            .is_some()
    } else {
        false
    };
    let can_rate = order.state == OrderState::Completed
        && existing_rating.is_none()
        && has_customer
        && is_within_rating_window(order.completed_at, now);
    let rating = existing_rating.map(|r| TrackingRatingView {
        stars: r.stars,
        comment: r.comment,
        reply: r.replied_at.as_ref().map(|_| r.reply),
        replied_at: r.replied_at,
        created_at: r.created_at,
    });
    let rating_marker = rating.as_ref().map_or_else(
        || format!("open:{can_rate}"),
        |r| {
            format!(
                "rated:{}:{}:{}:{}",
                r.stars,
                r.comment,
                r.reply.as_deref().unwrap_or(""),
                r.replied_at.as_deref().unwrap_or("")
            )
        },
    );
    let rating_hash = &sha256_hex(&rating_marker)[..12];

    let payment_marker = payment.as_ref().map_or_else(String::new, |p| {
        sha256_hex(&format!("{}-{}", p.id, p.version))
    });
    let contact_hash = sha256_hex(&storefront.contact_whatsapp);
    let points_marker = estimated_loyalty_points.unwrap_or(0);
    let etag = format!(
        "\"trk-{}-{}-{payment_marker}-{contact_hash}-{points_marker}-{fleet_marker}-{rating_hash}\"",
        order.public_id, order.version
    );

    let items = raw_items
        .into_iter()
        .map(|item| {
            let options = raw_options
                .iter()
                .filter(|opt| opt.order_item_id == item.id)
                .map(|opt| TrackingItemOption {
                    group_name: opt.group_name.clone(),
                    group_name_en: opt.group_name_en.clone(),
                    group_name_es: opt.group_name_es.clone(),
                    name: opt.name.clone(),
                    name_en: opt.name_en.clone(),
                    name_es: opt.name_es.clone(),
                    unit_price_centavos: opt.unit_price_centavos,
                    quantity: opt.quantity,
                })
                .collect();
            TrackingItem {
                name: item.name,
                name_en: item.name_en,
                name_es: item.name_es,
                variation_name: item.variation_name,
                variation_name_en: item.variation_name_en,
                variation_name_es: item.variation_name_es,
                unit_price_centavos: item.unit_price_centavos,
                quantity: item.quantity,
                line_total_centavos: item.line_total_centavos,
                options,
            }
        })
        .collect();

    let ts = |dt: Option<DateTime<Utc>>| dt.map(|d| d.to_rfc3339());
    let view = StorefrontTrackingView {
        order_id: order.public_id,
        order_number: order.order_number,
        channel: order.channel.as_str().to_owned(),
        fulfillment: order.fulfillment.as_str().to_owned(),
        state: order.state.as_str().to_owned(),
        version: order.version,
        can_cancel: order.state == OrderState::Placed,
        placed_at: order.placed_at.to_rfc3339(),
        accepted_at: ts(order.accepted_at),
        promised_at: ts(order.promised_at),
        scheduled_for,
        scheduled_local,
        preparing_at: ts(order.preparing_at),
        ready_at: ts(order.ready_at),
        completed_at: ts(order.completed_at),
        rejected_at: ts(order.rejected_at),
        cancelled_at: ts(order.cancelled_at),
        reason_code: order.reason_code,
        neighborhood_label: meta.map(|m| m.neighborhood_label).unwrap_or_default(),
        contact_whatsapp: storefront.contact_whatsapp,
        totals: TrackingTotals {
            items_subtotal_centavos: order.items_subtotal_centavos,
            discount_centavos: order.discount_centavos,
            delivery_fee_centavos: order.delivery_fee_centavos,
            total_centavos: order.total_centavos,
        },
        payment: payment.map(|p| TrackingPayment {
            method: p.method.as_str().to_owned(),
            state: p.state.as_str().to_owned(),
            amount_centavos: p.amount_centavos,
            change_for_centavos: p.change_for_centavos,
        }),
        items,
        estimated_loyalty_points,
        proof_code,
        courier,
        server_now_unix: now.timestamp(),
        can_rate,
        rating,
    };
    Ok((view, etag))
}

async fn resolve_fleet_tracking(
    pool: &SqlitePool,
    courier_locations: Option<&CourierLocationStore>,
    establishment_id: &str,
    order_id: &str,
    fulfillment: Fulfillment,
    order_state: OrderState,
    now: DateTime<Utc>,
) -> AppResult<(Option<String>, Option<TrackingCourier>, String)> {
    if fulfillment != Fulfillment::Delivery || order_state != OrderState::Ready {
        return Ok((None, None, String::new()));
    }
    let Some(delivery) =
        fleet_dispatch::get_tracking_delivery(pool, establishment_id, order_id).await?
    else {
        return Ok((None, None, String::new()));
    };
    let proof_code = if matches!(delivery.state.as_str(), "assigned" | "picked_up" | "failed") {
        delivery.proof_code.clone()
    } else {
        None
    };

    let settings = fleet_dispatch::get_settings(pool, establishment_id).await?;
    let courier = if settings.customer_tracking_enabled != 0 {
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
                let (stops, latest_ended_raw) = fleet_dispatch::load_courier_stop_context(
                    pool,
                    establishment_id,
                    &delivery.id,
                    courier_id,
                    delivery.courier_account_id.as_deref(),
                )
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
                    let prev_ended = latest_ended_raw.as_deref().and_then(parse_timestamp_utc);
                    if before == 0
                        && delivery.courier_active != 0
                        && delivery.courier_account_id.is_some()
                        && delivery.base_location_opted_in != 0
                        && delivery.customer_location_opted_in != 0
                        && let Some(store) = courier_locations
                        && let Some(pos) =
                            store.peek(establishment_id, &delivery.id, courier_id, now.timestamp())
                        && prev_ended.is_none_or(|ended| {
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
    let fleet_marker = sha256_hex(&marker_raw);
    Ok((proof_code, courier, fleet_marker))
}

async fn delivery_orders_est(
    pool: &SqlitePool,
    slug: &str,
) -> AppResult<crate::domain::establishment::Establishment> {
    delivery_storefronts::find_establishment_by_slug(pool, slug)
        .await?
        .ok_or(AppError::NotFound("delivery.storefront_not_found"))
}

pub async fn cancel_order(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    slug: &str,
    public_id: &str,
    cancel_token: &str,
    now: DateTime<Utc>,
) -> AppResult<Order> {
    validate_public_id(public_id)?;
    let est = delivery_storefronts::find_establishment_by_slug(pool, slug)
        .await?
        .ok_or(AppError::NotFound("delivery.storefront_not_found"))?;
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        &est.id,
        ActorRole::Consumer,
        Operation::DeliveryOrderCancel,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|_| AppError::Forbidden("delivery.ordering_unavailable"))?;

    let order = delivery_orders::find_order_by_public_id(pool, &est.id, public_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let meta = delivery_orders::get_metadata(pool, &est.id, &order.id)
        .await?
        .ok_or(AppError::Forbidden("error.forbidden"))?;
    let candidate_hash = sha256_hex(cancel_token.trim());
    if !constant_time_eq(&meta.cancel_token_hash, &candidate_hash) {
        return Err(AppError::Forbidden("error.forbidden"));
    }

    order_transitions::transition(
        pool,
        &est.id,
        &order.id,
        TransitionOrder {
            expected_state: OrderState::Placed,
            expected_version: order.version,
            action: OrderAction::Cancel {
                reason: CancelReason::ConsumerRequest,
            },
            actor: Actor::Consumer,
            actor_account_id: None,
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id: None,
            },
        },
        now,
    )
    .await
}

fn validate_public_id(public_id: &str) -> AppResult<()> {
    if public_id.len() == 32 && public_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(AppError::NotFound("error.not_found"))
    }
}
