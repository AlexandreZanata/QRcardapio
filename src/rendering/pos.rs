//! Askama view models for QR POS dashboard, closing report, receipts, tickets, and stock.

use askama::Template;

use super::PageMeta;
use super::pos_terminal::{
    PosOperatorBarView, PosOperatorEventView, PosPinOperatorOption, PosPinSummaryView,
};
use crate::application::pos::access::PosStaffAccess;
use crate::application::pos::receipts::{ReceiptLineSnapshot, ReceiptTenderSnapshot};

pub struct PosHalfOption {
    /// Product id, or `product:variation` when the product has variations.
    pub id: String,
    pub name: String,
}

pub struct PosProductOption {
    /// Product id, or `product:variation` when the product has variations.
    pub id: String,
    pub name: String,
    pub price_centavos: i64,
    /// Ids of its add-on groups, separated by spaces.
    pub addon_groups: String,
}

pub struct PosAddonGroupView {
    pub id: String,
    pub name: String,
    pub min_select: i64,
    pub max_select: i64,
    pub rule_key: Option<&'static str>,
    pub options: Vec<PosAddonOptionView>,
}

pub struct PosAddonOptionView {
    pub id: String,
    pub name: String,
    pub price_centavos: i64,
}

pub struct PosRegisterView {
    pub id: String,
    pub name: String,
    pub is_active: bool,
}

pub struct PosOperatorRowView {
    pub id: String,
    pub email: String,
    pub member_role: String,
    pub display_code: String,
    pub is_active: bool,
    pub has_pin: bool,
    pub is_pin_locked: bool,
}

pub struct PosEligibleMemberView {
    pub account_id: String,
    pub email: String,
    pub member_role: String,
    /// The role in each language: the text of an `<option>` cannot hold a translated element.
    pub role_pt: String,
    pub role_en: String,
    pub role_es: String,
}

pub struct PosSessionCardView {
    pub id: String,
    pub register_name: String,
    pub opened_by_code: String,
    pub state: String,
    pub state_key: String,
    pub version: i64,
    pub business_date: String,
    pub opening_float_centavos: i64,
    pub opened_at: String,
}

pub struct PosSaleRowView {
    pub order_id: String,
    pub order_number: i64,
    pub order_state_key: String,
    pub order_version: i64,
    pub operator_code: String,
    pub total_centavos: i64,
    /// Remaining amount as the refund field shows it (`29,90`).
    pub remaining_refundable: String,
    pub payment_version: i64,
    pub can_advance: bool,
    pub can_cancel: bool,
    pub can_refund: bool,
    pub sale_receipt_id: String,
    pub sale_receipt_number: i64,
    pub cancel_receipt_id: String,
    /// Local clock time (`HH:MM`) when the sale was made offline, or empty otherwise.
    pub offline_sold_clock: String,
}

pub struct PosMovementView {
    pub kind_key: String,
    pub operator_code: String,
    pub amount_centavos: i64,
    pub reason: String,
    pub is_outflow: bool,
}

/// Expected, counted and difference of one payment method, with their labels.
pub struct PosMethodView {
    pub expected_key: String,
    pub counted_key: String,
    pub difference_key: String,
    pub expected_centavos: i64,
    pub counted_centavos: Option<i64>,
    pub difference_centavos: Option<i64>,
}

pub struct PosSummaryView {
    pub opening_float_centavos: i64,
    pub supplies_centavos: i64,
    pub withdrawals_centavos: i64,
    pub cash_gross_centavos: i64,
    pub cash_change_centavos: i64,
    pub cash_refunds_centavos: i64,
    pub cash: PosMethodView,
    pub pix: PosMethodView,
    pub card: PosMethodView,
    pub sales_count: i64,
    pub gross_sales_centavos: i64,
    pub discount_total_centavos: i64,
    pub refunds_total_centavos: i64,
}

impl PosSummaryView {
    #[must_use]
    pub const fn methods(&self) -> [&PosMethodView; 3] {
        [&self.cash, &self.pix, &self.card]
    }
}

pub struct PosTableBillView {
    pub table_session_id: String,
    /// What the bill brought when it was attributed, without what was still to be paid.
    pub received_centavos: i64,
}

/// Payment or refund of one order, for the lists of the closing.
pub struct PosOrderAmountView {
    pub order_number: i64,
    pub method_key: String,
    pub amount_centavos: i64,
}

pub struct PosStockItemView {
    pub id: String,
    pub name: String,
    pub unit: String,
    pub product_name: String,
    pub balance_units: i64,
    pub low_stock_threshold: i64,
    pub is_low: bool,
    pub movement_key: String,
}

pub struct PosStockMovementView {
    pub item_name: String,
    pub kind_key: String,
    pub delta_units: i64,
    pub reason: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "dashboard/pos/counter.html")]
