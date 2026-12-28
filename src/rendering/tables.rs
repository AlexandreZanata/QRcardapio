use askama::Template;

use super::PageMeta;
use crate::domain::tables::{TableRecord, TableSettings};
use crate::infrastructure::database::queries::table_tabs::WaiterCallRow;
use crate::infrastructure::database::queries::tables::StaffMemberRow;

pub struct BoardTableCard {
    pub id: String,
    pub label: String,
    pub area: String,
    pub capacity: i64,
    pub is_active: bool,
    pub session_id: Option<String>,
    pub session_state: Option<String>,
    pub join_code: Option<String>,
    pub open_calls: i64,
}

pub struct TableTicketAddonView {
    pub name: String,
    pub quantity: i64,
}

pub struct TableTicketLineView {
    pub quantity: i64,
    pub name: String,
    pub variation_name: Option<String>,
    pub halves: Vec<String>,
    pub addons: Vec<TableTicketAddonView>,
    pub note: String,
}

pub struct TableTicketView {
    pub order_id: String,
    pub session_id: String,
    pub order_number: i64,
    pub table_label: String,
    pub tab_label: String,
    pub placed_label: String,
    pub order_note: String,
    pub print_count: i64,
    pub next_copy: i64,
    pub is_copy: bool,
    pub lines: Vec<TableTicketLineView>,
}

#[derive(Template)]
#[template(path = "dashboard/tables/ticket.html")]
pub struct TableOrderTicketTemplate {
    pub page: PageMeta,
    pub csrf_token: String,
    pub establishment_name: String,
    pub printer_width: String,
    pub ticket: TableTicketView,
}

#[derive(Template)]
#[template(path = "dashboard/tables/tickets.html")]
pub struct TablesTicketsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub printer_width: String,
    pub unprinted: Vec<TableTicketView>,
    pub printed: Vec<TableTicketView>,
    pub mark_all_entries: Vec<String>,
}

#[derive(Template)]
#[template(path = "dashboard/tables/board.html")]
pub struct TablesBoardTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub tables: Vec<BoardTableCard>,
    pub can_manage_settings: bool,
    pub notifications_enabled: bool,
    pub catalog_missing: bool,
    pub catalog_outdated: bool,
}

#[derive(Template)]
#[template(path = "dashboard/tables/settings.html")]
pub struct TablesSettingsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub settings: TableSettings,
    pub tables: Vec<TableRecord>,
    pub staff: Vec<StaffMemberRow>,
    pub snapshot_version: Option<i64>,
    pub catalog_outdated: bool,
    pub public_base_url: String,
}

pub struct TabView {
    pub id: String,
    pub label: String,
    pub total: String,
}

pub struct EffectiveItemView {
    pub order_item_id: String,
    pub item_name: String,
    pub tab_id: String,
    pub tab_label: String,
    pub quantity: i64,
    pub total: String,
}

pub struct SessionOrderView {
    pub order_id: String,
    pub order_number: i64,
    pub state: String,
    pub version: i64,
    pub total: String,
    pub payment_id: Option<String>,
    pub payment_state: Option<String>,
    pub payment_version: Option<i64>,
}

pub struct SplitView {
    pub split_mode: String,
    pub total: String,
    pub parts_json: String,
    pub created_at: String,
}

pub struct TableStaffProductOption {
    pub value: String,
    pub label: String,
    pub price_centavos: i64,
    pub addon_groups: String,
    pub half_and_half: bool,
}

pub struct TableStaffAddonOption {
    pub id: String,
    pub name: String,
    pub price_centavos: i64,
    pub price_label: String,
    pub max_quantity: i64,
}

pub struct TableStaffAddonGroup {
    pub id: String,
    pub name: String,
    pub min_select: i64,
    pub max_select: i64,
    pub rule_key: Option<&'static str>,
    pub options: Vec<TableStaffAddonOption>,
}

pub struct TableStaffHalfOption {
    pub value: String,
    pub label: String,
}

#[derive(Template)]
#[template(path = "dashboard/tables/session.html")]
pub struct TablesSessionTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub session_id: String,
    pub table_label: String,
    pub state: String,
    pub is_open: bool,
    pub join_code: Option<String>,
    pub items_total: String,
    pub paid_total: String,
    pub remaining_total: String,
    pub has_unsettled_balance: bool,
    pub can_override_close: bool,
    /// Joining, moving and opening tabs belong to who runs the table, not to the cashier.
    pub can_manage_session: bool,
    pub tabs: Vec<TabView>,
    pub items: Vec<EffectiveItemView>,
    pub orders: Vec<SessionOrderView>,
    pub calls: Vec<WaiterCallRow>,
    pub splits: Vec<SplitView>,
    pub transfer_targets: Vec<(String, String, String)>,
    pub free_tables: Vec<(String, String)>,
    pub products: Vec<TableStaffProductOption>,
    pub addon_groups: Vec<TableStaffAddonGroup>,
    pub half_options: Vec<TableStaffHalfOption>,
    pub catalog_version: Option<i64>,
    pub staff_catalog_json: String,
    pub idempotency_seed: String,
}

#[derive(Template)]
#[template(path = "dashboard/tables/print_qr.html")]
pub struct TablePrintQrTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub table_label: String,
    pub public_url: String,
    pub qr_svg: String,
}

pub struct PublicTableProduct {
    pub id: String,
    pub name: String,
    pub price: String,
    pub has_variations: bool,
    pub half_and_half: bool,
}

#[derive(Template)]
#[template(path = "tables/public_table.html")]
pub struct PublicTableTemplate {
    pub page: PageMeta,
    pub table_token: String,
    pub establishment_name: String,
    pub menu_url: Option<String>,
    pub table_label: String,
    pub available: bool,
    pub admitted: bool,
    pub session_id: Option<String>,
    pub default_tab_id: Option<String>,
    pub catalog_version: Option<i64>,
    pub products: Vec<PublicTableProduct>,
    pub catalog_json: String,
    pub i18n_json: String,
    pub order_total: Option<String>,
}
