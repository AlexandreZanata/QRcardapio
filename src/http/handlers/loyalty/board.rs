use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::app::AppState;
use crate::application::entitlements::authorize_with_catalog;
use crate::application::loyalty::access::staff_access;
use crate::application::loyalty::growth as growth_app;
use crate::application::loyalty::ledger::{self, ManualEntryInput, ManualEntryKind};
use crate::domain::account::AccountRole;
use crate::domain::billing::billing_now;
use crate::domain::csv::text_cell;
use crate::domain::entitlements::Operation;
use crate::domain::loyalty::growth::{
    BonusLabelInfo, format_day_month, format_multiplier_bps, format_statement_reason,
};
use crate::domain::loyalty::{DEFAULT_EXPIRATION_DAYS, DEFAULT_TIMEZONE, EntryKind};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::infrastructure::database::queries::{
    customers, loyalty_card_links, loyalty_growth, loyalty_ledger, loyalty_programs,
    loyalty_wallets,
};
use crate::rendering::loyalty::{
    ActiveCardLinkView, BirthdayView, CustomerOptionView, IssuedCardLinkView, LedgerEntryView,
    LoyaltyBoardTemplate, LoyaltyWalletTemplate, RedemptionView, RewardView, UpcomingBirthdayView,
    WalletCardView, WalletTierSummaryView,
};
use crate::rendering::loyalty_card::format_coupon_label;
use crate::rendering::{FlashMessage, PageMeta, render_html};

#[derive(Deserialize)]
pub struct BoardQuery {
    #[serde(default)]
    q: String,
}

#[derive(Deserialize)]
pub struct WalletQuery {
    #[serde(default)]
    code: Option<String>,
}

#[derive(Deserialize)]
pub struct EnrollForm {
    _csrf: String,
    customer_id: String,
    #[serde(default)]
    consent: String,
}

#[derive(Deserialize)]
pub struct ManualEntryForm {
    _csrf: String,
    wallet_id: String,
    kind: String,
    points: i64,
    reason: String,
    #[serde(default)]
    reverses_entry_id: String,
    #[serde(default)]
    idempotency_key: String,
    #[serde(default)]
    return_to: String,
}

#[derive(Deserialize)]
pub struct RedeemForm {
    _csrf: String,
    wallet_id: String,
    reward_id: String,
}

#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
    #[serde(default)]
    wallet_id: String,
}

