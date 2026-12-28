use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderName, ORIGIN, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use crate::app::AppState;
use crate::application::loyalty::card as card_app;
use crate::domain::loyalty::growth::format_statement_reason;
use crate::domain::loyalty::{EntryKind, RewardKind, is_valid_card_token};
use crate::error::{AppError, AppResult};
use crate::http::handlers::delivery::api::enforce_same_origin;
use crate::http::middleware::auth::ClientIp;
use crate::http::middleware::locale::RequestLocale;
use crate::i18n::{format_price, pick_localized_text};
use crate::rendering::loyalty::build_tier_summary_view;
use crate::rendering::loyalty_card::{
    CardCouponView, CardEntryView, CardReferralView, CardRewardView, IssuedCouponView,
    LoyaltyCardTemplate, format_card_date, format_card_timestamp, format_coupon_label,
};
use crate::rendering::public_menu::generate_brand_theme_css;
use crate::rendering::{PageMeta, render_html};

const X_ROBOTS_TAG: HeaderName = HeaderName::from_static("x-robots-tag");

pub async fn card_headers(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(X_ROBOTS_TAG, HeaderValue::from_static("noindex, nofollow"));
    response
}

#[derive(Deserialize)]
pub struct CardRedeemForm {
    reward_id: String,
    form_key: String,
    #[serde(default)]
    confirm: String,
}

#[derive(Deserialize)]
pub struct CardLangQuery {
    #[serde(default)]
    pub(super) lang: Option<String>,
    #[serde(default)]
    pub(super) notice: Option<String>,
}

/// Redirects accidental GET requests on `/f/{token}/redeem` back to the card page.
pub async fn redeem_get_redirect(
    Path(token): Path<String>,
    Query(query): Query<CardLangQuery>,
) -> AppResult<Response> {
    if !is_valid_card_token(&token) {
        return Err(AppError::NotFound("loyalty_card.error.not_found"));
    }
    let target = match query.lang.as_deref() {
        Some(lang @ ("pt-BR" | "en" | "es")) => format!("/f/{token}?lang={lang}"),
        _ => format!("/f/{token}"),
    };
    Ok(Redirect::to(&target).into_response())
}

/// Allows literal `Origin: null` from our `no-referrer` card form when `Sec-Fetch-Site` is
/// `same-origin` or absent (older browsers), while refusing `cross-site`, `same-site` and any
/// other value. All other origins go through the strict `enforce_same_origin` check.
pub(super) fn enforce_card_same_origin(
    headers: &HeaderMap,
    public_base_url: &str,
) -> Result<(), AppError> {
    if headers.get_all(ORIGIN).iter().count() > 1
        || headers.get_all("sec-fetch-site").iter().count() > 1
    {
        return Err(AppError::Forbidden("error.forbidden"));
    }
    if let Some(origin) = headers.get(ORIGIN)
        && origin.to_str().ok().map(str::trim) == Some("null")
    {
        return match headers.get("sec-fetch-site") {
            None => Ok(()),
            Some(sfs)
                if sfs
                    .to_str()
                    .ok()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("same-origin")) =>
            {
                Ok(())
            }
            Some(_) => Err(AppError::Forbidden("error.forbidden")),
        };
    }
    enforce_same_origin(headers, public_base_url)
}

pub async fn card_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    Query(query): Query<CardLangQuery>,
) -> AppResult<Response> {
    if state.rate_limiters.loyalty_card_ip.check_key(&ip).is_err() {
        return Err(AppError::RateLimited);
    }
    let notice_key = match query.notice.as_deref() {
        Some("birthday_saved") => Some("loyalty.flash.birthday_saved"),
        Some("birthday_removed") => Some("loyalty.flash.birthday_removed"),
        _ => None,
    };
    render_card(
        &state,
        locale,
        &token,
        notice_key,
        false,
        None,
        StatusCode::OK,
    )
    .await
}

pub async fn card_theme_css(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
) -> AppResult<Response> {
    if state.rate_limiters.loyalty_card_ip.check_key(&ip).is_err() {
        return Err(AppError::RateLimited);
    }
    let accent = card_app::resolve_card_theme(&state.pool, &token).await?;
    let (_name, bytes) = generate_brand_theme_css(&accent);
    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, "text/css; charset=utf-8")],
        bytes,
    )
        .into_response())
}

