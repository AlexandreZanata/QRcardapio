use axum::Form;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::api::enforce_same_origin;
use crate::app::AppState;
use crate::application::delivery::ratings as rating_app;
use crate::domain::account::AccountRole;
use crate::domain::delivery::ratings::RatingFilter;
use crate::domain::establishment::Slug;
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{ClientIp, TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::{Catalog, Locale};
use crate::rendering::delivery_ratings::{
    DeliveryRatingsTemplate, RatingItemView, RatingStarBarView,
};
use crate::rendering::loyalty_card::{format_card_date, format_card_timestamp};
use crate::rendering::{PageMeta, render_html};

const RATINGS_PATH: &str = "/dashboard/delivery/ratings";

#[derive(Deserialize)]
pub struct SubmitRatingBody {
    pub cancel_token: String,
    pub stars: i64,
    #[serde(default)]
    pub comment: String,
}

#[derive(Serialize)]
struct RatingResponseBody {
    stars: i64,
    comment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replied_at: Option<String>,
    created_at: String,
}

#[derive(Deserialize)]
pub struct RatingsFilterQuery {
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub page: Option<String>,
}

#[derive(Deserialize)]
pub struct ReplyForm {
    pub _csrf: String,
    pub reply: String,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub page: String,
}

#[derive(Deserialize)]
pub struct HideForm {
    pub _csrf: String,
    pub hidden: String,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub page: String,
}

pub async fn post_rating(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ClientIp(ip): ClientIp,
    Path((slug, order_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if Slug::validate_existing(&slug).is_err() {
        return json_err(locale, &AppError::NotFound("delivery.storefront_not_found"));
    }
    if let Err(err) = enforce_same_origin(&headers, &state.config.public_base_url) {
        return json_err(locale, &err);
    }
    if state
        .rate_limiters
        .delivery_rating_ip
        .check_key(&ip)
        .is_err()
    {
        return json_err(locale, &AppError::RateLimited);
    }
    let ct_ok = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("application/json"));
    let Some(payload) = ct_ok
        .then(|| serde_json::from_slice::<SubmitRatingBody>(&body).ok())
        .flatten()
    else {
        return json_err(locale, &AppError::Validation("delivery.rating.invalid"));
    };

    match rating_app::submit_rating(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &slug,
        &order_id,
        &payload.cancel_token,
        payload.stars,
        &payload.comment,
        Utc::now(),
    )
    .await
    {
        Ok(outcome) => {
            let status = if outcome.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            let r = outcome.rating;
            let body = RatingResponseBody {
                stars: r.stars,
                comment: r.comment,
                reply: r.replied_at.as_ref().map(|_| r.reply),
                replied_at: r.replied_at,
                created_at: r.created_at,
            };
            (status, [(CACHE_CONTROL, "no-store")], Json(body)).into_response()
        }
        Err(err) => json_err(locale, &err),
    }
}

pub async fn ratings_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<RatingsFilterQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let filter = RatingFilter::parse(query.filter.as_deref());
    let page = query
        .page
        .as_deref()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|p| *p >= 1)
        .unwrap_or(1);
    let data = rating_app::load_dashboard_ratings(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
        filter,
        page,
        Utc::now(),
    )
    .await?;
    let (jar, flash) = take_flash(jar);
    let total_90 = data.stats_90.count;
    let distribution: Vec<RatingStarBarView> = (1..=5)
        .rev()
        .map(|star| {
            let count = data.stats_90.by_star[(star - 1) as usize];
            let percent = if total_90 > 0 {
                (count.saturating_mul(100) + total_90 / 2) / total_90
            } else {
                0
            };
            RatingStarBarView {
                stars: star,
                count,
                percent,
            }
        })
        .collect();
    let rows = data
        .rows
        .into_iter()
        .map(|r| RatingItemView {
            order_id: r.order_id,
            order_number: r.order_number,
            business_date: r.business_date.clone(),
            business_date_label: format_card_date(&r.business_date, locale),
            stars: r.stars,
            stars_display: format!("{}/5", r.stars),
            comment: r.comment,
            reply: r.reply,
            has_reply: r.replied_at.is_some(),
            replied_at_label: r
                .replied_at
                .as_deref()
                .map(|ts| format_card_timestamp(ts, &data.time_zone, locale)),
            is_hidden: r.hidden_at.is_some(),
            can_reply: r.can_reply,
            created_at_label: format_card_timestamp(&r.created_at, &data.time_zone, locale),
        })
        .collect();
    let cat = Catalog::global();
    let count_parts = |count: i64| {
        let key = if count == 1 {
            "delivery.ratings.count_one"
        } else {
            "delivery.ratings.count_other"
        };
        let args = serde_json::json!({ "count": count }).to_string();
        let text = cat.t(locale, key).replace("{count}", &count.to_string());
        (key, args, text)
    };
    let (count_30_key, count_30_args, count_30_text) = count_parts(data.stats_30.count);
    let (count_90_key, count_90_args, count_90_text) = count_parts(data.stats_90.count);
    let prev_url = data.has_prev.then(|| page_url(data.filter, data.page - 1));
    let next_url = data.has_next.then(|| page_url(data.filter, data.page + 1));
    let page_args = serde_json::json!({ "page": data.page }).to_string();
    let page_text = cat
        .t(locale, "delivery.ratings.page_indicator")
        .replace("{page}", &data.page.to_string());
    let tpl = DeliveryRatingsTemplate {
        page: PageMeta::new(locale, "delivery.ratings.page_title", flash)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        csrf_token: tenant.auth.csrf_token,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        has_establishment: true,
        has_theme: true,
        active_nav: "delivery_orders",
        filter: data.filter.as_str(),
        page_number: data.page,
        prev_url,
        next_url,
        page_args,
        page_text,
        avg_30_display: data
            .avg_30
            .map_or_else(|| "—".to_owned(), |a| a.format_average(locale)),
        count_30_key,
        count_30_args,
        count_30_text,
        avg_90_display: data
            .avg_90
            .map_or_else(|| "—".to_owned(), |a| a.format_average(locale)),
        count_90_key,
        count_90_args,
        count_90_text,
        low_unanswered_count: data.low_unanswered_count,
        show_average: data.show_average,
        can_edit_settings: data.can_edit_settings,
        distribution,
        ratings: rows,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn reply_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(order_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<ReplyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let saved = rating_app::reply_to_rating(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &order_id,
        &form.reply,
        Utc::now(),
    )
    .await;
    // The owner goes back to the list with the reason, not to an error page.
    let (is_error, flash_key) = match saved {
        Ok(()) => (false, "delivery.ratings.flash_replied"),
        Err(AppError::Conflict(key) | AppError::Validation(key)) => (true, key),
        Err(error) => return Err(error),
    };
    let target = return_url(&form.filter, &form.page);
    Ok(with_flash_redirect(
        jar,
        &target,
        is_error,
        flash_key,
        state.config.cookie_secure,
    ))
}

pub async fn hide_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(order_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<HideForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let hidden = matches!(form.hidden.trim(), "1" | "true" | "on" | "hide");
    rating_app::set_rating_hidden(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &order_id,
        hidden,
        Utc::now(),
    )
    .await?;
    let target = return_url(&form.filter, &form.page);
    let flash_key = if hidden {
        "delivery.ratings.flash_hidden"
    } else {
        "delivery.ratings.flash_unhidden"
    };
    Ok(with_flash_redirect(
        jar,
        &target,
        false,
        flash_key,
        state.config.cookie_secure,
    ))
}

fn page_url(filter: RatingFilter, page: i64) -> String {
    match (filter == RatingFilter::All, page <= 1) {
        (true, true) => RATINGS_PATH.to_owned(),
        (false, true) => format!("{RATINGS_PATH}?filter={}", filter.as_str()),
        (true, false) => format!("{RATINGS_PATH}?page={page}"),
        (false, false) => format!("{RATINGS_PATH}?filter={}&page={page}", filter.as_str()),
    }
}

fn return_url(filter: &str, page_raw: &str) -> String {
    let f = RatingFilter::parse(Some(filter));
    let page = page_raw
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|p| *p >= 1)
        .unwrap_or(1);
    page_url(f, page)
}

fn json_err(locale: Locale, err: &AppError) -> Response {
    let code = err.i18n_key();
    let message = Catalog::global().t(locale, code);
    (
        err.status_code(),
        Json(serde_json::json!({ "code": code, "message": message })),
    )
        .into_response()
}
