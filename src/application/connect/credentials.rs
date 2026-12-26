//! Use cases for issuing, revoking, and authenticating QR Connect API credentials.

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::{
    CREDENTIAL_TOUCH_INTERVAL_SECS, ConnectScope, GeneratedCredential, is_credential_expired,
    parse_credential_prefix, parse_optional_expiry_date, sha256_hex, validate_label,
    validate_scopes,
};
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::connect_credentials::{self, NewCredential};
use crate::infrastructure::security::constant_time_eq;

/// A credential whose secret was verified.
#[derive(Debug, Clone)]
pub struct AuthenticatedCredential {
    pub id: String,
    pub establishment_id: String,
    pub scopes: Vec<ConnectScope>,
}

impl AuthenticatedCredential {
    pub fn has_scope(&self, required: ConnectScope) -> bool {
        self.scopes.contains(&required)
    }
}

pub enum CredentialCheck {
    Active(AuthenticatedCredential),
    /// The secret is right, but the credential was revoked, expired or lost its creator.
    Inactive(AuthenticatedCredential),
    Unknown,
}

pub struct IssueCredentialInput<'a> {
    /// Identifies the form that was sent, so sending it again creates nothing.
    pub form_id: Option<Uuid>,
    pub label: &'a str,
    pub scopes: &'a [String],
    pub expires_on: Option<&'a str>,
}

/// Has no `Debug`, so the plaintext cannot reach a log line.
pub struct IssuedCredential {
    pub id: String,
    pub label: String,
    pub last4: String,
    pub scopes: Vec<ConnectScope>,
    pub plaintext_secret: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn issue_credential(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    account_id: &str,
    role: MemberRole,
    input: IssueCredentialInput<'_>,
    now: DateTime<Utc>,
) -> AppResult<IssuedCredential> {
    if let Err(denial) = authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::ConnectCredentialIssue,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }

    let label = validate_label(input.label)?;
    let scopes = validate_scopes(input.scopes)?;
    let expires_at = parse_optional_expiry_date(input.expires_on, now)?;
    let generated = GeneratedCredential::generate()?;
    let id = input.form_id.unwrap_or_else(Uuid::now_v7).to_string();
    let now_str = now.to_rfc3339();

    connect_credentials::insert(
        pool,
        &NewCredential {
            id: &id,
            establishment_id,
            label: &label,
            prefix: &generated.prefix,
            secret_hash: &generated.secret_hash,
            last4: &generated.last4,
            created_by: account_id,
            expires_at: expires_at.as_deref(),
            scopes: &scopes,
            now: &now_str,
        },
    )
    .await?;

    Ok(IssuedCredential {
        id,
        label,
        last4: generated.last4,
        scopes,
        plaintext_secret: generated.plaintext,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn revoke_credential(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    account_id: &str,
    role: MemberRole,
    credential_id: &str,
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
        Operation::ConnectCredentialRevoke,
        billing_date(now),
    )
    .await?
    {
        return Err(denial.into_error());
    }

    let found = connect_credentials::revoke(
        pool,
        establishment_id,
        credential_id,
        account_id,
        &now.to_rfc3339(),
    )
    .await?;
    if !found {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

/// Validates a Bearer token by prefix lookup, constant-time SHA-256 verification,
/// revocation/expiry checks, and confirming its creating member still belongs to the tenant.
pub async fn authenticate_credential(
    pool: &SqlitePool,
    raw_token: &str,
    now: DateTime<Utc>,
) -> AppResult<CredentialCheck> {
    let Some(prefix) = parse_credential_prefix(raw_token) else {
        return Ok(CredentialCheck::Unknown);
    };
    let Some((row, scopes)) = connect_credentials::find_for_auth(pool, prefix).await? else {
        return Ok(CredentialCheck::Unknown);
    };
    let candidate_hash = sha256_hex(raw_token);
    if !constant_time_eq(&candidate_hash, &row.secret_hash) {
        return Ok(CredentialCheck::Unknown);
    }
    let cred = AuthenticatedCredential {
        id: row.id,
        establishment_id: row.establishment_id,
        scopes,
    };
    if row.revoked_at.is_some()
        || !row.creator_is_member
        || is_credential_expired(row.expires_at.as_deref(), now)
    {
        return Ok(CredentialCheck::Inactive(cred));
    }

    // Reads take the write lock at most once per interval for each credential.
    let stale_before = (now - Duration::seconds(CREDENTIAL_TOUCH_INTERVAL_SECS)).to_rfc3339();
    if row
        .last_used_at
        .as_deref()
        .is_none_or(|last_used| last_used <= stale_before.as_str())
        && let Err(error) = connect_credentials::touch_last_used(
            pool,
            &cred.establishment_id,
            &cred.id,
            &now.to_rfc3339(),
            &stale_before,
        )
        .await
    {
        tracing::warn!(%error, credential_id = %cred.id, "QR Connect last use was not recorded");
    }

    Ok(CredentialCheck::Active(cred))
}
