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
    pub order_number: Option<i64>,
    pub external_reference: String,
    pub recipient_label: String,
    pub dropoff_address: String,
    pub complement: String,
    pub reference: String,
    pub scheduled_label: Option<String>,
    pub map_url: Option<String>,
    pub notes: String,
    pub collect_formatted: String,
    pub courier_name: String,
    pub courier_fee_formatted: String,
    pub state: String,
    pub proof_required: bool,
    pub proof_code: Option<String>,
    pub version: i64,
    pub created_at: String,
    pub location_text: Option<String>,
    pub open_offer_courier_name: Option<String>,
    pub open_offer_seconds_left: Option<i64>,
    pub open_offer_expires_at: Option<i64>,
    pub open_offer_args_json: String,
    pub no_courier_notice_key: Option<&'static str>,
    /// Automatic distribution should offer it soon; the board refreshes itself meanwhile.
    pub offer_waiting: bool,
    pub has_proof_code: bool,
    /// Courier page label of the note: whether it is optional depends on the proof rule.
    pub proof_note_key: &'static str,
}

pub struct TripStopView {
    pub position: i64,
    pub is_next_stop: bool,
    pub move_up_ids: Vec<String>,
    pub move_down_ids: Vec<String>,
    pub delivery: DeliveryCardView,
}

pub struct TripCardView {
    pub id: String,
    pub courier_name: String,
    pub state: String,
    pub version: i64,
    pub assigned_count: usize,
    pub assigned_stop_specs: Vec<String>,
    pub can_reorder: bool,
    pub stops: Vec<TripStopView>,
}

pub struct CourierOfferView {
    pub id: String,
    pub source: String,
    pub neighborhood: String,
    pub fee_formatted: String,
    pub fee_centavos: i64,
    pub expires_at_unix: i64,
    pub seconds_left: i64,
}

pub struct DispatchSettingsView {
    pub auto_assign_enabled: bool,
    pub offer_timeout_seconds: i64,
    pub max_active_per_courier: i64,
    pub customer_tracking_enabled: bool,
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
    pub active_trips: Vec<TripCardView>,
    pub has_pending_deliveries: bool,
    pub new_trip_id: String,
    pub server_now_unix: i64,
    pub history: Vec<DeliveryCardView>,
    pub couriers: Vec<CourierOptionView>,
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
    pub dispatch: DispatchSettingsView,
    pub couriers: Vec<CourierOptionView>,
}

pub struct BalanceRowView {
    pub courier_id: String,
    pub display_name: String,
    pub balance_formatted: String,
}

pub struct PayoutPeriodTotalView {
    pub display_name: String,
    pub fees_formatted: String,
    pub adjustments_formatted: String,
    pub settlements_formatted: String,
    pub reversals_formatted: String,
    pub net_formatted: String,
}

pub struct PayoutEntryView {
    pub id: String,
    pub courier_name: String,
    pub kind: String,
    pub amount_formatted: String,
    pub order_number: Option<i64>,
    pub external_reference: String,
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
    pub can_export: bool,
    pub filter_from: String,
    pub filter_to: String,
    pub filter_courier_id: String,
    pub export_query: String,
    pub balances: Vec<BalanceRowView>,
    pub period_totals: Vec<PayoutPeriodTotalView>,
    pub entries: Vec<PayoutEntryView>,
    pub couriers: Vec<CourierOptionView>,
}

#[derive(Template)]
#[template(path = "fleet/courier_pwa.html")]
pub struct CourierPwaTemplate {
    pub page: PageMeta,
    pub establishment_id: String,
    pub establishment_name: String,
    /// This person also works in another unit, so the page links to the list of units.
    pub has_other_units: bool,
    pub courier_name: String,
    pub availability: String,
    pub csrf_token: String,
    pub offer_i18n_json: String,
    pub notify_public_key: Option<String>,
    /// Ids of the phones of this courier that receive notices, separated by spaces.
    pub notify_device_ids: String,
    /// The same phones and those that lost their address and may give it again.
    pub notify_known_ids: String,
    pub account_id: String,
    pub notify_i18n_json: String,
    pub location_opted_in: bool,
    pub customer_location_opted_in: bool,
    /// Opted in and holding at least one assigned delivery.
    pub shares_location: bool,
    pub offers: Vec<CourierOfferView>,
    pub trips: Vec<TripCardView>,
    pub deliveries: Vec<DeliveryCardView>,
}
