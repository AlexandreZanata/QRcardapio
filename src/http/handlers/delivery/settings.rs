use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::NaiveDateTime;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::delivery::access::staff_access;
use crate::application::delivery::{publishing, settings as delivery_settings};
use crate::application::kitchen::availability::refresh_boards_or_warn;
use crate::domain::account::AccountRole;
use crate::domain::commerce::half_and_half::HalfAndHalfPricingRule;
use crate::domain::delivery::coupon::{CouponInput, CouponKind, validate_coupon_code};
use crate::domain::delivery::coupon_rules::{
    CouponRules, format_minute_hm, format_schedule_condition, parse_time_minute,
};
use crate::domain::delivery::schedule::{
    DEFAULT_DAYS_AHEAD, DEFAULT_MIN_NOTICE_MINUTES, DEFAULT_SLOT_INTERVAL_MINUTES,
    DeliveryScheduleSettings,
};
use crate::domain::delivery::storefront::StorefrontSettingsInput;
use crate::domain::delivery::zone::DeliveryZoneInput;
use crate::domain::product::parse_price_centavos;
use crate::error::{AppError, AppResult};
use crate::http::handlers::categories::CsrfOnlyForm;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::rendering::delivery::{CouponFormDraft, CouponView, DeliverySettingsTemplate};
use crate::rendering::{FlashMessage, PageMeta, render_html};

const SETTINGS_PATH: &str = "/dashboard/delivery/settings";

#[derive(Deserialize)]
pub struct StorefrontSettingsForm {
    pub _csrf: String,
    #[serde(default)]
    pub accept_cash: Option<String>,
    #[serde(default)]
    pub accept_card_on_delivery: Option<String>,
    #[serde(default)]
    pub accept_pix_on_delivery: Option<String>,
    #[serde(default)]
    pub pix_key_display: String,
    #[serde(default)]
    pub contact_whatsapp: String,
    #[serde(default)]
    pub pickup_instructions: String,
    #[serde(default)]
    pub default_prep_minutes: i64,
    #[serde(default)]
    pub has_schedule_fields: Option<String>,
    #[serde(default)]
    pub scheduling_enabled: Option<String>,
    #[serde(default)]
    pub min_notice_minutes: Option<String>,
    #[serde(default)]
    pub days_ahead: Option<String>,
    #[serde(default)]
    pub slot_interval_minutes: Option<String>,
    #[serde(default)]
    pub max_orders_per_slot: Option<String>,
    #[serde(default)]
    pub half_and_half_pricing: Option<String>,
    #[serde(default)]
    pub has_rating_fields: Option<String>,
    #[serde(default)]
    pub show_average: Option<String>,
}

#[derive(Deserialize)]
pub struct ZoneForm {
    pub _csrf: String,
    pub neighborhood: String,
    pub city: String,
    pub fee: String,
    #[serde(default)]
    pub min_order: String,
    #[serde(default)]
    pub free_delivery_from: String,
    pub eta_min_minutes: i64,
    pub eta_max_minutes: i64,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub is_active: Option<String>,
}

#[derive(Deserialize)]
pub struct CouponForm {
    pub _csrf: String,
    pub code: String,
    pub kind: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub min_subtotal: String,
    #[serde(default)]
    pub valid_from: String,
    #[serde(default)]
    pub valid_until: String,
    #[serde(default)]
    pub max_redemptions: String,
    #[serde(default)]
    pub max_per_customer: String,
    #[serde(default)]
    pub allow_delivery: Option<String>,
    #[serde(default)]
    pub allow_pickup: Option<String>,
    #[serde(default)]
    pub is_active: Option<String>,
    #[serde(default)]
    pub has_rule_fields: Option<String>,
    #[serde(default)]
    pub first_order_only: Option<String>,
    #[serde(default)]
    pub free_delivery: Option<String>,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub weekday_0: Option<String>,
    #[serde(default)]
    pub weekday_1: Option<String>,
    #[serde(default)]
    pub weekday_2: Option<String>,
    #[serde(default)]
    pub weekday_3: Option<String>,
    #[serde(default)]
    pub weekday_4: Option<String>,
    #[serde(default)]
    pub weekday_5: Option<String>,
    #[serde(default)]
    pub weekday_6: Option<String>,
}

#[derive(Deserialize)]
pub struct CustomerBlockForm {
    pub _csrf: String,
    pub phone: String,
    pub block: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub return_to: String,
}

pub async fn settings_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let (jar, flash) = take_flash(jar);
    render_settings_page(&state, locale, tenant, flash, None, jar, StatusCode::OK).await
}

