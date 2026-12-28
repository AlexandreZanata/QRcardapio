//! Shared view-model builders for QR Fleet board and courier pages.

use std::collections::HashMap;

use crate::domain::delivery::schedule::format_scheduled_local;
use crate::domain::fleet::ProofMode;
use crate::domain::fleet::dispatch::{
    derive_trip_state, map_search_url, next_stop_delivery_id, parse_timestamp_utc,
};
use crate::i18n::{Locale, format_price};
use crate::infrastructure::database::queries::{fleet_trips, fleet_views};
use crate::rendering::fleet::{DeliveryCardView, TripCardView, TripStopView};

fn compose_address(
    street: &Option<String>,
    number: &Option<String>,
    neighborhood: &Option<String>,
    city: &Option<String>,
    uf: &Option<String>,
    fallback: &str,
) -> (String, String) {
    let st = street.as_deref().unwrap_or("").trim();
    let num = number.as_deref().unwrap_or("").trim();
    let nb = neighborhood.as_deref().unwrap_or("").trim();
    let ct = city.as_deref().unwrap_or("").trim();
    let state = uf.as_deref().unwrap_or("").trim();
    if st.is_empty() {
        return (fallback.to_owned(), fallback.to_owned());
    }
    let mut display = st.to_owned();
    if !num.is_empty() {
        display.push_str(", ");
        display.push_str(num);
    }
    if !nb.is_empty() {
        display.push_str(" — ");
        display.push_str(nb);
    }
    let mut query = st.to_owned();
    if !num.is_empty() {
        query.push(' ');
        query.push_str(num);
    }
    if !nb.is_empty() {
        query.push_str(", ");
        query.push_str(nb);
    }
    if !ct.is_empty() {
        query.push_str(", ");
        query.push_str(ct);
    }
    if !state.is_empty() {
        query.push_str(" - ");
        query.push_str(state);
    }
    (display, query)
}

