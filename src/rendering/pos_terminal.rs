//! View models for QR POS operator quick-switch by PIN and offline sales queue.

use askama::Template;
use serde_json::{Map, Value};

use super::PageMeta;
use crate::i18n::{Catalog, Locale};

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
    /// Code or e-mail of the signed-in account, when it is not the operator's own.
    pub signed_in_as: Option<String>,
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

/// Keys read dynamically by POS terminal scripts before `i18n.js` finishes fetching. Holds every
/// reason a sale or a discard can be refused for: the list of sales to resolve shows them at once.
const TERMINAL_TEXT_KEYS: &[&str] = &[
    "commerce.invalid_checkout",
    "commerce.invalid_order_date",
    "commerce.invalid_order_price",
    "commerce.order_state_conflict",
    "error.not_found",
    "pos.action.receipt",
    "pos.error.approver_without_password",
    "pos.error.discard_other_operator",
    "pos.error.discount_approval_required",
    "pos.error.discount_exceeds_total",
    "pos.error.empty_sale",
    "pos.error.idempotency_mismatch",
    "pos.error.insufficient_cash_tendered",
    "pos.error.invalid_addons",
    "pos.error.invalid_amount",
    "pos.error.invalid_discard_reason",
    "pos.error.invalid_discount",
    "pos.error.invalid_half",
    "pos.error.invalid_idempotency_key",
    "pos.error.invalid_quantity",
    "pos.error.math_overflow",
    "pos.error.non_cash_change_forbidden",
    "pos.error.operator_changed",
    "pos.error.operator_required",
    "pos.error.pin_required",
    "pos.error.pin_wrong",
    "pos.error.product_unavailable",
    "pos.error.session_not_open",
    "pos.error.tender_mismatch",
    "pos.error.too_many_lines",
    "pos.method.card",
    "pos.method.cash",
    "pos.method.pix",
    "pos.offline.banner_many",
    "pos.offline.banner_no_sales",
    "pos.offline.banner_one",
    "pos.offline.blocked_actions",
    "pos.offline.choose_drawer",
    "pos.offline.discard_button",
    "pos.offline.discount_blocked",
    "pos.offline.half_missing",
    "pos.offline.needs_internet",
    "pos.offline.open_in_form",
    "pos.offline.other_many",
    "pos.offline.other_one",
    "pos.offline.paid_with",
    "pos.offline.price_changed",
    "pos.offline.price_changed_detail",
    "pos.offline.price_changed_direct",
    "pos.offline.price_changed_reload",
    "pos.offline.product_missing",
    "pos.offline.queue_full",
    "pos.offline.rate_limited",
    "pos.offline.refused_other",
    "pos.offline.reload_page",
    "pos.offline.remove_from_list",
    "pos.offline.reregister",
    "pos.offline.restored_notice",
    "pos.offline.sale_discarded",
    "pos.offline.send_other_drawer",
    "pos.offline.sent_many",
    "pos.offline.sent_one",
    "pos.offline.session_ended",
    "pos.offline.sold_time",
    "pos.offline.storage_unavailable",
    "pos.offline.switch_blocked",
    "pos.offline.unknown_item",
    "pos.offline.unknown_many",
    "pos.offline.unknown_one",
    "pos.offline.waiting_many",
    "pos.offline.waiting_one",
    "pos.pin.dialog_operator_changed",
    "pos.pin.dialog_operator_changed_reload",
    "pos.pin.locked_body",
    "pos.pin.switch_cart_confirm",
    "pos.receipt.change",
    "pos.receipt.total",
];

pub fn terminal_texts(catalog: &Catalog, locale: Locale) -> Value {
    let mut map = Map::with_capacity(TERMINAL_TEXT_KEYS.len());
    for key in TERMINAL_TEXT_KEYS {
        map.insert(
            (*key).to_owned(),
            Value::String(catalog.t(locale, key).to_owned()),
        );
    }
    Value::Object(map)
}