async fn render_settings_page(
    state: &AppState,
    locale: crate::i18n::Locale,
    tenant: TenantContext,
    flash: Option<FlashMessage>,
    failed_draft: Option<(Option<String>, CouponFormDraft)>,
    jar: CookieJar,
    status: StatusCode,
) -> AppResult<Response> {
    let est = &tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        tenant.role,
    )
    .await?;
    if !access.storefront_management {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let view = delivery_settings::load_settings_view(&state.pool, &est.id).await?;
    let (failed_id, failed_form) = match failed_draft {
        Some((id, draft)) => (id, Some(draft)),
        None => (None, None),
    };
    let new_coupon_open = failed_id.is_none() && failed_form.is_some();
    let mut new_coupon = CouponFormDraft::default();
    if failed_id.is_none()
        && let Some(draft) = failed_form.clone()
    {
        new_coupon = draft;
    }
    let coupons = view
        .coupons
        .into_iter()
        .map(|(coupon, rules_opt)| {
            let real_is_active = rules_opt.as_ref().map_or(coupon.is_active, |r| r.is_active);
            let rules = rules_opt.unwrap_or(CouponRules {
                is_active: real_is_active,
                ..CouponRules::default()
            });
            let is_open = failed_id.as_deref() == Some(coupon.id.as_str());
            let draft = if is_open && let Some(ref submitted) = failed_form {
                submitted.clone()
            } else {
                let value = if rules.free_delivery {
                    String::new()
                } else {
                    match coupon.percent_bps.or(coupon.amount_centavos) {
                        Some(v) => format!("{},{:02}", v / 100, v % 100),
                        None => String::new(),
                    }
                };
                let min_subtotal = format!(
                    "{},{:02}",
                    coupon.min_subtotal_centavos / 100,
                    coupon.min_subtotal_centavos % 100
                );
                let weekday_checked =
                    [0, 1, 2, 3, 4, 5, 6].map(|d| (rules.weekdays_mask & (1 << d)) != 0);
                CouponFormDraft {
                    code: coupon.code.clone(),
                    kind: coupon.kind.as_str().to_owned(),
                    value,
                    min_subtotal,
                    valid_from: coupon
                        .valid_from
                        .map(|v| v.format("%Y-%m-%dT%H:%M:%S").to_string())
                        .unwrap_or_default(),
                    valid_until: coupon
                        .valid_until
                        .map(|v| v.format("%Y-%m-%dT%H:%M:%S").to_string())
                        .unwrap_or_default(),
                    max_redemptions: coupon
                        .max_redemptions
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    max_per_customer: coupon
                        .max_per_customer
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    allow_delivery: coupon.allow_delivery,
                    allow_pickup: coupon.allow_pickup,
                    is_active: real_is_active,
                    first_order_only: rules.first_order_only,
                    free_delivery: rules.free_delivery,
                    start_time: rules.start_minute.map(format_minute_hm).unwrap_or_default(),
                    end_time: rules.end_minute.map(format_minute_hm).unwrap_or_default(),
                    weekday_checked,
                }
            };
            let cond = rules.schedule_condition();
            let schedule_pt = format_schedule_condition(cond, crate::i18n::Locale::PtBr);
            let schedule_en = format_schedule_condition(cond, crate::i18n::Locale::En);
            let schedule_es = format_schedule_condition(cond, crate::i18n::Locale::Es);
            let schedule_label = match locale {
                crate::i18n::Locale::PtBr => schedule_pt.clone(),
                crate::i18n::Locale::En => schedule_en.clone(),
                crate::i18n::Locale::Es => schedule_es.clone(),
            };
            CouponView {
                amount_centavos: coupon.amount_centavos.unwrap_or(0),
                coupon,
                rules,
                real_is_active,
                is_open,
                draft,
                schedule_label,
                schedule_pt,
                schedule_en,
                schedule_es,
            }
        })
        .collect();
    let tpl = DeliverySettingsTemplate {
        page: PageMeta::new(locale, "delivery.settings.page_title", flash)
            .with_member_role(tenant.role),
        brand_name: est.name.clone(),
        csrf_token: tenant.auth.csrf_token,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        has_establishment: true,
        has_theme: true,
        active_nav: "delivery_settings",
        slug: est.slug.clone(),
        storefront_url: state.config.public_storefront_url(&est.slug),
        storefront: view.storefront,
        schedule_settings: view.schedule_settings,
        half_and_half_pricing: view.half_and_half_pricing,
        show_average: view.show_average,
        low_unanswered_ratings_count: view.low_unanswered_ratings_count,
        commercial: view.commercial,
        zones: view.zones,
        coupons,
        new_coupon,
        new_coupon_open,
        can_edit: access.settings,
    };
    Ok((jar, render_html(&tpl, status)?).into_response())
}