fn format_scheduled(
    scheduled_for: Option<&str>,
    tz: Option<&str>,
    locale: Locale,
) -> Option<String> {
    let raw = scheduled_for?;
    let dt = parse_timestamp_utc(raw)?;
    Some(format_scheduled_local(
        dt,
        tz.unwrap_or("America/Sao_Paulo"),
        locale,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn board_delivery_card(
    d: fleet_views::FleetBoardDeliveryRow,
    locale: Locale,
    location_text: Option<String>,
    open_offer_courier_name: Option<String>,
    open_offer_seconds_left: Option<i64>,
    open_offer_expires_at: Option<i64>,
    no_courier_notice_key: Option<&'static str>,
) -> DeliveryCardView {
    let (display_addr, _) = compose_address(
        &d.odd_street,
        &d.odd_street_number,
        &d.odd_neighborhood,
        &d.odd_city,
        &d.odd_uf,
        &d.dropoff_address,
    );
    let open_offer_args_json = match (open_offer_courier_name.as_deref(), open_offer_seconds_left) {
        (Some(name), Some(secs)) => {
            serde_json::json!({ "name": name, "seconds": secs }).to_string()
        }
        _ => String::new(),
    };
    DeliveryCardView {
        id: d.id,
        source: d.source,
        order_number: d.order_number,
        external_reference: d.external_reference,
        recipient_label: d.recipient_label,
        dropoff_address: display_addr,
        complement: d.odd_complement.unwrap_or_default(),
        reference: d.odd_reference.unwrap_or_default(),
        scheduled_label: format_scheduled(
            d.scheduled_for.as_deref(),
            d.time_zone.as_deref(),
            locale,
        ),
        map_url: None,
        notes: d.notes,
        collect_formatted: format_price(d.collect_centavos, locale),
        courier_name: d.courier_name,
        courier_fee_formatted: format_price(d.courier_fee_centavos, locale),
        state: d.state,
        proof_required: d.proof_required != 0,
        proof_code: d.proof_code,
        version: d.version,
        created_at: d.created_at,
        location_text,
        open_offer_courier_name,
        open_offer_seconds_left,
        open_offer_expires_at,
        open_offer_args_json,
        no_courier_notice_key,
        offer_waiting: false,
        has_proof_code: false,
        proof_note_key: "fleet.placeholder.proof_note",
    }
}

/// The note is optional unless it is the only way, or the other way, to confirm the delivery.
fn courier_note_key(required: bool, has_code: bool, mode: ProofMode) -> &'static str {
    match (required, has_code) {
        (false, _) => "fleet.placeholder.proof_note",
        (true, true) if mode == ProofMode::Code => "fleet.placeholder.proof_note",
        (true, true) => "fleet.placeholder.note_instead_of_code",
        (true, false) => "fleet.placeholder.note_required",
    }
}

/// Builds a courier delivery card. Proof codes are intentionally always `None`.
pub fn courier_delivery_card(
    d: fleet_views::CourierDeliveryRow,
    locale: Locale,
    proof_mode: ProofMode,
) -> DeliveryCardView {
    let has_proof_code = d.has_proof_code != 0;
    let proof_note_key = courier_note_key(d.proof_required != 0, has_proof_code, proof_mode);
    let (display_addr, map_query) = compose_address(
        &d.odd_street,
        &d.odd_street_number,
        &d.odd_neighborhood,
        &d.odd_city,
        &d.odd_uf,
        &d.dropoff_address,
    );
    DeliveryCardView {
        id: d.id,
        source: d.source,
        order_number: d.order_number,
        external_reference: d.external_reference,
        recipient_label: d.recipient_label,
        dropoff_address: display_addr,
        complement: d.odd_complement.unwrap_or_default(),
        reference: d.odd_reference.unwrap_or_default(),
        scheduled_label: format_scheduled(
            d.scheduled_for.as_deref(),
            d.time_zone.as_deref(),
            locale,
        ),
        map_url: map_search_url(&map_query),
        notes: d.notes,
        collect_formatted: format_price(d.collect_centavos, locale),
        courier_name: d.courier_name,
        courier_fee_formatted: format_price(d.courier_fee_centavos, locale),
        state: d.state,
        proof_required: d.proof_required != 0,
        proof_code: None,
        version: d.version,
        created_at: d.created_at,
        location_text: None,
        open_offer_courier_name: None,
        open_offer_seconds_left: None,
        open_offer_expires_at: None,
        open_offer_args_json: String::new(),
        no_courier_notice_key: None,
        offer_waiting: false,
        has_proof_code,
        proof_note_key,
    }
}

pub fn build_trip_views(
    raw_trips: Vec<(fleet_trips::TripRow, Vec<fleet_trips::TripStopRow>)>,
    cards_by_id: &mut HashMap<String, DeliveryCardView>,
) -> Vec<TripCardView> {
    let mut out = Vec::with_capacity(raw_trips.len());
    for (trip, stops) in raw_trips {
        let state_refs: Vec<&str> = stops.iter().map(|s| s.delivery_state.as_str()).collect();
        let derived_state = derive_trip_state(&state_refs);
        if derived_state == "finished" {
            continue;
        }
        let assigned_stop_specs: Vec<String> = stops
            .iter()
            .filter(|s| s.delivery_state == "assigned" && cards_by_id.contains_key(&s.delivery_id))
            .map(|s| format!("{}:{}", s.delivery_id, s.delivery_version))
            .collect();
        let assigned_count = assigned_stop_specs.len();
        let stop_tuples: Vec<(String, String, i64)> = stops
            .iter()
            .map(|s| (s.delivery_id.clone(), s.delivery_state.clone(), s.position))
            .collect();
        let next_id = next_stop_delivery_id(&stop_tuples).map(str::to_owned);
        let ids: Vec<String> = stops.iter().map(|s| s.delivery_id.clone()).collect();
        let visible_indices: Vec<usize> = stops
            .iter()
            .enumerate()
            .filter(|(_, s)| cards_by_id.contains_key(&s.delivery_id))
            .map(|(idx, _)| idx)
            .collect();
        let can_reorder = visible_indices.len() > 1;
        let mut stop_views = Vec::with_capacity(visible_indices.len());
        for (vis_pos, &idx) in visible_indices.iter().enumerate() {
            let stop = &stops[idx];
            let Some(delivery) = cards_by_id.remove(&stop.delivery_id) else {
                continue;
            };
            let mut move_up_ids = Vec::new();
            if vis_pos > 0 {
                move_up_ids = ids.clone();
                move_up_ids.swap(idx, visible_indices[vis_pos - 1]);
            }
            let mut move_down_ids = Vec::new();
            if vis_pos + 1 < visible_indices.len() {
                move_down_ids = ids.clone();
                move_down_ids.swap(idx, visible_indices[vis_pos + 1]);
            }
            stop_views.push(TripStopView {
                position: stop.position,
                is_next_stop: next_id.as_deref() == Some(stop.delivery_id.as_str()),
                move_up_ids,
                move_down_ids,
                delivery,
            });
        }
        if !stop_views.is_empty() {
            out.push(TripCardView {
                id: trip.id,
                courier_name: trip.courier_name,
                state: derived_state.to_owned(),
                version: trip.version,
                assigned_count,
                assigned_stop_specs,
                can_reorder,
                stops: stop_views,
            });
        }
    }
    out
}

pub fn history_delivery_card(
    d: crate::infrastructure::database::queries::fleet_deliveries::FleetDeliveryRow,
    locale: Locale,
) -> DeliveryCardView {
    DeliveryCardView {
        id: d.id,
        source: d.source,
        order_number: None,
        external_reference: d.external_reference,
        recipient_label: d.recipient_label,
        dropoff_address: d.dropoff_address,
        complement: String::new(),
        reference: String::new(),
        scheduled_label: None,
        map_url: None,
        notes: d.notes,
        collect_formatted: format_price(d.collect_centavos, locale),
        courier_name: d.courier_name,
        courier_fee_formatted: format_price(d.courier_fee_centavos, locale),
        state: d.state,
        proof_required: d.proof_required != 0,
        proof_code: None,
        version: d.version,
        created_at: d.created_at,
        location_text: None,
        open_offer_courier_name: None,
        open_offer_seconds_left: None,
        open_offer_expires_at: None,
        open_offer_args_json: String::new(),
        no_courier_notice_key: None,
        offer_waiting: false,
        has_proof_code: false,
        proof_note_key: "fleet.placeholder.proof_note",
    }
}
