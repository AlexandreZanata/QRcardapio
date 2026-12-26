use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use super::authorize_tenant;
use crate::app::AppState;
use crate::application::{billing, billing_changes, commercial};
use crate::domain::account::AccountRole;
use crate::domain::billing::{BillingPlan, billing_now};
use crate::domain::commercial::ENTRY_OFFER;
use crate::domain::entitlements::{Operation, OperationalStatus};
use crate::domain::payments::{PaymentMethod, PaymentProvider};
use crate::error::{AppError, AppResult};
use crate::http::handlers::billing_changes::{
    extract_offers_from_pairs, first_value, parse_form_pairs,
};
use crate::http::handlers::dashboard::CsrfForm;
use crate::http::handlers::onboarding::PlanIntent;
use crate::http::middleware::auth::{TenantContext, verify_csrf};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::{take_flash, with_flash_redirect};
use crate::i18n::{Locale, format_price};
use crate::infrastructure::asaas::BILLING_PATH;
use crate::infrastructure::database::queries::{
    billing as queries, billing_inter, billing_payers, commercial_changes, entitlements,
};
use crate::rendering::billing::{
    BillingTemplate, ChargeView, MethodOffer, ModuleCard, PendingChangeView, PlanOffer,
};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct BillingQuery {
    #[serde(flatten)]
    plan: PlanIntent,
    #[serde(default)]
    stripe: String,
}

