//! Use cases for managing QR Connect outbound webhook endpoints.

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::config::ConnectWebhookKey;
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::{
    SECRET_ROTATION_OVERLAP_HOURS, validate_label, validate_webhook_event_types,
};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::connect::{HostResolver, validate_and_resolve};
use crate::infrastructure::database::queries::connect_webhooks::{self, NewWebhookEndpoint};

pub struct CreateWebhookInput<'a> {
    /// Identifies the form that was sent, so sending it again creates nothing.
    pub form_id: Option<Uuid>,
    pub label: &'a str,
    pub url: &'a str,
    pub event_types: &'a [String],
}

pub struct WebhookSecretResult {
    pub endpoint_id: String,
    pub label: String,
    pub secret_version: i64,
    pub signing_secret: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn create_endpoint(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    webhook_key: Option<&ConnectWebhookKey>,
    resolver: &dyn HostResolver,
    allow_loopback_http: bool,
    establishment_id: &str,
    account_id: &str,
    role: MemberRole,
    input: CreateWebhookInput<'_>,
    now: DateTime<Utc>,
) -> AppResult<WebhookSecretResult> {
    if let Err(denial) = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectWebhookConfigure,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }
    let key = webhook_key.ok_or(AppError::Unavailable("connect.error.webhook_key_missing"))?;
    let label = validate_label(input.label)?;
    let events = validate_webhook_event_types(input.event_types)?;
    let trimmed_url = input.url.trim();
    validate_and_resolve(trimmed_url, resolver, allow_loopback_http)
        .await
        .map_err(AppError::Validation)?;

    let endpoint_id = input.form_id.unwrap_or_else(Uuid::now_v7).to_string();
    let events_json = serde_json::to_string(&events)
        .map_err(|e| AppError::Internal(format!("serialize webhook events: {e}")))?;
    let secret_version = connect_webhooks::insert(
        pool,
        &NewWebhookEndpoint {
            id: &endpoint_id,
            establishment_id,
            // The id may come from a form whose endpoint was deleted. Starting at the current time
            // keeps the new endpoint from repeating a secret of the deleted one.
            secret_version: now.timestamp_millis(),
            label: &label,
            url: trimmed_url,
            event_types_json: &events_json,
            created_by: account_id,
            now: &now.to_rfc3339(),
        },
    )
    .await?;

    let signing_secret = key.derive_endpoint_secret(establishment_id, &endpoint_id, secret_version);
    Ok(WebhookSecretResult {
        endpoint_id,
        label,
        secret_version,
        signing_secret,
    })
}

/// Replaces the signing secret that the caller saw as `expected_version`. Repeating the request
/// (a reload or a double click) during the overlap returns the same new secret and changes
/// nothing: a second rotation would drop the secret that the receiver still uses.
#[allow(clippy::too_many_arguments)]
pub async fn rotate_secret(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    webhook_key: Option<&ConnectWebhookKey>,
    establishment_id: &str,
    role: MemberRole,
    endpoint_id: &str,
    expected_version: i64,
    now: DateTime<Utc>,
) -> AppResult<WebhookSecretResult> {
    if let Err(denial) = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectWebhookConfigure,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }
    let key = webhook_key.ok_or(AppError::Unavailable("connect.error.webhook_key_missing"))?;
    let overlap_ms = (now + Duration::hours(SECRET_ROTATION_OVERLAP_HOURS)).timestamp_millis();
    let rotated = connect_webhooks::rotate_secret(
        pool,
        establishment_id,
        endpoint_id,
        expected_version,
        overlap_ms,
        &now.to_rfc3339(),
    )
    .await?;
    let endpoint = connect_webhooks::find_for_est(pool, establishment_id, endpoint_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let repeated = endpoint.previous_secret_version == Some(expected_version)
        && endpoint
            .previous_secret_expires_at_ms
            .is_some_and(|expires_at| expires_at > now.timestamp_millis());
    if rotated.is_none() && !repeated {
        return Err(AppError::Conflict("connect.error.webhook_outdated"));
    }
    let secret_version = rotated.unwrap_or(endpoint.secret_version);
    let signing_secret = key.derive_endpoint_secret(establishment_id, endpoint_id, secret_version);
    Ok(WebhookSecretResult {
        endpoint_id: endpoint.id,
        label: endpoint.label,
        secret_version,
        signing_secret,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn enable_endpoint(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    webhook_key: Option<&ConnectWebhookKey>,
    resolver: &dyn HostResolver,
    allow_loopback_http: bool,
    establishment_id: &str,
    role: MemberRole,
    endpoint_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if let Err(denial) = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectWebhookConfigure,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }
    if webhook_key.is_none() {
        return Err(AppError::Unavailable("connect.error.webhook_key_missing"));
    }
    let existing = connect_webhooks::find_for_est(pool, establishment_id, endpoint_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    validate_and_resolve(&existing.url, resolver, allow_loopback_http)
        .await
        .map_err(AppError::Validation)?;
    connect_webhooks::enable(pool, establishment_id, endpoint_id, &now.to_rfc3339()).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn disable_endpoint(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    endpoint_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !super::access::module_is_available(catalog) {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    if let Err(denial) = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectWebhookDisable,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }
    if !connect_webhooks::disable(pool, establishment_id, endpoint_id, &now.to_rfc3339()).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn delete_endpoint(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
    endpoint_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    if !super::access::module_is_available(catalog) {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    if let Err(denial) = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectWebhookDisable,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }
    if !connect_webhooks::delete(pool, establishment_id, endpoint_id).await? {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}
