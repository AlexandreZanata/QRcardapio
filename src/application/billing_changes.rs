//! Modular subscription changes: add/remove/replace modules and change billing cycle
//! on an establishment's single consolidated subscription.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::billing::provider_error;
use crate::application::commercial;
use crate::application::payments::BillingGateways;
use crate::domain::billing::billing_now;
use crate::domain::commercial::{
    BillingCycle, CommercialCatalog, CurrentTerms, EffectiveMode, OfferRef,
    SubscriptionChangeQuote, compute_change_quote,
};
use crate::domain::payments::PaymentProvider;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{
    billing as billing_queries, commercial_changes as queries,
};

#[derive(Debug, Clone)]
pub struct ActiveSubscriptionSummary {
    pub subscription_id: String,
    pub provider: PaymentProvider,
    pub terms: CurrentTerms,
    pub can_modify_online: bool,
}

/// Loads the establishment's current consolidated subscription terms (latest applied change
/// or initial checkout snapshot) and whether the active gateway supports automated updates.
pub async fn current_summary(
    pool: &SqlitePool,
    gateways: &BillingGateways,
    env: &str,
    establishment_id: &str,
    today: NaiveDate,
) -> AppResult<Option<ActiveSubscriptionSummary>> {
    let Some(checkout) = billing_queries::current_checkout(pool, env, establishment_id).await?
    else {
        return Ok(None);
    };
    let Some(subscription_id) = checkout.subscription_id else {
        return Ok(None);
    };
    let Some(active) =
        queries::current_contract_for_subscription(pool, env, establishment_id, &subscription_id)
            .await?
    else {
        return Ok(None);
    };
    let Some((period_end, plan_months, _)) =
        queries::effective_paid_coverage(pool, env, establishment_id, today).await?
    else {
        return Ok(None);
    };
    let offers = queries::offers_for_contract(pool, &active.contract_id).await?;
    let offer_codes: BTreeSet<String> = offers
        .into_iter()
        .map(|row| format!("{}:{}", row.offer_kind, row.offer_code))
        .collect();
    let cycle = BillingCycle::from_months(active.cycle_months)
        .or_else(|| BillingCycle::from_months(plan_months))
        .unwrap_or(BillingCycle::Monthly);
    let period_start = queries::add_months_floor(period_end, -cycle.months());
    let provider = PaymentProvider::parse(&checkout.provider).unwrap_or(PaymentProvider::Asaas);
    let can_modify_online = match provider {
        PaymentProvider::Stripe => gateways
            .stripe
            .as_ref()
            .is_some_and(|client| client.has_api_key()),
        PaymentProvider::Inter => gateways.inter.is_some(),
        PaymentProvider::Asaas => false,
    };
    Ok(Some(ActiveSubscriptionSummary {
        subscription_id,
        provider,
        terms: CurrentTerms {
            contract_id: active.contract_id,
            cycle,
            total_centavos: active.total_centavos,
            offer_codes,
            period_start,
            period_end,
        },
        can_modify_online,
    }))
}

pub async fn preview_change(
    pool: &SqlitePool,
    gateways: &BillingGateways,
    commercial_catalog: &CommercialCatalog,
    establishment_id: &str,
    offers: &[OfferRef],
    cycle: BillingCycle,
    requested_mode: EffectiveMode,
) -> AppResult<SubscriptionChangeQuote> {
    let env = gateways
        .environment()
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    let Some(summary) = current_summary(pool, gateways, env, establishment_id, today).await? else {
        return Err(AppError::Conflict("error.billing_subscription_changed"));
    };
    let new_quote = commercial::quote_checkout_with_catalog(commercial_catalog, offers, cycle)?;
    compute_change_quote(&summary.terms, new_quote, requested_mode, today)
        .map_err(|err| AppError::Validation(err.i18n_key()))
}

pub struct ChangeRequest<'a> {
    pub establishment_id: &'a str,
    pub requested_by_account_id: &'a str,
    pub offers: &'a [OfferRef],
    pub cycle: BillingCycle,
    pub requested_mode: EffectiveMode,
}

