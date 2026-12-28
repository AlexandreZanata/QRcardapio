use askama::Template;

use super::PageMeta;
use super::kitchen_extra::{KitchenDeviceView, OneTimePairingCodeView, SoldOutProductView};

pub struct StationCardView {
    pub id: String,
    pub name: String,
    pub sector_name: String,
    pub is_default: bool,
    pub is_active: bool,
    pub delay_warn_minutes: i64,
    pub delay_critical_minutes: i64,
    pub queued: i64,
    pub in_progress: i64,
    pub ready: i64,
}

pub struct HistoryTicketView {
    pub label: String,
    pub source_key: &'static str,
    pub status: String,
    pub status_key: &'static str,
    pub screen_names: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "dashboard/kitchen/board.html")]
pub struct KitchenBoardTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_configure: bool,
    pub can_create: bool,
    pub stations: Vec<StationCardView>,
    pub history: Vec<HistoryTicketView>,
}

pub struct SectorOptionView {
    pub id: String,
    pub name: String,
    pub position: i64,
}

pub struct RoutingRuleView {
    pub id: String,
    pub station_name: String,
    pub target_kind_key: &'static str,
    pub target_name: String,
}

pub struct KitchenStaffView {
    pub account_id: String,
    pub email: String,
}

#[derive(Template)]
#[template(path = "dashboard/kitchen/settings.html")]
pub struct KitchenSettingsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub sectors: Vec<SectorOptionView>,
    pub stations: Vec<StationCardView>,
    pub rules: Vec<RoutingRuleView>,
    pub products: Vec<(String, String)>,
    pub categories: Vec<(String, String)>,
    pub staff: Vec<KitchenStaffView>,
    pub devices: Vec<KitchenDeviceView>,
    pub device_count: usize,
    pub device_limit: i64,
    /// Address typed on the tablet.
    pub pair_url: String,
    pub one_time_code: Option<OneTimePairingCodeView>,
    pub error_key: Option<&'static str>,
}

pub struct HalfSoldOutOptionView {
    pub product_id: String,
    pub name: String,
    pub is_sold_out: bool,
    pub can_mark_sold_out: bool,
}

pub struct UpcomingTicketView {
    pub label: String,
    pub order_note: String,
    pub release_at: String,
    pub release_label: String,
    pub scheduled_for: Option<String>,
    pub scheduled_label: Option<String>,
    pub items: Vec<UpcomingItemView>,
}

/// One item of an upcoming order. The note stays apart from the summary, so the template tags its
/// label and the label follows the language switch.
pub struct UpcomingItemView {
    pub summary: String,
    pub note: String,
}

/// Builds one upcoming item: quantity, name, optional size and add-ons, and the line note.
pub fn upcoming_item(
    quantity: i64,
    name: &str,
    variation_name: Option<&str>,
    addons: &[KitchenAddonView],
    note: &str,
) -> UpcomingItemView {
    let mut out = format!("{quantity}× {name}");
    if let Some(size) = variation_name.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(" (");
        out.push_str(size);
        out.push(')');
    }
    for addon in addons {
        out.push_str(" + ");
        out.push_str(&addon.quantity.to_string());
        out.push_str("× ");
        out.push_str(&addon.name);
    }
    UpcomingItemView {
        summary: out,
        note: note.trim().to_owned(),
    }
}

pub struct KitchenAddonView {
    pub name: String,
    pub quantity: i64,
}

pub struct DisplayItemView {
    pub id: String,
    pub product_id: Option<String>,
    pub item_name: String,
    pub variation_name: Option<String>,
    pub quantity: i64,
    pub notes: String,
    pub state: String,
    pub state_key: &'static str,
    pub version: i64,
    pub is_sold_out: bool,
    pub can_mark_sold_out: bool,
    pub can_start: bool,
    pub can_ready: bool,
    pub can_handoff: bool,
    pub can_cancel: bool,
    pub addons: Vec<KitchenAddonView>,
    pub halves: Vec<HalfSoldOutOptionView>,
}

pub struct DisplayTicketView {
    pub id: String,
    pub label: String,
    pub notes: String,
    pub order_note: String,
    pub table_label: String,
    pub channel_key: Option<&'static str>,
    pub source_key: &'static str,
    pub status: String,
    pub status_key: &'static str,
    pub priority: i64,
    pub created_at: String,
    pub timer_start: String,
    pub elapsed_minutes: i64,
    pub scheduled_for: Option<String>,
    pub scheduled_label: Option<String>,
    pub delay_kind: Option<String>,
    pub delay_alert_id: Option<String>,
    pub delay_acknowledged: bool,
    pub items: Vec<DisplayItemView>,
}

#[derive(Template)]
#[template(path = "dashboard/kitchen/display.html")]
pub struct KitchenDisplayTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub action_prefix: &'static str,
    pub return_to: String,
    pub station_id: String,
    pub station_name: String,
    pub sector_name: String,
    pub etag_prefix: String,
    pub revision: String,
    pub can_create: bool,
    pub can_toggle_availability: bool,
    pub warn_minutes: i64,
    pub critical_minutes: i64,
    pub sold_out_products: Vec<SoldOutProductView>,
    pub tickets: Vec<DisplayTicketView>,
    pub upcoming_tickets: Vec<UpcomingTicketView>,
}

#[derive(Template)]
#[template(path = "dashboard/kitchen/display_board.html")]
pub struct KitchenDisplayBoardTemplate {
    pub page: PageMeta,
    pub csrf_token: String,
    pub action_prefix: &'static str,
    pub return_to: String,
    pub station_id: String,
    pub can_toggle_availability: bool,
    pub sold_out_products: Vec<SoldOutProductView>,
    pub tickets: Vec<DisplayTicketView>,
    pub upcoming_tickets: Vec<UpcomingTicketView>,
}

pub fn status_i18n_key(status: &str) -> &'static str {
    match status {
        "queued" => "kitchen.status.queued",
        "in_progress" => "kitchen.status.in_progress",
        "ready" => "kitchen.status.ready",
        "handed_off" => "kitchen.status.handed_off",
        "cancelled" => "kitchen.status.cancelled",
        _ => "kitchen.status.queued",
    }
}