pub struct PosCounterTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub pos_token: String,
    pub establishment_id: String,
    pub operator_bar: PosOperatorBarView,
    pub pin_operators: Vec<PosPinOperatorOption>,
    pub pin_summary: PosPinSummaryView,
    pub operator_events: Vec<PosOperatorEventView>,
    pub discount_threshold_bps: i64,
    pub terminal_data_json: String,
    pub access: PosStaffAccess,
    pub discount_threshold: String,
    pub withdrawal_threshold: String,
    pub default_printer_width: String,
    pub needs_manager_auth: bool,
    pub has_actor_operator: bool,
    pub registers: Vec<PosRegisterView>,
    pub operators: Vec<PosOperatorRowView>,
    pub eligible_members: Vec<PosEligibleMemberView>,
    pub open_sessions: Vec<PosSessionCardView>,
    pub recent_sessions: Vec<PosSessionCardView>,
    /// Pages of closed sessions around the one shown.
    pub previous_sessions: Option<i64>,
    pub next_sessions: Option<i64>,
    pub products: Vec<PosProductOption>,
    pub half_options: Vec<PosHalfOption>,
    pub addon_groups: Vec<PosAddonGroupView>,
    pub catalog_json: String,
    pub recent_sales: Vec<PosSaleRowView>,
    pub search_query: String,
    pub idempotency_seed: String,
}

#[derive(Template)]
#[template(path = "dashboard/pos/session.html")]
pub struct PosSessionTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub pos_token: String,
    pub establishment_id: String,
    pub operator_bar: PosOperatorBarView,
    pub pin_operators: Vec<PosPinOperatorOption>,
    pub access: PosStaffAccess,
    pub needs_manager_auth: bool,
    pub session_id: String,
    /// End of the session id, printed on its receipts.
    pub session_ref: String,
    pub register_name: String,
    pub opened_by_code: String,
    pub state: String,
    pub state_key: String,
    pub version: i64,
    /// Key of the supply or withdrawal form, new on every page load.
    pub movement_key: String,
    pub business_date: String,
    pub close_notes: String,
    pub summary: PosSummaryView,
    pub movements: Vec<PosMovementView>,
    pub sales: Vec<PosSaleRowView>,
    /// Drawers that can give cash back for a sale of this session, once it is no longer open.
    pub open_sessions: Vec<PosSessionCardView>,
    pub attributed_bills: Vec<PosTableBillView>,
    pub late_payments: Vec<PosOrderAmountView>,
    pub unattributed_bills: Vec<PosTableBillView>,
    pub unattributed_payments: Vec<PosOrderAmountView>,
    pub unattributed_refunds: Vec<PosOrderAmountView>,
}

#[derive(Template)]
#[template(path = "dashboard/pos/report.html")]
pub struct PosReportTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub printer_width: String,
    pub session_id: String,
    /// End of the session id, printed on its receipts.
    pub session_ref: String,
    pub register_name: String,
    pub opened_by_code: String,
    pub state_key: String,
    pub business_date: String,
    pub close_notes: String,
    pub summary: PosSummaryView,
    pub movements: Vec<PosMovementView>,
    pub late_payments: Vec<PosOrderAmountView>,
    pub unattributed_bills: Vec<PosTableBillView>,
    pub unattributed_payments: Vec<PosOrderAmountView>,
    pub unattributed_refunds: Vec<PosOrderAmountView>,
}

#[derive(Template)]
#[template(path = "dashboard/pos/receipt.html")]
pub struct PosReceiptTemplate {
    pub page: PageMeta,
    pub csrf_token: String,
    pub pos_token: String,
    pub receipt_id: String,
    pub printer_width: String,
    pub establishment_name: String,
    pub order_number: i64,
    pub receipt_number: i64,
    pub operator_code: String,
    pub session_ref: String,
    pub kind_key: String,
    pub non_fiscal_label: String,
    pub issued_at: String,
    pub offline_sold_clock: String,
    pub is_reprint: bool,
    pub reprint_count: i64,
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub total_centavos: i64,
    pub total_change_centavos: i64,
    pub lines: Vec<ReceiptLineSnapshot>,
    pub tenders: Vec<ReceiptTenderSnapshot>,
}

#[derive(Template)]
#[template(path = "dashboard/pos/ticket.html")]
pub struct PosTicketTemplate {
    pub page: PageMeta,
    pub printer_width: String,
    pub establishment_name: String,
    pub order_number: i64,
    pub operator_code: String,
    pub issued_at: String,
    pub non_fiscal_label: String,
    pub lines: Vec<ReceiptLineSnapshot>,
}

#[derive(Template)]
#[template(path = "dashboard/pos/stock.html")]
pub struct PosStockTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub pos_token: String,
    pub operator_bar: PosOperatorBarView,
    pub pin_operators: Vec<PosPinOperatorOption>,
    pub access: PosStaffAccess,
    pub items: Vec<PosStockItemView>,
    pub products: Vec<PosProductOption>,
    pub movements: Vec<PosStockMovementView>,
    pub low_count: usize,
}
