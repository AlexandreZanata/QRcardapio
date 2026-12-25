use askama::Template;

use super::PageMeta;

pub struct UnitCardView {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub role: String,
    pub is_active: bool,
    pub is_published: bool,
    pub has_unpublished_changes: bool,
    pub published_version: i64,
    pub category_count: i64,
    pub product_count: i64,
}

#[derive(Template)]
#[template(path = "dashboard/units.html")]
pub struct UnitsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub default_accent_color: &'static str,
    pub can_add_unit: bool,
    pub can_copy_menu: bool,
    /// One-time key: the same rendered form copies the menu only once.
    pub copy_key: String,
    pub units: Vec<UnitCardView>,
    pub owned_units: Vec<UnitCardView>,
}
