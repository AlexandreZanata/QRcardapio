use askama::Template;

use super::PageMeta;

pub struct CustomDomainView {
    pub id: String,
    pub hostname: String,
    pub verification_token: String,
    pub verification_url: String,
    pub txt_name: String,
    pub txt_value: String,
    pub status: String,
    pub status_key: &'static str,
    pub badge_class: &'static str,
    pub last_check_error: Option<String>,
    /// No visit has reached the platform through this hostname yet.
    pub awaiting_traffic: bool,
}

#[derive(Template)]
#[template(path = "dashboard/domains.html")]
pub struct DomainsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub domains: Vec<CustomDomainView>,
    /// Address the owner points a verified domain to.
    pub target_ipv4: Option<String>,
    pub is_published: bool,
}