pub async fn save_settings_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<StorefrontSettingsForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    // Authorize before parsing optional scheduling / half-and-half fields so unauthorized roles get 403.
    delivery_settings::authorize_settings_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    let schedule_settings = parse_schedule_settings_form(&form)?;
    let half_and_half_pricing = form
        .half_and_half_pricing
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            HalfAndHalfPricingRule::parse(value)
                .ok_or(AppError::Validation("commerce.catalog.invalid_options"))
        })
        .transpose()?;
    let show_average = (form.has_rating_fields.is_some() || form.show_average.is_some()).then_some(
        matches!(form.show_average.as_deref(), Some("1" | "true" | "on")),
    );
    delivery_settings::save_settings(
        &state.pool,
        &state.config,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.publish_locks,
        &tenant.establishment.id,
        tenant.role,
        StorefrontSettingsInput {
            accept_cash: form.accept_cash.is_some(),
            accept_card_on_delivery: form.accept_card_on_delivery.is_some(),
            accept_pix_on_delivery: form.accept_pix_on_delivery.is_some(),
            pix_key_display: &form.pix_key_display,
            contact_whatsapp: &form.contact_whatsapp,
            pickup_instructions: &form.pickup_instructions,
            default_prep_minutes: form.default_prep_minutes,
        },
        schedule_settings,
        half_and_half_pricing,
        show_average,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "delivery.flash.settings_saved",
        state.config.cookie_secure,
    ))
}

pub async fn create_zone_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ZoneForm>,
) -> AppResult<Response> {
    save_zone_inner(&state, &tenant, jar, None, form).await
}

pub async fn update_zone_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<ZoneForm>,
) -> AppResult<Response> {
    save_zone_inner(&state, &tenant, jar, Some(&id), form).await
}

async fn save_zone_inner(
    state: &AppState,
    tenant: &TenantContext,
    jar: CookieJar,
    zone_id: Option<&str>,
    form: ZoneForm,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let fee_centavos = parse_price_centavos(&form.fee)?;
    let min_order_centavos = parse_optional_price(&form.min_order)?;
    let free_delivery_from_centavos = parse_optional_price(&form.free_delivery_from)?;

    delivery_settings::save_zone(
        &state.pool,
        &state.config,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.publish_locks,
        &tenant.establishment.id,
        tenant.role,
        zone_id,
        DeliveryZoneInput {
            neighborhood: &form.neighborhood,
            city: &form.city,
            fee_centavos,
            min_order_centavos,
            free_delivery_from_centavos,
            eta_min_minutes: form.eta_min_minutes,
            eta_max_minutes: form.eta_max_minutes,
            is_active: form.is_active.is_some(),
            position: form.position,
        },
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "delivery.flash.zone_saved",
        state.config.cookie_secure,
    ))
}

pub async fn delete_zone_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    delivery_settings::delete_zone(
        &state.pool,
        &state.config,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.publish_locks,
        &tenant.establishment.id,
        tenant.role,
        &id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "delivery.flash.zone_deleted",
        state.config.cookie_secure,
    ))
}

pub async fn create_coupon_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CouponForm>,
) -> AppResult<Response> {
    save_coupon_inner(&state, locale, tenant, jar, None, form).await
}

pub async fn update_coupon_submit(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CouponForm>,
) -> AppResult<Response> {
    save_coupon_inner(&state, locale, tenant, jar, Some(&id), form).await
}

fn draft_from_coupon_form(form: &CouponForm) -> CouponFormDraft {
    let weekday_checked = if form.has_rule_fields.is_some() {
        [
            form.weekday_0.is_some(),
            form.weekday_1.is_some(),
            form.weekday_2.is_some(),
            form.weekday_3.is_some(),
            form.weekday_4.is_some(),
            form.weekday_5.is_some(),
            form.weekday_6.is_some(),
        ]
    } else {
        [true; 7]
    };
    CouponFormDraft {
        code: form.code.clone(),
        kind: form.kind.clone(),
        value: form.value.clone(),
        min_subtotal: form.min_subtotal.clone(),
        valid_from: form.valid_from.clone(),
        valid_until: form.valid_until.clone(),
        max_redemptions: form.max_redemptions.clone(),
        max_per_customer: form.max_per_customer.clone(),
        allow_delivery: form.allow_delivery.is_some(),
        allow_pickup: form.allow_pickup.is_some(),
        is_active: form.is_active.is_some(),
        first_order_only: form.first_order_only.is_some(),
        free_delivery: form.free_delivery.is_some(),
        start_time: form.start_time.clone(),
        end_time: form.end_time.clone(),
        weekday_checked,
    }
}

