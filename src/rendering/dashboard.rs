use askama::Template;

use super::PageMeta;
use super::journey::JourneyPlan;
use super::usage::{OcrMeterView, StorageMeterView};

#[derive(Template)]
#[template(path = "dashboard/onboarding.html")]
pub struct OnboardingTemplate {
    pub google_enabled: bool,
    pub page: PageMeta,
    pub csrf_token: String,
    pub plan_choice: Option<JourneyPlan>,
    pub continuation_suffix: String,
    pub base_host: String,
    pub name_value: String,
    pub slug_value: String,
    pub description_value: String,
    pub accent_color: String,
    pub error_key: Option<String>,
}

#[derive(Template)]
#[template(path = "dashboard/overview.html")]
pub struct OverviewTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub slug: String,
    pub public_url: String,
    pub is_published: bool,
    pub has_unpublished_changes: bool,
    pub published_version: i64,
    pub last_published_at: Option<String>,
    pub category_count: usize,
    pub product_count: usize,
    pub billing_enabled: bool,
    pub can_view_billing: bool,
    pub can_manage_menu: bool,
    pub can_publish: bool,
    pub delivery: crate::application::delivery::access::StaffAccess,
    pub tables: crate::application::tables::access::TablesStaffAccess,
    pub kitchen: crate::application::kitchen::access::KitchenStaffAccess,
    pub fleet: crate::application::fleet::access::FleetStaffAccess,
    pub loyalty: crate::application::loyalty::access::LoyaltyStaffAccess,
    pub analytics: crate::application::analytics::access::AnalyticsAccess,
    pub analytics_alerts: Vec<crate::rendering::analytics::insights::AnalyticsAlertView>,
    pub pos: crate::application::pos::access::PosStaffAccess,
    pub connect: crate::application::connect::access::ConnectStaffAccess,
}

#[derive(Template)]
#[template(path = "dashboard/settings.html")]
pub struct SettingsTemplate {
    pub google_enabled: bool,
    pub mcp_enabled: bool,
    pub can_configure_domains: bool,
    pub can_export_data: bool,
    pub notifications_enabled: bool,
    pub can_view_audit: bool,
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub base_host: String,
    pub name_value: String,
    pub slug_value: String,
    pub slug_locked: bool,
    pub description_value: String,
    pub description_en: String,
    pub description_es: String,
    pub accent_color: String,
    pub logo_url: Option<String>,
    pub cover_url: Option<String>,
    pub google_maps_url: String,
    pub google_review_url: String,
    pub show_hours: bool,
    pub show_service_modes: bool,
    pub show_address: bool,
    pub street: String,
    pub street_number: String,
    pub complement: String,
    pub neighborhood: String,
    pub city: String,
    pub uf: String,
    pub cep: String,
    pub federal_units: [&'static str; 27],
    pub has_weekly_hours: bool,
    pub has_service_modes: bool,
    /// Address field and message of each field to correct, in the order of the form.
    pub address_errors: Vec<(&'static str, &'static str)>,
    pub menu_info_error_key: Option<String>,
    pub storage: StorageMeterView,
    pub ocr: OcrMeterView,
    pub error_key: Option<String>,
}

impl SettingsTemplate {
    pub fn address_error(&self, field: &str) -> Option<&'static str> {
        let error = self.address_errors.iter().find(|(name, _)| *name == field);
        error.map(|(_, key)| *key)
    }

    pub fn is_first_address_error(&self, field: &str) -> bool {
        self.address_errors
            .first()
            .is_some_and(|(name, _)| *name == field)
    }
}