pub async fn redeem_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CardRedeemForm>,
) -> AppResult<Response> {
    if state
        .rate_limiters
        .loyalty_card_redeem_ip
        .check_key(&ip)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    enforce_card_same_origin(&headers, &state.config.public_base_url)?;
    let confirmed = matches!(form.confirm.as_str(), "1" | "on" | "true" | "yes");

    match card_app::redeem_from_card(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &token,
        &form.reward_id,
        &form.form_key,
        confirmed,
    )
    .await
    {
        Ok(outcome) => {
            let notice_key = if outcome.result.replayed {
                "loyalty_card.notice.replayed"
            } else {
                "loyalty_card.notice.redeemed"
            };
            let issued_coupon = outcome.result.one_time_code.map(|code| {
                let storefront_coupon_url = outcome
                    .storefront_slug
                    .as_deref()
                    .map(|slug| format!("/s/{slug}/#cupom={code}"));
                let reward_name = pick_localized_text(
                    locale,
                    &outcome.result.reward_name,
                    &outcome.result.reward_name_en,
                    &outcome.result.reward_name_es,
                )
                .to_owned();
                IssuedCouponView {
                    code,
                    reward_name,
                    coupon_label: format_coupon_label(
                        outcome.result.coupon_value_centavos,
                        outcome.result.coupon_value_bps,
                        locale,
                    ),
                    expires_on: outcome.result.expires_on,
                    storefront_coupon_url,
                }
            });
            render_card(
                &state,
                locale,
                &token,
                Some(notice_key),
                false,
                issued_coupon,
                StatusCode::OK,
            )
            .await
        }
        Err(AppError::NotFound(_)) => Err(AppError::NotFound("loyalty_card.error.not_found")),
        Err(err @ AppError::Validation(_))
        | Err(err @ AppError::Conflict(_))
        | Err(err @ AppError::Forbidden(_)) => {
            render_card(
                &state,
                locale,
                &token,
                Some(err.i18n_key()),
                true,
                None,
                err.status_code(),
            )
            .await
        }
        Err(err) => Err(err),
    }
}

