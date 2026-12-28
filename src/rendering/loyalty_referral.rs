use askama::Template;

use super::PageMeta;
use super::loyalty_card::CardReferralView;
use crate::application::loyalty::card::CardReferralData;
use crate::i18n::{Catalog, Locale, format_price};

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
    pub totals_text: String,
    pub totals_args: String,
    pub previous_page: Option<i64>,
    pub next_page: Option<i64>,
}

/// The "invite friends" block of a card. The rule speaks to the owner of the card and the shared
/// text speaks to the friend, so neither is promised the points of the other.
pub fn card_referral_view(
    data: &CardReferralData,
    store_name: &str,
    store_url: &str,
    locale: Locale,
) -> CardReferralView {
    let cat = Catalog::global();
    let min = (data.min_order_centavos > 0).then(|| format_price(data.min_order_centavos, locale));
    let rule_key = match (
        data.referrer_points > 0,
        data.referred_points > 0,
        min.is_some(),
    ) {
        (true, true, true) => "loyalty.card_referral_rule_both_min",
        (true, true, false) => "loyalty.card_referral_rule_both",
        (true, false, true) => "loyalty.card_referral_rule_referrer_min",
        (true, false, false) => "loyalty.card_referral_rule_referrer",
        (false, _, true) => "loyalty.card_referral_rule_referred_min",
        (false, _, false) => "loyalty.card_referral_rule_referred",
    };
    let share_key = match (data.referred_points > 0, min.is_some()) {
        (true, true) => "loyalty.card_referral_share_points_min",
        (true, false) => "loyalty.card_referral_share_points",
        (false, _) => "loyalty.card_referral_share_plain",
    };
    let fill = |key: &'static str| {
        cat.t(locale, key)
            .replace("{referrer}", &data.referrer_points.to_string())
            .replace("{referred}", &data.referred_points.to_string())
            .replace("{min}", min.as_deref().unwrap_or_default())
    };
    let counted = |one: &'static str, other: &'static str, name: &str, count: i64| {
        cat.t(locale, if count == 1 { one } else { other })
            .replace(name, &count.to_string())
    };
    CardReferralView {
        share_url: format!("{store_url}#indica={}", data.code),
        rule_text: fill(rule_key),
        limit_text: (data.referrer_points > 0).then(|| {
            counted(
                "loyalty.card_referral_limit_one",
                "loyalty.card_referral_limit_other",
                "{limit}",
                data.monthly_limit,
            )
        }),
        share_text: fill(share_key).replace("{store}", store_name),
        count_text: if data.rewarded_count == 0 {
            cat.t(locale, "loyalty.card_referral_count_zero").to_owned()
        } else {
            counted(
                "loyalty.card_referral_count_one",
                "loyalty.card_referral_count_other",
                "{count}",
                data.rewarded_count,
            )
        },
    }
}
