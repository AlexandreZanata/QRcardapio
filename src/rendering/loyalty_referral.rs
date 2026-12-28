use askama::Template;

use super::PageMeta;

pub struct ReferralSettingsView {
    pub is_enabled: bool,
    pub referrer_points: i64,
    pub referred_points: i64,
    pub min_order_input: String,
    pub monthly_limit: i64,
    pub summary_key: &'static str,
    pub summary_args: String,
    pub summary_text: String,
}

pub struct ReferralListItemView {
    pub created_display: String,
    pub referrer_name: Option<String>,
    pub referred_name: Option<String>,
    pub state_key: &'static str,
    pub referrer_points: i64,
    pub referred_points: i64,
}

#[derive(Template)]
#[template(path = "dashboard/loyalty/referrals.html")]
pub struct LoyaltyReferralsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_configure: bool,
    pub items: Vec<ReferralListItemView>,
    pub previous_page: Option<i64>,
    pub next_page: Option<i64>,
}