pub(super) async fn render_card(
    state: &AppState,
    locale: crate::i18n::Locale,
    token: &str,
    notice_key: Option<&'static str>,
    notice_is_error: bool,
    issued_coupon: Option<IssuedCouponView>,
    status: StatusCode,
) -> AppResult<Response> {
    let data = card_app::load_card_view(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        token,
        chrono::Utc::now(),
    )
    .await?;

    let (next_expiry_date, next_expiry_points) = match data.next_expiry {
        Some(exp) => (Some(format_card_date(&exp.date, locale)), Some(exp.points)),
        None => (None, None),
    };
    let issued_coupon = issued_coupon.map(|mut coupon| {
        coupon.expires_on = coupon.expires_on.map(|exp| format_card_date(&exp, locale));
        coupon
    });
    let storefront_url = data
        .storefront_ordering_available
        .then(|| format!("/s/{}/", data.establishment_slug));

    let rewards = data
        .rewards
        .into_iter()
        .map(|r| {
            let name = pick_localized_text(locale, &r.name, &r.name_en, &r.name_es).to_owned();
            let coupon_label =
                format_coupon_label(r.coupon_value_centavos, r.coupon_value_bps, locale);
            CardRewardView {
                id: r.id,
                name,
                cost_points: r.cost_points,
                missing_points: r.missing_points,
                is_coupon: r.kind == RewardKind::Coupon.as_str(),
                is_coupon_redeemable: r.is_coupon_redeemable,
                coupon_label,
                coupon_valid_days: r.coupon_valid_days,
                form_key: Uuid::new_v4().to_string(),
            }
        })
        .collect();

    let active_coupons = data
        .active_coupons
        .into_iter()
        .map(|c| CardCouponView {
            reward_name: pick_localized_text(
                locale,
                &c.reward_name,
                &c.reward_name_en,
                &c.reward_name_es,
            )
            .to_owned(),
            coupon_label: format_coupon_label(c.coupon_value_centavos, c.coupon_value_bps, locale),
            expires_on: format_card_date(&c.code_expires_on, locale),
        })
        .collect();

    let entries = data
        .entries
        .into_iter()
        .map(|e| {
            let kind = EntryKind::parse(&e.kind).unwrap_or(EntryKind::ManualCredit);
            let is_positive = e.points > 0;
            let label = data
                .entry_bonus_labels
                .get(&e.id)
                .map(|info| format_statement_reason(locale, &e.reason, Some(info)));
            CardEntryView {
                seq: e.seq,
                kind_key: kind.i18n_key(),
                label,
                points_display: if is_positive {
                    format!("+{}", e.points)
                } else {
                    e.points.to_string()
                },
                is_positive,
                occurred_at: format_card_timestamp(&e.occurred_at, &data.time_zone, locale),
                expires_on: e.expires_on.map(|exp| format_card_date(&exp, locale)),
            }
        })
        .collect();

    let tier_summary = data.tier_status.map(|s| build_tier_summary_view(s, locale));
    let can_save_birthday =
        data.program_active && data.module_redeem_allowed && data.birthday_bonus_points > 0;
    let referral = data.referral.map(|r| {
        let share_url = format!(
            "{}#indica={}",
            state.config.public_storefront_url(&data.establishment_slug),
            r.code
        );
        let min_opt =
            (r.min_order_centavos > 0).then(|| format_price(r.min_order_centavos, locale));
        let rule_key = match (
            r.referrer_points > 0,
            r.referred_points > 0,
            min_opt.is_some(),
        ) {
            (true, true, true) => "loyalty.card_referral_rule_both_min",
            (true, true, false) => "loyalty.card_referral_rule_both",
            (true, false, true) => "loyalty.card_referral_rule_referrer_min",
            (true, false, false) => "loyalty.card_referral_rule_referrer",
            (false, true, true) => "loyalty.card_referral_rule_referred_min",
            _ => "loyalty.card_referral_rule_referred",
        };
        let mut rule_text = state
            .catalog
            .t(locale, rule_key)
            .replace("{referrer}", &r.referrer_points.to_string())
            .replace("{referred}", &r.referred_points.to_string());
        if let Some(min_str) = min_opt.as_deref() {
            rule_text = rule_text.replace("{min}", min_str);
        }
        let count_text = match r.rewarded_count {
            0 => state
                .catalog
                .t(locale, "loyalty.card_referral_count_zero")
                .to_owned(),
            1 => state
                .catalog
                .t(locale, "loyalty.card_referral_count_one")
                .to_owned(),
            n => state
                .catalog
                .t(locale, "loyalty.card_referral_count_other")
                .replace("{count}", &n.to_string()),
        };
        let share_text = rule_text.clone();
        CardReferralView {
            share_url,
            rule_text,
            share_text,
            count_text,
        }
    });

    let tpl = LoyaltyCardTemplate {
        page: PageMeta::new(locale, "loyalty_card.title", None),
        card_token: token.to_owned(),
        theme_css_href: format!("/f/{token}/theme.css"),
        lang_pt_url: format!("/f/{token}?lang=pt-BR"),
        lang_en_url: format!("/f/{token}?lang=en"),
        lang_es_url: format!("/f/{token}?lang=es"),
        establishment_name: data.establishment_name,
        storefront_url,
        switcher_label: state.catalog.t(locale, "lang.switcher_label").to_owned(),
        balance_points: data.balance_points,
        next_expiry_date,
        next_expiry_points,
        tier_summary,
        has_birthday: data.has_birthday,
        can_save_birthday,
        birthday_bonus_points: data.birthday_bonus_points,
        referral,
        can_redeem: data.can_redeem,
        program_active: data.program_active,
        module_redeem_allowed: data.module_redeem_allowed,
        daily_remaining: data.daily_remaining,
        notice_key,
        notice_is_error,
        issued_coupon,
        active_coupons,
        rewards,
        entries,
    };
    render_html(&tpl, status)
}
