//! Askama view models for kitchen screens (pairing & standalone display), dispatch view,
//! and sold-out product controls.

use askama::Template;

use super::PageMeta;
use super::kitchen::{
    DisplayTicketView, HalfSoldOutOptionView, KitchenAddonView, UpcomingTicketView, status_i18n_key,
};

pub struct SoldOutProductView {
    pub id: String,
    pub name: String,
}

pub struct OneTimePairingCodeView {
    pub device_name: String,
    pub code: String,
    pub expires_at: String,
    pub expires_label: String,
}

pub struct KitchenDeviceView {
    pub id: String,
    pub name: String,
    pub target_label: String,
    pub is_dispatch: bool,
    pub status_key: &'static str,
    pub status_badge_class: &'static str,
    pub last_seen_at: Option<String>,
    pub last_seen_label: Option<String>,
    pub can_new_code: bool,
    pub can_disconnect: bool,
}

pub struct DispatchItemView {
    pub id: String,
    pub product_id: Option<String>,
    pub item_name: String,
    pub variation_name: Option<String>,
    pub quantity: i64,
    pub notes: String,
    pub state: String,
    pub state_key: &'static str,
    pub is_sold_out: bool,
    pub can_mark_sold_out: bool,
    pub addons: Vec<KitchenAddonView>,
    pub halves: Vec<HalfSoldOutOptionView>,
}

pub struct UpcomingDispatchCardView {
    pub label: String,
    pub table_label: String,
    pub order_note: String,
    pub channel_key: Option<&'static str>,
    pub release_at: String,
    pub release_label: String,
    pub scheduled_for: Option<String>,
    pub scheduled_label: Option<String>,
    pub items_summary: String,
}

pub struct DispatchStationView {
    pub ticket_id: String,
    pub station_name: String,
    pub status: String,
    pub status_key: &'static str,
    pub items: Vec<DispatchItemView>,
    pub can_handoff_station: bool,
    pub ready_items_encoded: String,
}

pub struct DispatchCardView {
    pub card_id: String,
    pub is_order: bool,
    pub target_id: String,
    pub label: String,
    pub table_label: String,
    pub order_note: String,
    pub channel_key: Option<&'static str>,
    pub promised_at: Option<String>,
    pub promised_label: Option<String>,
    pub scheduled_for: Option<String>,
    pub scheduled_label: Option<String>,
    pub created_at: String,
    pub timer_start: String,
    pub elapsed_minutes: i64,
    pub all_ready: bool,
    pub all_items_encoded: String,
    pub stations: Vec<DispatchStationView>,
}

#[derive(Template)]
#[template(path = "dashboard/kitchen/dispatch.html")]
pub struct KitchenDispatchTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub action_prefix: &'static str,
    pub return_to: &'static str,
    pub etag_prefix: String,
    pub revision: String,
    pub can_toggle_availability: bool,
    pub sold_out_products: Vec<SoldOutProductView>,
    pub cards: Vec<DispatchCardView>,
    pub upcoming_cards: Vec<UpcomingDispatchCardView>,
}

#[derive(Template)]
#[template(path = "dashboard/kitchen/dispatch_board.html")]
pub struct KitchenDispatchBoardTemplate {
    pub page: PageMeta,
    pub csrf_token: String,
    pub action_prefix: &'static str,
    pub return_to: &'static str,
    pub can_toggle_availability: bool,
    pub sold_out_products: Vec<SoldOutProductView>,
    pub cards: Vec<DispatchCardView>,
    pub upcoming_cards: Vec<UpcomingDispatchCardView>,
}

#[derive(Template)]
#[template(path = "kitchen/pair.html")]
pub struct KitchenPairTemplate {
    pub page: PageMeta,
    pub error_key: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "kitchen/screen.html")]
pub struct KitchenScreenTemplate {
    pub page: PageMeta,
    pub device_name: String,
    pub is_dispatch: bool,
    pub station_name: String,
    pub sector_name: String,
    pub csrf_token: String,
    pub action_prefix: &'static str,
    pub return_to: &'static str,
    pub etag_prefix: String,
    pub revision: String,
    pub warn_minutes: i64,
    pub critical_minutes: i64,
    pub can_toggle_availability: bool,
    pub sold_out_products: Vec<SoldOutProductView>,
    pub tickets: Vec<DisplayTicketView>,
    pub upcoming_tickets: Vec<UpcomingTicketView>,
    pub cards: Vec<DispatchCardView>,
    pub upcoming_cards: Vec<UpcomingDispatchCardView>,
}

pub fn channel_i18n_key(channel: &str) -> &'static str {
    match channel {
        "delivery" => "kitchen.channel.delivery",
        "pickup" => "kitchen.channel.pickup",
        "table" => "kitchen.channel.table",
        "counter" => "kitchen.channel.counter",
        "manual" => "kitchen.channel.manual",
        "external" => "kitchen.channel.external",
        _ => "kitchen.channel.manual",
    }
}

pub fn station_status_key(status: &str) -> &'static str {
    status_i18n_key(status)
}
