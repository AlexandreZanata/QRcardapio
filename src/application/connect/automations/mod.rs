//! Use cases for managing QR Connect automations.

pub mod consumer;
pub mod recipes;
pub mod runner;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::automations::{
    AutomationRecipe, DisabledReason, parse_threshold_centavos, parse_webhook_trigger_event,
};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{connect_automations, connect_webhooks};

pub struct CreateAutomationInput<'a> {
    pub form_id: Option<Uuid>,
    pub recipe: &'a str,
    pub trigger_event: Option<&'a str>,
    pub amount_raw: Option<&'a str>,
    pub webhook_endpoint_id: Option<&'a str>,
}

#[allow(clippy::too_many_arguments)]
pub async fn create_automation(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    account_id: &str,
    role: MemberRole,
    input: CreateAutomationInput<'_>,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectAutomationManage,
        billing_date(now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;

    let recipe = AutomationRecipe::parse(input.recipe).ok_or(AppError::Validation(
        "connect.automations.error.invalid_recipe",
    ))?;
    let (trigger_event, amount_centavos, webhook_endpoint_id) = match recipe {
        AutomationRecipe::AcceptUpTo => {
            let amount = parse_threshold_centavos(input.amount_raw.unwrap_or_default())?;
            (
                recipe.fixed_trigger().expect("fixed trigger").as_str(),
                Some(amount),
                None,
            )
        }
        AutomationRecipe::WebhookAbove => {
            authorize_with_catalog(
                pool,
                catalog,
                enforcement,
                establishment_id,
                role,
                Operation::ConnectWebhookConfigure,
                billing_date(now),
            )
            .await?
            .map_err(|denial| denial.into_error())?;
            let event = parse_webhook_trigger_event(input.trigger_event.unwrap_or_default())?;
            let amount = parse_threshold_centavos(input.amount_raw.unwrap_or_default())?;
            let endpoint_id = input
                .webhook_endpoint_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(AppError::Validation(
                    "connect.automations.error.endpoint_required",
                ))?;
            let endpoint = connect_webhooks::find_for_est(pool, establishment_id, endpoint_id)
                .await?
                .ok_or(AppError::Validation(
                    "connect.automations.error.endpoint_missing",
                ))?;
            let subscribed: Vec<String> =
                serde_json::from_str(&endpoint.event_types_json).unwrap_or_default();
            if subscribed.iter().any(|ev| ev == event.as_str()) {
                return Err(AppError::Validation(
                    "connect.automations.error.endpoint_already_subscribed",
                ));
            }
            (event.as_str(), Some(amount), Some(endpoint_id))
        }
        AutomationRecipe::CompletePickupOnPayment => (
            recipe.fixed_trigger().expect("fixed trigger").as_str(),
            None,
            None,
        ),
    };

    let id = input.form_id.unwrap_or_else(Uuid::now_v7).to_string();
    connect_automations::insert_automation(
        pool,
        &connect_automations::NewAutomation {
            id: &id,
            establishment_id,
            recipe: recipe.as_str(),
            trigger_event,
            amount_centavos,
            webhook_endpoint_id,
            enabled_at_ms: now.timestamp_millis(),
            created_by: account_id,
            now: &now.to_rfc3339(),
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn enable_automation(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    automation_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectAutomationManage,
        billing_date(now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;

    let existing = connect_automations::find_for_est(pool, establishment_id, automation_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if AutomationRecipe::parse(&existing.recipe)
        .is_some_and(AutomationRecipe::requires_webhook_manage)
    {
        authorize_with_catalog(
            pool,
            catalog,
            enforcement,
            establishment_id,
            role,
            Operation::ConnectWebhookConfigure,
            billing_date(now),
        )
        .await?
        .map_err(|denial| denial.into_error())?;
    }
    connect_automations::enable(
        pool,
        establishment_id,
        automation_id,
        now.timestamp_millis(),
        &now.to_rfc3339(),
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn disable_automation(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    automation_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !super::access::module_is_available(catalog) {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectAutomationDisable,
        billing_date(now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    if !connect_automations::disable(
        pool,
        establishment_id,
        automation_id,
        DisabledReason::Manual.as_str(),
        &now.to_rfc3339(),
    )
    .await?
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn delete_automation(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    automation_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !super::access::module_is_available(catalog) {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectAutomationDisable,
        billing_date(now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;
    if !connect_automations::delete(pool, establishment_id, automation_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}
