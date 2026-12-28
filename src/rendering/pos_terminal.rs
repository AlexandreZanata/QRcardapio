//! View models for QR POS operator quick-switch by PIN and offline sales queue.

use askama::Template;

use super::PageMeta;

pub struct PosPinOperatorOption {
    pub id: String,
    pub display_code: String,
}

pub struct PosOperatorBarView {
    pub operator_id: String,
    pub operator_code: String,
    pub by_pin: bool,
    pub idle_minutes: i64,
    pub can_switch: bool,
}

pub struct PosOperatorEventView {
    pub operator_code: String,
    pub kind_key: String,
    pub timestamp: String,
}

pub struct PosPinSummaryView {
    pub idle_minutes: i64,
    pub signed_in_has_operator: bool,
    pub signed_in_has_pin: bool,
    pub by_pin: bool,
}

/// Rendered on `/dashboard/pos` when an active PIN switch expired or became invalid.
/// Shows only the unlock dialog and the offline queue, never the sale form or settings.
#[derive(Template)]
#[template(path = "dashboard/pos/locked.html")]
pub struct PosLockedTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub pos_token: String,
    pub establishment_id: String,
    pub locked_operator_code: String,
    pub pin_operators: Vec<PosPinOperatorOption>,
    pub terminal_data_json: String,
}

/// Escapes JSON embedded in an inert `<script type="application/json">` tag.
pub fn escape_script_json(raw: String) -> String {
    raw.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}
