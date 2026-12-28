use askama::Template;

use super::PageMeta;

pub struct WalletCardView {
    pub id: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub balance_points: i64,
    pub is_closed: bool,
    pub opened_at: String,
}

pub struct CustomerOptionView {
    pub id: String,
    pub name: String,
    pub phone: String,
}

pub struct LedgerEntryView {
    pub id: String,
    pub wallet_id: String,
    pub seq: i64,
    pub kind_key: &'static str,
    pub points_display: String,
    pub abs_points: i64,
    pub is_positive: bool,
    pub reason: String,
    pub expires_on: Option<String>,
    pub occurred_at: String,
    pub reversible: bool,
}

pub struct RewardView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub cost_points: i64,
    pub coupon_label: Option<String>,
    pub coupon_valid_days: i64,
    pub is_active: bool,
}

pub struct ActiveCardLinkView {
    pub created_at: String,
}

pub struct IssuedCardLinkView {
    pub url: String,
    pub qr_svg: String,
}

pub struct CampaignView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub benefit_label: String,
    pub weekdays_label: String,
    pub starts_on: String,
    pub ends_on: String,
    pub is_active: bool,
}

pub struct TierView {
    pub id: String,
    pub name_pt: String,
    pub name_en: String,
    pub name_es: String,
    pub display_name: String,
    pub min_points: i64,
    pub multiplier_display: String,
    pub multiplier_input: String,
}

pub struct WalletTierSummaryView {
    pub current_name: Option<String>,
    pub current_multiplier: Option<String>,
    pub period_points: i64,
    pub period_days: i64,
    pub next_name: Option<String>,
    pub next_multiplier: Option<String>,
    pub missing_for_next: i64,
    pub is_top_tier: bool,
}

pub struct BirthdayView {
    pub day: i64,
    pub month: i64,
    pub display: String,
}

pub struct UpcomingBirthdayView {
    pub wallet_id: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub date_display: String,
}

pub struct RedemptionView {
    pub id: String,
    pub reward_name: String,
    pub cost_points: i64,
    pub code_expires_on: Option<String>,
    pub status: &'static str,
    pub order_number: Option<i64>,
    pub order_business_date: Option<String>,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "dashboard/loyalty/board.html")]
pub struct LoyaltyBoardTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_credit: bool,
    pub can_revoke_card: bool,
    pub can_debit: bool,
    pub can_reverse: bool,
    pub can_configure: bool,
    pub can_export: bool,
    pub search_query: String,
    pub program_active: bool,
    pub points_per_real: i64,
    pub expiration_days: i64,
    pub wallet_count: usize,
    pub total_balance_points: i64,
    pub reward_count: usize,
    pub wallets: Vec<WalletCardView>,
    pub customers: Vec<CustomerOptionView>,
    pub upcoming_birthdays: Vec<UpcomingBirthdayView>,
    pub recent_entries: Vec<LedgerEntryView>,
}

#[derive(Template)]
#[template(path = "dashboard/loyalty/wallet.html")]
pub struct LoyaltyWalletTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_credit: bool,
    pub can_revoke_card: bool,
    pub can_debit: bool,
    pub can_reverse: bool,
    pub can_redeem: bool,
    pub wallet: WalletCardView,
    pub one_time_code: Option<String>,
    pub active_card_link: Option<ActiveCardLinkView>,
    pub issued_card_link: Option<IssuedCardLinkView>,
    pub tier_summary: Option<WalletTierSummaryView>,
    pub birthday: Option<BirthdayView>,
    pub entries: Vec<LedgerEntryView>,
    pub rewards: Vec<RewardView>,
    pub redemptions: Vec<RedemptionView>,
}

#[derive(Template)]
#[template(path = "dashboard/loyalty/program.html")]
pub struct LoyaltyProgramTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_configure: bool,
    pub rule_version: i64,
    pub points_per_real: i64,
    pub min_eligible_centavos: i64,
    pub expiration_days: i64,
    pub daily_manual_cap_points: i64,
    pub status: String,
    pub tier_period_days: i64,
    pub birthday_bonus_points: i64,
    pub can_add_tier: bool,
    pub tiers: Vec<TierView>,
    pub rewards: Vec<RewardView>,
    pub campaigns: Vec<CampaignView>,
}
