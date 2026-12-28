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
    pub benefit_comma: String,
    pub benefit_dot: String,
    pub weekdays_label: String,
    pub weekdays_pt: String,
    pub weekdays_en: String,
    pub weekdays_es: String,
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
    pub current_benefit_args: String,
    pub current_benefit_text: String,
    pub period_points_key: &'static str,
    pub period_points_args: String,
    pub period_points_text: String,
    pub next_name: Option<String>,
    pub next_multiplier: Option<String>,
    pub missing_key: &'static str,
    pub missing_args: String,
    pub missing_text: String,
    pub is_top_tier: bool,
}

pub fn build_tier_summary_view(
    status: crate::domain::loyalty::growth::TierStatus,
    locale: crate::i18n::Locale,
) -> WalletTierSummaryView {
    use crate::domain::loyalty::growth::format_multiplier_bps;
    let cat = crate::i18n::Catalog::global();
    let current_name = status
        .current
        .as_ref()
        .map(|t| t.localized_name(locale).to_owned());
    let current_multiplier = status
        .current
        .as_ref()
        .map(|t| format_multiplier_bps(t.multiplier_bps, locale));
    let (current_benefit_args, current_benefit_text) = match current_multiplier.as_deref() {
        Some(mult) => (
            serde_json::json!({ "multiplier": mult }).to_string(),
            cat.t(locale, "loyalty.tiers.multiplier_benefit")
                .replace("{multiplier}", mult),
        ),
        None => (String::new(), String::new()),
    };
    let period_points_key = if status.period_points == 1 {
        "loyalty.tiers.period_points_one"
    } else {
        "loyalty.tiers.period_points"
    };
    let period_points_args =
        serde_json::json!({ "points": status.period_points, "days": status.period_days })
            .to_string();
    let period_points_text = cat
        .t(locale, period_points_key)
        .replace("{points}", &status.period_points.to_string())
        .replace("{days}", &status.period_days.to_string());
    let next_name = status
        .next
        .as_ref()
        .map(|t| t.localized_name(locale).to_owned());
    let next_multiplier = status
        .next
        .as_ref()
        .map(|t| format_multiplier_bps(t.multiplier_bps, locale));
    let missing_key = if status.missing_for_next == 1 {
        "loyalty.tiers.missing_one"
    } else {
        "loyalty.tiers.missing_other"
    };
    let (missing_args, missing_text) = match (next_name.as_deref(), next_multiplier.as_deref()) {
        (Some(next), Some(nmult)) => (
            serde_json::json!({
                "points": status.missing_for_next,
                "tier": next,
                "multiplier": nmult,
            })
            .to_string(),
            cat.t(locale, missing_key)
                .replace("{points}", &status.missing_for_next.to_string())
                .replace("{tier}", next)
                .replace("{multiplier}", nmult),
        ),
        _ => (String::new(), String::new()),
    };
    let is_top_tier = status.current.is_some() && status.next.is_none();
    WalletTierSummaryView {
        current_name,
        current_multiplier,
        current_benefit_args,
        current_benefit_text,
        period_points_key,
        period_points_args,
        period_points_text,
        next_name,
        next_multiplier,
        missing_key,
        missing_args,
        missing_text,
        is_top_tier,
    }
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
    pub min_eligible_input: String,
    pub expiration_days: i64,
    pub daily_manual_cap_points: i64,
    pub status: String,
    pub tier_period_days: i64,
    pub birthday_bonus_points: i64,
    pub referral: super::loyalty_referral::ReferralSettingsView,
    pub can_add_tier: bool,
    pub tiers: Vec<TierView>,
    pub rewards: Vec<RewardView>,
    pub campaigns: Vec<CampaignView>,
}