pub async fn page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    tenant: TenantContext,
    jar: CookieJar,
    Query(query): Query<BillingQuery>,
) -> AppResult<Response> {
    authorize_tenant(&state, &tenant, Operation::ViewBilling).await?;
    let env = billing_environment(&state)?;
    let est = &tenant.establishment.id;
    let is_owner = Operation::ManageBilling.permits(tenant.role);
    let today = billing_now().date_naive();
    let status = entitlements::operational_status(&state.pool, est).await?;
    let suspended = OperationalStatus::parse(&status) != Some(OperationalStatus::Active);
    let (current, effective_coverage, modules, active_summary, pending_row) = tokio::try_join!(
        queries::current_checkout(&state.pool, env, est),
        commercial_changes::effective_paid_coverage(&state.pool, env, est, today),
        commercial::module_overview_with_catalog(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            est,
            suspended,
            today,
        ),
        billing_changes::current_summary(&state.pool, &state.billing, env, est, today),
        commercial_changes::pending_change(&state.pool, env, est),
    )?;
    let paid_through = effective_coverage.map(|row| row.0);
    let selected = query.plan.selected().unwrap_or_default();
    let (plan, price) = active_summary
        .as_ref()
        .map(|s| (s.terms.cycle.months(), s.terms.total_centavos))
        .or_else(|| effective_coverage.map(|row| (row.1, row.2)))
        .or_else(|| {
            current
                .as_ref()
                .map(|row| (row.plan_months, row.price_centavos))
        })
        .and_then(|(months, price)| BillingPlan::from_months(months).map(|plan| (plan, price)))
        .unwrap_or_else(|| (selected, selected.price()));
    let status_key = match (current.as_ref(), paid_through) {
        (None, Some(_)) => "billing.status_ends",
        (Some(row), _) if row.subscription_status == "inactive" => "billing.status_inactive",
        (Some(_), Some(_)) => "billing.status_active",
        (Some(row), None) if row.checkout_status == "open" => "billing.status_checkout",
        (Some(row), None) if row.checkout_status == "creating" => "billing.status_creating",
        (Some(row), None) if row.subscription_id.is_some() => "billing.status_awaiting_payment",
        (Some(_), None) => "billing.status_verifying",
        (None, None) => "billing.status_none",
    };
    let payer = billing_payers::find(&state.pool, est).await?;
    let inter_charge = match current.as_ref() {
        Some(row) if row.provider == PaymentProvider::Inter.as_str() => {
            billing_inter::latest_for_establishment(&state.pool, env, est)
                .await?
                .filter(|charge| charge.billing_reference == row.reference)
                .map(|charge| charge_view(&charge))
        }
        _ => None,
    };
    let methods = state.billing.methods();
    let stripe_no_key = current
        .as_ref()
        .is_some_and(|row| row.provider == PaymentProvider::Stripe.as_str())
        && state
            .billing
            .stripe
            .as_ref()
            .is_some_and(|client| !client.has_api_key());
    let link_unpaid = current.as_ref().is_some_and(|row| {
        row.checkout_status == "open" && row.checkout_id.is_none() && row.subscription_id.is_none()
    });
    let stripe_portal_url = (stripe_no_key && !link_unpaid)
        .then(|| {
            state
                .billing
                .stripe
                .as_ref()
                .and_then(|client| client.links())
                .map(|links| links.portal_url().to_owned())
        })
        .flatten();
    let start_checkout = current.is_none() && paid_through.is_none();
    let checkout_url = current
        .as_ref()
        .filter(|row| row.checkout_status == "open")
        .and_then(|row| hosted_checkout_url(&state, row));
    let (jar, flash) = take_flash(jar);
    let active_offer_codes: Vec<String> = active_summary
        .as_ref()
        .map(|s| {
            s.terms
                .offer_codes
                .iter()
                .map(|raw| {
                    raw.split_once(':')
                        .map_or(raw.as_str(), |(_, c)| c)
                        .to_owned()
                })
                .collect()
        })
        .unwrap_or_default();
    let has_active_subscription = active_summary.is_some();
    let can_modify_online = active_summary.as_ref().is_some_and(|s| s.can_modify_online);
    let sellable_count = modules
        .iter()
        .filter(|m| m.monthly_price_centavos.is_some())
        .count();
    let module_cards: Vec<ModuleCard> = modules
        .into_iter()
        .map(|m| ModuleCard::from_overview_selected(m, &active_offer_codes))
        .collect();
    let tpl = BillingTemplate {
        page: PageMeta::new(locale, "billing.heading", flash).with_member_role(tenant.role),
        brand_name: tenant.establishment.name,
        has_establishment: true,
        has_theme: true,
        is_admin: tenant.auth.account.role == AccountRole::Admin,
        active_nav: "billing",
        csrf_token: tenant.auth.csrf_token,
        plan: PlanOffer::new(plan, price),
        plans: PlanOffer::catalog(),
        paid_through,
        status_key,
        is_owner,
        start_checkout,
        checkout_url,
        can_reconcile: !stripe_no_key
            && current
                .as_ref()
                .is_some_and(|row| row.checkout_status == "paid" && row.subscription_id.is_none()),
        cancellable_id: if stripe_no_key {
            None
        } else {
            current.and_then(|row| row.subscription_id)
        },
        stripe_portal_url,
        can_discard: is_owner && stripe_no_key && link_unpaid,
        stripe_return_notice: query.stripe == "success",
        modules: module_cards,
        show_payer_form: is_owner && start_checkout && methods.contains(&PaymentMethod::PixBoleto),
        methods: methods
            .into_iter()
            .map(|method| MethodOffer::new(method, payer.is_some()))
            .collect(),
        inter_charge,
        payer_summary: payer.map(|p| format!("{} ({})", p.legal_name, p.masked_document())),
        active_offer_codes,
        has_active_subscription,
        can_modify_online,
        pending_change: pending_row.map(|row| PendingChangeView::from_row(row, locale)),
        sellable_count,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn checkout(
    State(state): State<AppState>,
    tenant: TenantContext,
    axum::extract::RawForm(bytes): axum::extract::RawForm,
) -> AppResult<Redirect> {
    let pairs = parse_form_pairs(&bytes);
    let csrf = first_value(&pairs, "_csrf").unwrap_or_default();
    verify_csrf(&tenant.auth, &csrf)?;
    billing_environment(&state)?;
    authorize_mutation(&state, &tenant).await?;
    let method_raw = first_value(&pairs, "method");
    let method = PaymentMethod::parse(method_raw.as_deref().unwrap_or("card"))
        .ok_or(AppError::Validation("error.payment_method_unavailable"))?;
    let plan = match first_value(&pairs, "plan").as_deref() {
        None => BillingPlan::Monthly,
        Some(key) => {
            BillingPlan::from_key(key).ok_or(AppError::Validation("error.billing_plan_invalid"))?
        }
    };
    // Amounts are never accepted from the browser: only offer codes and a cycle.
    let offers = extract_offers_from_pairs(&pairs)
        .or_else(|_| commercial::parse_offer(ENTRY_OFFER).map(|entry| vec![entry]))?;
    let quote = commercial::quote_checkout_with_catalog(&state.commercial_catalog, &offers, plan)?;
    billing::start_checkout(
        &state.pool,
        &state.billing,
        &state.config.public_base_url,
        &tenant.establishment.id,
        method,
        &quote,
    )
    .await?;
    Ok(Redirect::to(BILLING_PATH))
}

pub async fn reconcile(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    billing_environment(&state)?;
    authorize_mutation(&state, &tenant).await?;
    let linked =
        billing::reconcile_checkout(&state.pool, &state.billing, &tenant.establishment.id).await?;
    Ok(with_flash_redirect(
        jar,
        BILLING_PATH,
        !linked,
        if linked {
            "billing.reconciled"
        } else {
            "billing.status_verifying"
        },
        state.config.cookie_secure,
    ))
}

#[derive(Deserialize)]
pub struct CancelForm {
    _csrf: String,
    subscription: String,
    confirm: Option<String>,
}

pub async fn cancel(
    State(state): State<AppState>,
    tenant: TenantContext,
    jar: CookieJar,
    Form(form): Form<CancelForm>,
) -> AppResult<Response> {
    verify_csrf(&tenant.auth, &form._csrf)?;
    billing_environment(&state)?;
    authorize_mutation(&state, &tenant).await?;
    if form.confirm.as_deref() != Some("yes") {
        return Err(AppError::Validation("error.billing_confirm_cancellation"));
    }
    billing::cancel_subscription(
        &state.pool,
        &state.billing,
        &tenant.establishment.id,
        &form.subscription,
    )
    .await?;
    Ok(with_flash_redirect(
        jar,
        BILLING_PATH,
        false,
        "billing.cancellation_saved",
        state.config.cookie_secure,
    ))
}

pub(crate) fn billing_environment(state: &AppState) -> AppResult<&'static str> {
    state
        .billing
        .environment()
        .ok_or(AppError::NotFound("error.not_found"))
}

/// Hosted checkout link: stored by Stripe, derived from the id for Asaas.
fn hosted_checkout_url(state: &AppState, row: &queries::Checkout) -> Option<String> {
    if let Some(url) = &row.checkout_url {
        return Some(url.clone());
    }
    if row.provider != PaymentProvider::Asaas.as_str() {
        return None;
    }
    let id = Uuid::parse_str(row.checkout_id.as_deref()?).ok()?;
    Some(state.billing.asaas.as_ref()?.checkout_url(id).to_string())
}

fn charge_view(charge: &billing_inter::InterCharge) -> ChargeView {
    let status_key = match charge.status.as_str() {
        "reserved" | "issued" | "EM_PROCESSAMENTO" => "billing.charge_issuing",
        _ => "billing.charge_pending",
    };
    ChargeView {
        amount: format_price(charge.amount_centavos, Locale::PtBr),
        due_date: charge.due_date,
        pix_copy_paste: charge.pix_copy_paste.clone(),
        digitable_line: charge.digitable_line.clone(),
        status_key,
    }
}

pub(crate) async fn authorize_mutation(state: &AppState, tenant: &TenantContext) -> AppResult<()> {
    if !Operation::ManageBilling.permits(tenant.role) {
        return Err(AppError::Forbidden("error.billing_owner_required"));
    }
    if state
        .rate_limiters
        .billing_establishment
        .check_key(&tenant.establishment.id)
        .is_err()
    {
        return Err(AppError::RateLimited);
    }
    Ok(())
}
