//! Custom domain management use cases (add, verify, remove, ask, canonical origin).

pub mod dns_txt;
pub mod host_map;
pub mod verifier;

use chrono::Utc;
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::entitlements::Enforcement;
use crate::domain::billing::billing_now;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::custom_domain::{normalize_hostname, platform_hosts_from_base_url};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::custom_domain_canonicals::find_served_hostname;
use crate::infrastructure::database::queries::custom_domains::{self as queries, CustomDomainRow};
use crate::infrastructure::security::generate_token_32;

pub use host_map::{CustomDomainHostMap, is_establishment_domain_eligible};
pub use verifier::{DomainVerifier, OwnershipVerifier};

pub async fn list_domains(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<CustomDomainRow>> {
    queries::list_for_establishment(pool, establishment_id).await
}

pub async fn add_domain(
    pool: &SqlitePool,
    establishment_id: &str,
    public_base_url: &str,
    raw_hostname: &str,
) -> AppResult<CustomDomainRow> {
    let platform_hosts = platform_hosts_from_base_url(public_base_url);
    let hostname = normalize_hostname(raw_hostname, &platform_hosts)?;
    let token = generate_token_32()?;
    let id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    queries::insert_pending(pool, &id, establishment_id, &hostname, &token, &now).await?;
    Ok(CustomDomainRow {
        id,
        establishment_id: establishment_id.to_owned(),
        hostname,
        verification_token: token,
        status: "pending".to_owned(),
        last_check_error: None,
        last_checked_at: None,
        verified_at: None,
        served_at: None,
        revoked_at: None,
        created_at: now.clone(),
        updated_at: now,
    })
}

pub async fn verify_domain(
    pool: &SqlitePool,
    verifier: &dyn DomainVerifier,
    host_map: &CustomDomainHostMap,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    domain_id: &str,
) -> AppResult<()> {
    let row = queries::find_for_establishment(pool, establishment_id, domain_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if row.status == "verified" {
        let _ = host_map
            .refresh(pool, catalog, enforcement, billing_now().date_naive())
            .await;
        return Ok(());
    }
    let now = Utc::now().to_rfc3339();
    match verifier
        .verify(&row.hostname, &row.verification_token)
        .await
    {
        Ok(()) => {
            let proven = &row.verification_token;
            let updated =
                queries::mark_verified(pool, establishment_id, domain_id, proven, &now).await?;
            // Another establishment proved the domain during this check, so the token changed.
            if !updated {
                return Err(AppError::Validation(dns_txt::TXT_MISMATCH));
            }
            let _ = host_map
                .refresh(pool, catalog, enforcement, billing_now().date_naive())
                .await;
            Ok(())
        }
        Err(error_key) => {
            queries::record_check_failure(pool, establishment_id, domain_id, error_key, &now)
                .await?;
            Err(AppError::Validation(error_key))
        }
    }
}

pub async fn remove_domain(
    pool: &SqlitePool,
    host_map: &CustomDomainHostMap,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    domain_id: &str,
) -> AppResult<()> {
    let deleted = queries::delete_for_establishment(pool, establishment_id, domain_id).await?;
    if !deleted {
        return Err(AppError::NotFound("error.not_found"));
    }
    let _ = host_map
        .refresh(pool, catalog, enforcement, billing_now().date_naive())
        .await;
    Ok(())
}

/// Evaluates whether Caddy's on-demand TLS `ask` endpoint approves certificate issuance/renewal.
pub async fn is_tls_domain_allowed(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    public_base_url: &str,
    raw_domain: &str,
) -> AppResult<bool> {
    let platform_hosts = platform_hosts_from_base_url(public_base_url);
    let Ok(hostname) = normalize_hostname(raw_domain, &platform_hosts) else {
        return Ok(false);
    };
    let Some(row) = queries::find_verified_by_hostname(pool, &hostname).await? else {
        return Ok(false);
    };
    is_establishment_domain_eligible(
        pool,
        catalog,
        enforcement,
        &row.establishment_id,
        billing_now().date_naive(),
    )
    .await
}

/// Returns `Some("https://{hostname}")` when the establishment has a verified, entitled custom
/// domain that this platform already answers for. A domain is verified while its DNS still points
/// elsewhere, so until then the canonical URL must stay on the platform.
pub async fn active_canonical_origin(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
) -> AppResult<Option<String>> {
    let Some(hostname) = find_served_hostname(pool, establishment_id).await? else {
        return Ok(None);
    };
    let eligible = is_establishment_domain_eligible(
        pool,
        catalog,
        enforcement,
        establishment_id,
        billing_now().date_naive(),
    )
    .await?;
    Ok(eligible.then(|| format!("https://{hostname}")))
}
