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
    pub products: Vec<(String, String, String)>,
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
    pub order_total: Option<String>,
}