async fn save_coupon_inner(
    state: &AppState,
    locale: crate::i18n::Locale,
    tenant: TenantContext,
    jar: CookieJar,
    coupon_id: Option<&str>,
    form: CouponForm,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    // Check role and capability before parsing coupon fields so unauthorized callers always get 403.
    delivery_settings::authorize_settings_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    let draft = draft_from_coupon_form(&form);
    let render_err = |key: &'static str, status: StatusCode| {
        render_settings_page(
            state,
            locale,
            tenant.clone(),
            Some(FlashMessage {
                is_error: true,
                key: key.to_owned(),
            }),
            Some((coupon_id.map(str::to_owned), draft.clone())),
            jar.clone(),
            status,
        )
    };
    let Some(kind) = CouponKind::parse(form.kind.trim()) else {
        return render_err("delivery.invalid_coupon", StatusCode::UNPROCESSABLE_ENTITY).await;
    };
    if validate_coupon_code(&form.code).is_err() {
        return render_err(
            "delivery.coupons.error_code",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let free_delivery = form.free_delivery.is_some();
    let value = if free_delivery {
        1
    } else if form.value.trim().is_empty() {
        return render_err(
            "delivery.coupons.error_value_required",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    } else {
        let Ok(parsed) = parse_price_centavos(&form.value) else {
            return render_err(
                "delivery.coupons.error_value_range",
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        };
        let valid_range = match kind {
            CouponKind::PercentBps => (1..=10_000).contains(&parsed),
            CouponKind::AmountCentavos => {
                (1..=crate::domain::commerce::pricing::MAX_ORDER_TOTAL_CENTAVOS).contains(&parsed)
            }
        };
        if !valid_range {
            return render_err(
                "delivery.coupons.error_value_range",
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        }
        parsed
    };
    let min_subtotal_centavos = match parse_optional_price(&form.min_subtotal) {
        Ok(Some(v))
            if (0..=crate::domain::commerce::pricing::MAX_ORDER_TOTAL_CENTAVOS).contains(&v) =>
        {
            v
        }
        Ok(None) => 0,
        _ => {
            return render_err(
                "delivery.coupons.error_min_subtotal",
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        }
    };
    let (Ok(valid_from), Ok(valid_until)) = (
        parse_optional_datetime(&form.valid_from),
        parse_optional_datetime(&form.valid_until),
    ) else {
        return render_err(
            "delivery.coupons.error_dates",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    };
    if let (Some(start), Some(end)) = (valid_from, valid_until)
        && end < start
    {
        return render_err(
            "delivery.coupons.error_dates",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let (Ok(max_redemptions), Ok(max_per_customer)) = (
        parse_optional_i64(&form.max_redemptions),
        parse_optional_i64(&form.max_per_customer),
    ) else {
        return render_err(
            "delivery.coupons.error_limits",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    };
    if max_redemptions.is_some_and(|v| v < 1) || max_per_customer.is_some_and(|v| v < 1) {
        return render_err(
            "delivery.coupons.error_limits",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let (Ok(start_minute), Ok(end_minute)) = (
        parse_time_minute(&form.start_time),
        parse_time_minute(&form.end_time),
    ) else {
        return render_err(
            "delivery.coupons.error_time_pair",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    };
    let weekdays_mask = draft
        .weekday_checked
        .iter()
        .enumerate()
        .fold(0i64, |acc, (i, on)| if *on { acc | (1 << i) } else { acc });
    let rules = CouponRules {
        first_order_only: draft.first_order_only,
        weekdays_mask,
        start_minute,
        end_minute,
        free_delivery,
        is_active: draft.is_active,
    };
    if let Err(AppError::Validation(key)) = rules.validate(draft.allow_delivery) {
        return render_err(key, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    if !draft.allow_delivery && !draft.allow_pickup {
        return render_err(
            "delivery.coupons.error_mode_required",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }

    match delivery_settings::save_coupon_with_rules(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        coupon_id,
        CouponInput {
            code: &form.code,
            kind,
            value,
            min_subtotal_centavos,
            valid_from,
            valid_until,
            max_redemptions,
            max_per_customer,
            allow_delivery: draft.allow_delivery,
            allow_pickup: draft.allow_pickup,
            is_active: draft.is_active,
        },
        rules,
    )
    .await
    {
        Ok(_) => Ok(with_flash_redirect(
            jar,
            SETTINGS_PATH,
            false,
            "delivery.flash.coupon_saved",
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key)) => render_err(key, StatusCode::UNPROCESSABLE_ENTITY).await,
        Err(AppError::Conflict(key)) => render_err(key, StatusCode::CONFLICT).await,
        Err(err) => Err(err),
    }
}

pub async fn delete_coupon_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    delivery_settings::delete_coupon(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &id,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "delivery.flash.coupon_deleted",
        state.config.cookie_secure,
    ))
}

pub async fn customer_block_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CustomerBlockForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let block = matches!(form.block.trim(), "1" | "true" | "block" | "on");
    delivery_settings::set_customer_block(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        &tenant.auth.account.id,
        &form.phone,
        block,
        &form.reason,
    )
    .await?;
    let target = match form.return_to.trim() {
        "/dashboard/delivery/orders" => "/dashboard/delivery/orders",
        _ => SETTINGS_PATH,
    };
    Ok(with_flash_redirect(
        jar,
        target,
        false,
        "delivery.flash.customer_block_updated",
        state.config.cookie_secure,
    ))
}

pub async fn publish_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    publishing::publish_storefront(
        &state.pool,
        &state.config,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.publish_locks,
        &tenant.establishment.id,
        tenant.role,
        publishing::PublicationKind::Manual,
    )
    .await?;
    refresh_boards_or_warn(
        &state.pool,
        &state.kitchen_revisions,
        &tenant.establishment.id,
        "storefront_publish",
    )
    .await;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "delivery.flash.published",
        state.config.cookie_secure,
    ))
}

pub async fn unpublish_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfOnlyForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    publishing::unpublish_storefront(
        &state.pool,
        &state.config,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &state.publish_locks,
        &tenant.establishment.id,
        tenant.role,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        SETTINGS_PATH,
        false,
        "delivery.flash.unpublished",
        state.config.cookie_secure,
    ))
}

fn parse_optional_price(raw: &str) -> AppResult<Option<i64>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(parse_price_centavos(trimmed)?))
    }
}

fn parse_optional_i64(raw: &str) -> AppResult<Option<i64>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        trimmed
            .parse::<i64>()
            .map(Some)
            .map_err(|_| AppError::Validation("delivery.invalid_coupon"))
    }
}

fn parse_schedule_settings_form(
    form: &StorefrontSettingsForm,
) -> AppResult<Option<DeliveryScheduleSettings>> {
    let any_present = form.has_schedule_fields.is_some()
        || form.scheduling_enabled.is_some()
        || form.min_notice_minutes.is_some()
        || form.days_ahead.is_some()
        || form.slot_interval_minutes.is_some()
        || form.max_orders_per_slot.is_some();
    if !any_present {
        return Ok(None);
    }
    let parse_i64 = |raw: Option<&str>, default: i64| -> AppResult<i64> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(default),
            Some(s) => s
                .parse::<i64>()
                .map_err(|_| AppError::Validation("delivery.invalid_schedule_settings")),
        }
    };
    let scheduling_enabled = match form.scheduling_enabled.as_deref() {
        Some("1" | "true" | "on") => true,
        None | Some("0" | "false") => false,
        Some(_) => return Err(AppError::Validation("delivery.invalid_schedule_settings")),
    };
    let max_orders_per_slot = match form.max_orders_per_slot.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(s) => Some(
            s.parse::<i64>()
                .map_err(|_| AppError::Validation("delivery.invalid_schedule_settings"))?,
        ),
    };
    let settings = DeliveryScheduleSettings {
        scheduling_enabled,
        min_notice_minutes: parse_i64(
            form.min_notice_minutes.as_deref(),
            DEFAULT_MIN_NOTICE_MINUTES,
        )?,
        days_ahead: parse_i64(form.days_ahead.as_deref(), DEFAULT_DAYS_AHEAD)?,
        slot_interval_minutes: parse_i64(
            form.slot_interval_minutes.as_deref(),
            DEFAULT_SLOT_INTERVAL_MINUTES,
        )?,
        max_orders_per_slot,
    };
    settings.validate()?;
    Ok(Some(settings))
}

fn parse_optional_datetime(raw: &str) -> AppResult<Option<NaiveDateTime>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S"))
        .map(Some)
        .map_err(|_| AppError::Validation("delivery.invalid_coupon"))
}