/// Schedules (or initiates immediate prorated upgrade for) a modular subscription change.
pub async fn request_change(
    pool: &SqlitePool,
    gateways: &BillingGateways,
    commercial_catalog: &CommercialCatalog,
    req: ChangeRequest<'_>,
) -> AppResult<String> {
    let ChangeRequest {
        establishment_id,
        requested_by_account_id,
        offers,
        cycle,
        requested_mode,
    } = req;
    let env = gateways
        .environment()
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    let Some(summary) = current_summary(pool, gateways, env, establishment_id, today).await? else {
        return Err(AppError::Conflict("error.billing_subscription_changed"));
    };
    if queries::pending_change(pool, env, establishment_id)
        .await?
        .is_some()
    {
        return Err(AppError::Conflict("error.billing_change_already_pending"));
    }
    if !summary.can_modify_online {
        return Err(AppError::Validation("error.billing_manage_with_provider"));
    }

    let new_quote = commercial::quote_checkout_with_catalog(commercial_catalog, offers, cycle)?;
    let change_quote = compute_change_quote(&summary.terms, new_quote, requested_mode, today)
        .map_err(|err| AppError::Validation(err.i18n_key()))?;
    let change_id = Uuid::now_v7().to_string();
    let to_contract_id = Uuid::now_v7().to_string();

    let (status, provider_ref) = match summary.provider {
        PaymentProvider::Stripe => {
            let client = gateways
                .stripe
                .as_ref()
                .ok_or(AppError::Validation("error.billing_manage_with_provider"))?;
            let sub_id = PaymentProvider::Stripe
                .unqualify(&summary.subscription_id)
                .ok_or(AppError::Conflict("error.billing_subscription_changed"))?;
            let delta = (change_quote.mode == EffectiveMode::Immediate)
                .then_some(change_quote.prorated_delta_centavos);
            let invoice = client
                .update_subscription_amount(sub_id, &change_id, &change_quote.new_quote, delta)
                .await
                .map_err(provider_error)?;
            match invoice {
                Some(inv_id) => (
                    "pending_payment",
                    Some(PaymentProvider::Stripe.qualify(&inv_id)),
                ),
                None => ("scheduled", None),
            }
        }
        PaymentProvider::Inter => {
            // Inter issues one charge per cycle, so changes naturally apply at next renewal.
            if change_quote.mode == EffectiveMode::Immediate {
                return Err(AppError::Validation(
                    "error.billing_change_next_renewal_only",
                ));
            }
            ("scheduled", None)
        }
        PaymentProvider::Asaas => {
            return Err(AppError::Validation("error.billing_manage_with_provider"));
        }
    };

    let inserted = queries::record_change(
        pool,
        &queries::NewContractChange {
            id: &change_id,
            env,
            establishment_id,
            subscription_id: &summary.subscription_id,
            from_contract_id: &summary.terms.contract_id,
            to_contract_id: &to_contract_id,
            provider: summary.provider.as_str(),
            provider_ref: provider_ref.as_deref(),
            requested_by_account_id,
            status,
            quote: &change_quote,
        },
    )
    .await?;
    if !inserted {
        return Err(AppError::Conflict("error.billing_change_already_pending"));
    }
    Ok(change_id)
}

/// Cancels a scheduled next-renewal change and restores the active contract's recurring amount
/// on Stripe when API-key mode is enabled.
pub async fn cancel_change(
    pool: &SqlitePool,
    gateways: &BillingGateways,
    commercial_catalog: &CommercialCatalog,
    establishment_id: &str,
    change_id: &str,
) -> AppResult<()> {
    let env = gateways
        .environment()
        .ok_or(AppError::NotFound("error.not_found"))?;
    let Some(row) = queries::find_change(pool, env, establishment_id, change_id).await? else {
        return Err(AppError::NotFound("error.not_found"));
    };
    if row.status != "scheduled" {
        return Err(AppError::Conflict("error.billing_change_not_cancellable"));
    }
    if row.provider == PaymentProvider::Stripe.as_str()
        && let Some(client) = gateways.stripe.as_ref().filter(|c| c.has_api_key())
    {
        let sub_id = PaymentProvider::Stripe
            .unqualify(&row.subscription_id)
            .ok_or(AppError::Conflict("error.billing_subscription_changed"))?;
        let active_offers = queries::offers_for_contract(pool, &row.from_contract_id).await?;
        let refs: Vec<OfferRef> = active_offers
            .iter()
            .filter_map(|item| {
                let kind = crate::domain::commercial::OfferKind::parse(&item.offer_kind)?;
                Some(OfferRef {
                    kind,
                    code: item.offer_code.clone(),
                })
            })
            .collect();
        let active_contract = queries::current_contract_for_subscription(
            pool,
            env,
            establishment_id,
            &row.subscription_id,
        )
        .await?
        .ok_or(AppError::Conflict("error.billing_subscription_changed"))?;
        let cycle = BillingCycle::from_months(active_contract.cycle_months)
            .unwrap_or(BillingCycle::Monthly);
        let restore_quote =
            commercial::quote_checkout_with_catalog(commercial_catalog, &refs, cycle)?;
        client
            .update_subscription_amount(
                sub_id,
                &format!("revert-{change_id}"),
                &restore_quote,
                None,
            )
            .await
            .map_err(provider_error)?;
    }
    if !queries::cancel_change(pool, env, establishment_id, change_id).await? {
        return Err(AppError::Conflict("error.billing_change_not_cancellable"));
    }
    Ok(())
}
