use askama::Template;

use super::PageMeta;

pub struct CourierOptionView {
    pub id: String,
    pub display_name: String,
    pub phone: String,
    pub vehicle_kind: String,
    pub availability: String,
    pub fee_formatted: String,
    pub is_active: bool,
    pub account_linked: bool,
}

pub struct DeliveryCardView {
    pub id: String,
    pub source: String,
    pub external_reference: String,
    pub recipient_label: String,
    pub dropoff_address: String,
    pub notes: String,
    pub collect_formatted: String,
    pub courier_name: String,
    pub courier_fee_formatted: String,
    pub state: String,
    pub proof_required: bool,
    pub version: i64,
    pub created_at: String,
    pub location_text: Option<String>,
}

#[derive(Template)]
#[template(path = "dashboard/fleet/board.html")]
pub struct FleetBoardTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_register: bool,
    pub can_assign: bool,
    pub can_manage_couriers: bool,
    pub active_deliveries: Vec<DeliveryCardView>,
    pub history: Vec<DeliveryCardView>,
    pub couriers: Vec<CourierOptionView>,
    pub last_proof_code: Option<String>,
}

#[derive(Template)]
#[template(path = "dashboard/fleet/couriers.html")]
pub struct FleetCouriersTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub proof_mode: String,
    pub couriers: Vec<CourierOptionView>,
}

pub struct BalanceRowView {
    pub courier_id: String,
    pub display_name: String,
    pub balance_formatted: String,
}

pub struct PayoutEntryView {
    pub id: String,
    pub courier_name: String,
    pub kind: String,
    pub amount_formatted: String,
    pub note: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "dashboard/fleet/payouts.html")]
pub struct FleetPayoutsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub balances: Vec<BalanceRowView>,
    pub entries: Vec<PayoutEntryView>,
    pub couriers: Vec<CourierOptionView>,
}

#[derive(Template)]
#[template(path = "fleet/courier_pwa.html")]
pub struct CourierPwaTemplate {
    pub page: PageMeta,
    pub establishment_id: String,
    pub establishment_name: String,
    pub courier_name: String,
    pub availability: String,
    pub csrf_token: String,
    pub location_opted_in: bool,
    /// Opted in and holding at least one assigned delivery.
    pub shares_location: bool,
    pub deliveries: Vec<DeliveryCardView>,
}
