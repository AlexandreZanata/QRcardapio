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
use crate::domain::loyalty::growth::{
    format_day_month, format_multiplier_bps, format_statement_reason,
};
use crate::domain::loyalty::{EntryKind, RewardKind, is_valid_card_token};
use crate::error::{AppError, AppResult};
use crate::http::handlers::delivery::api::enforce_same_origin;
use crate::http::middleware::auth::ClientIp;
use crate::http::middleware::locale::RequestLocale;
use crate::i18n::pick_localized_text;
use crate::rendering::loyalty_card::{
    CardCouponView, CardEntryView, CardRewardView, IssuedCouponView, LoyaltyCardTemplate,
    format_card_date, format_card_timestamp, format_coupon_label,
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
) -> AppResult<Response> {
    if state.rate_limiters.loyalty_card_ip.check_key(&ip).is_err() {
        return Err(AppError::RateLimited);
    }
    render_card(&state, locale, &token, None, false, None, StatusCode::OK).await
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

    let tier_summary = data.tier_status.map(|s| {
        let current_name = s
            .current
            .as_ref()
            .map(|t| t.localized_name(locale).to_owned());
        let current_multiplier = s
            .current
            .as_ref()
            .map(|t| format_multiplier_bps(t.multiplier_bps, locale));
        let next_name = s.next.as_ref().map(|t| t.localized_name(locale).to_owned());
        let next_multiplier = s
            .next
            .as_ref()
            .map(|t| format_multiplier_bps(t.multiplier_bps, locale));
        let is_top_tier = s.current.is_some() && s.next.is_none();
        crate::rendering::loyalty::WalletTierSummaryView {
            current_name,
            current_multiplier,
            period_points: s.period_points,
            period_days: s.period_days,
            next_name,
            next_multiplier,
            missing_for_next: s.missing_for_next,
            is_top_tier,
        }
    });
    let birthday_display = data
        .birthday
        .map(|(day, month)| format_day_month(day, month, locale));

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
        birthday_display,
        birthday_bonus_points: data.birthday_bonus_points,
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