pub async fn board_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Query(query): Query<BoardQuery>,
    jar: CookieJar,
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
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let program = loyalty_programs::get_program(&state.pool, &est.id).await?;
    let wallets_db =
        loyalty_wallets::list_wallets_with_customer(&state.pool, &est.id, Some(&query.q), 60)
            .await?;
    let customers_db = customers::page(&state.pool, &est.id, 1).await?;
    let rewards_db = loyalty_programs::list_rewards(&state.pool, &est.id).await?;
    let recent_db = loyalty_ledger::list_recent_for_establishment(&state.pool, &est.id, 25).await?;

    let total_balance_points: i64 = wallets_db.iter().map(|w| w.balance_points).sum();
    let wallets: Vec<WalletCardView> = wallets_db
        .into_iter()
        .map(|w| WalletCardView {
            id: w.id,
            customer_name: if w.customer_name.is_empty() {
                "—".into()
            } else {
                w.customer_name
            },
            customer_phone: w.customer_phone,
            balance_points: w.balance_points,
            is_closed: w.closed_at.is_some(),
            opened_at: w.opened_at,
        })
        .collect();
    let customer_options = customers_db
        .into_iter()
        .map(|c| CustomerOptionView {
            id: c.id,
            name: c.name,
            phone: c.phone_e164,
        })
        .collect();
    let tz = program
        .as_ref()
        .map_or(DEFAULT_TIMEZONE, |p| p.timezone.as_str());
    let recent_labels =
        growth_app::resolve_entry_labels(&state.pool, &est.id, &recent_db, locale).await?;
    let recent_entries = map_entries(recent_db, recent_labels);
    let upcoming_birthdays =
        growth_app::upcoming_birthdays_for_board(&state.pool, &est.id, chrono::Utc::now(), tz)
            .await?
            .into_iter()
            .map(|b| UpcomingBirthdayView {
                wallet_id: b.wallet_id,
                customer_name: if b.customer_name.is_empty() {
                    "—".into()
                } else {
                    b.customer_name
                },
                customer_phone: b.customer_phone,
                date_display: format_day_month(b.birth_day, b.birth_month, locale),
            })
            .collect();
    let (jar, flash) = take_flash(jar);

    let tpl = LoyaltyBoardTemplate {
        page: PageMeta::new(locale, "loyalty.board.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "loyalty",
        csrf_token: tenant.auth.csrf_token,
        can_credit: access.credit,
        can_revoke_card: access.credit || access.reverse,
        can_debit: access.debit,
        can_reverse: access.reverse,
        can_configure: access.configure,
        can_export: access.export,
        search_query: query.q,
        program_active: program.as_ref().is_some_and(|p| p.status == "active"),
        points_per_real: program.as_ref().map_or(1, |p| p.points_per_real),
        expiration_days: program
            .as_ref()
            .map_or(DEFAULT_EXPIRATION_DAYS, |p| p.expiration_days),
        wallet_count: wallets.len(),
        total_balance_points,
        reward_count: rewards_db.iter().filter(|r| r.is_active == 1).count(),
        wallets,
        customers: customer_options,
        upcoming_birthdays,
        recent_entries,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn enroll_wallet_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<EnrollForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyPointsCredit,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let consent = matches!(form.consent.as_str(), "on" | "1" | "true" | "yes");
    match ledger::enroll_wallet(
        &state.pool,
        &tenant.establishment.id,
        form.customer_id.trim(),
        consent,
    )
    .await
    {
        Ok(wallet) => Ok(with_flash_redirect(
            jar,
            &format!("/dashboard/loyalty/wallets/{}", wallet.id),
            false,
            "loyalty.flash.wallet_ready",
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key)) => Ok(with_flash_redirect(
            jar,
            "/dashboard/loyalty",
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn wallet_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    Path(wallet_id): Path<String>,
    Query(query): Query<WalletQuery>,
    jar: CookieJar,
) -> AppResult<Response> {
    let (jar, flash) = take_flash(jar);
    let one_time_code = query
        .code
        .filter(|c| c.len() == 8 && c.chars().all(|ch| ch.is_ascii_alphanumeric()));
    render_wallet_page(
        &state,
        locale,
        tenant,
        &wallet_id,
        one_time_code,
        None,
        flash,
        jar,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn render_wallet_page(
    state: &AppState,
    locale: crate::i18n::Locale,
    tenant: TenantContext,
    wallet_id: &str,
    one_time_code: Option<String>,
    issued_card_link: Option<IssuedCardLinkView>,
    flash: Option<FlashMessage>,
    jar: CookieJar,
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
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let w = loyalty_wallets::get_wallet_with_customer(&state.pool, &est.id, wallet_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let entries_db =
        loyalty_ledger::list_for_wallet(&state.pool, &est.id, wallet_id, 80, 0).await?;
    let rewards_db = loyalty_programs::list_rewards(&state.pool, &est.id).await?;
    let redemptions_db =
        loyalty_wallets::list_redemptions_for_wallet(&state.pool, &est.id, wallet_id).await?;
    let active_card_link =
        loyalty_card_links::get_active_for_wallet(&state.pool, &est.id, wallet_id)
            .await?
            .map(|l| ActiveCardLinkView {
                created_at: l.created_at,
            });

    let entry_labels =
        growth_app::resolve_entry_labels(&state.pool, &est.id, &entries_db, locale).await?;
    let tier_summary =
        growth_app::wallet_tier_status(&state.pool, &est.id, wallet_id, chrono::Utc::now())
            .await?
            .map(|s| {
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
                WalletTierSummaryView {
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
    let birthday = loyalty_growth::get_birthday(&state.pool, &est.id, wallet_id)
        .await?
        .map(|b| BirthdayView {
            day: b.birth_day,
            month: b.birth_month,
            display: format_day_month(b.birth_day, b.birth_month, locale),
        });
    let tpl = LoyaltyWalletTemplate {
        page: PageMeta::new(locale, "loyalty.wallet.heading", flash).with_member_role(tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "loyalty",
        csrf_token: tenant.auth.csrf_token,
        can_credit: access.credit,
        can_revoke_card: access.credit || access.reverse,
        can_debit: access.debit,
        can_reverse: access.reverse,
        can_redeem: access.redeem,
        wallet: WalletCardView {
            id: w.id,
            customer_name: if w.customer_name.is_empty() {
                "—".into()
            } else {
                w.customer_name
            },
            customer_phone: w.customer_phone,
            balance_points: w.balance_points,
            is_closed: w.closed_at.is_some(),
            opened_at: w.opened_at,
        },
        one_time_code,
        active_card_link,
        issued_card_link,
        tier_summary,
        birthday,
        entries: map_entries(entries_db, entry_labels),
        rewards: rewards_db
            .into_iter()
            .filter(|r| r.is_active == 1)
            .map(|r| RewardView {
                id: r.id,
                kind: r.kind,
                name: r.name,
                cost_points: r.cost_points,
                coupon_label: format_coupon_label(
                    r.coupon_value_centavos,
                    r.coupon_value_bps,
                    locale,
                ),
                coupon_valid_days: r.coupon_valid_days,
                is_active: true,
            })
            .collect(),
        redemptions: redemptions_db
            .into_iter()
            .map(|r| RedemptionView {
                id: r.id,
                reward_name: r.reward_name,
                cost_points: r.cost_points,
                code_expires_on: r.code_expires_on,
                status: if r.order_number.is_some() {
                    "used_in_order"
                } else if r.fulfilled_at.is_some() {
                    "fulfilled"
                } else if r.voided_at.is_some() {
                    "voided"
                } else {
                    "pending"
                },
                order_number: r.order_number,
                order_business_date: r.order_business_date,
                created_at: r.created_at,
            })
            .collect(),
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn manual_entry_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<ManualEntryForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    let (kind, op) = match form.kind.as_str() {
        "credit" | "manual_credit" => (ManualEntryKind::Credit, Operation::LoyaltyPointsCredit),
        "debit" | "manual_debit" => (ManualEntryKind::Debit, Operation::LoyaltyPointsDebit),
        "reverse" | "reversal" => (ManualEntryKind::Reverse, Operation::LoyaltyPointsReverse),
        _ => return Err(AppError::Validation("loyalty.error.invalid_kind")),
    };
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        op,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let redirect_to = if form.return_to == "wallet" && !form.wallet_id.trim().is_empty() {
        format!("/dashboard/loyalty/wallets/{}", form.wallet_id.trim())
    } else {
        "/dashboard/loyalty".to_owned()
    };
    let fallback_idem = uuid::Uuid::now_v7().to_string();
    let idem_key = if form.idempotency_key.trim().is_empty() {
        fallback_idem.as_str()
    } else {
        form.idempotency_key.trim()
    };

    match ledger::append_manual_entry(
        &state.pool,
        ManualEntryInput {
            establishment_id: &tenant.establishment.id,
            wallet_id: form.wallet_id.trim(),
            kind,
            points: form.points,
            reason: &form.reason,
            reverses_entry_id: (!form.reverses_entry_id.trim().is_empty())
                .then_some(form.reverses_entry_id.trim()),
            idempotency_key: idem_key,
            actor_account_id: &tenant.auth.account.id,
        },
    )
    .await
    {
        Ok(res) => Ok(with_flash_redirect(
            jar,
            &redirect_to,
            false,
            if res.replayed {
                "loyalty.flash.entry_replayed"
            } else {
                "loyalty.flash.entry_saved"
            },
            state.config.cookie_secure,
        )),
        Err(AppError::Validation(key)) | Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            &redirect_to,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn redeem_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<RedeemForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyRewardRedeem,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let back = format!("/dashboard/loyalty/wallets/{}", form.wallet_id.trim());
    match ledger::redeem_reward(
        &state.pool,
        &tenant.establishment.id,
        form.wallet_id.trim(),
        form.reward_id.trim(),
        &tenant.auth.account.id,
    )
    .await
    {
        Ok(res) => {
            let target = match res.one_time_code {
                Some(code) => format!("{back}?code={code}"),
                None => back,
            };
            Ok(with_flash_redirect(
                jar,
                &target,
                false,
                "loyalty.flash.reward_redeemed",
                state.config.cookie_secure,
            ))
        }
        Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            &back,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn fulfill_redemption_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(redemption_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyRewardRedeem,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    let back = if form.wallet_id.trim().is_empty() {
        "/dashboard/loyalty".to_owned()
    } else {
        format!("/dashboard/loyalty/wallets/{}", form.wallet_id.trim())
    };
    match ledger::fulfill_redemption(&state.pool, &tenant.establishment.id, &redemption_id).await {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            &back,
            false,
            "loyalty.flash.redemption_fulfilled",
            state.config.cookie_secure,
        )),
        Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            &back,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn void_redemption_submit(
    State(state): State<AppState>,
    tenant: TenantContext,
    Path(redemption_id): Path<String>,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::LoyaltyPointsReverse,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;
    let back = if form.wallet_id.trim().is_empty() {
        "/dashboard/loyalty".to_owned()
    } else {
        format!("/dashboard/loyalty/wallets/{}", form.wallet_id.trim())
    };
    match ledger::void_redemption(
        &state.pool,
        &tenant.establishment.id,
        &redemption_id,
        &tenant.auth.account.id,
    )
    .await
    {
        Ok(()) => Ok(with_flash_redirect(
            jar,
            &back,
            false,
            "loyalty.flash.redemption_voided",
            state.config.cookie_secure,
        )),
        Err(AppError::Conflict(key)) => Ok(with_flash_redirect(
            jar,
            &back,
            true,
            key,
            state.config.cookie_secure,
        )),
        Err(err) => Err(err),
    }
}

pub async fn export_csv(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
) -> AppResult<Response> {
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &tenant.establishment.id,
        tenant.role,
        Operation::ExportData,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|d| d.into_error())?;

    let rows =
        loyalty_growth::export_rows_with_bonus(&state.pool, &tenant.establishment.id).await?;
    let mut csv =
        String::from("wallet_id,customer_id,balance_points,kind,points,reason,occurred_at\n");
    for row in rows {
        let bonus = row.bonus_kind.as_deref().map(|kind| BonusLabelInfo {
            bonus_kind: kind.to_owned(),
            tier_name_pt: row.tier_name_pt.unwrap_or_default(),
            tier_name_en: row.tier_name_en.unwrap_or_default(),
            tier_name_es: row.tier_name_es.unwrap_or_default(),
            is_reversal: row.is_reversal != 0,
        });
        let label = format_statement_reason(locale, &row.reason, bonus.as_ref());
        let reason = text_cell(&label);
        csv.push_str(&format!(
            "{},{},{},{},{},{},{}\n",
            row.wallet_id,
            row.customer_id,
            row.balance_points,
            row.kind,
            row.points,
            reason,
            row.occurred_at
        ));
    }
    let mut res = (StatusCode::OK, csv).into_response();
    let headers = res.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"loyalty-ledger.csv\""),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

fn map_entries(
    rows: Vec<loyalty_ledger::LedgerEntryRow>,
    labels: Vec<String>,
) -> Vec<LedgerEntryView> {
    rows.into_iter()
        .zip(labels)
        .map(|(e, label)| {
            let kind = EntryKind::parse(&e.kind).unwrap_or(EntryKind::ManualCredit);
            let is_positive = e.points > 0;
            LedgerEntryView {
                id: e.id,
                wallet_id: e.wallet_id,
                seq: e.seq,
                kind_key: kind.i18n_key(),
                points_display: if is_positive {
                    format!("+{}", e.points)
                } else {
                    e.points.to_string()
                },
                abs_points: e.points.abs(),
                is_positive,
                reason: label,
                expires_on: e.expires_on,
                occurred_at: e.occurred_at,
                reversible: matches!(kind, EntryKind::ManualCredit | EntryKind::OrderCredit),
            }
        })
        .collect()
}
