//! SQLite queries for custom domains (ADR-018).

use serde_json::json;
use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::domain::custom_domain::MAX_DOMAINS_PER_ESTABLISHMENT;
use crate::domain::events::{EventType, NewEvent};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::domain_events;
use crate::infrastructure::security::generate_token_32;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomDomainRow {
    pub id: String,
    pub establishment_id: String,
    pub hostname: String,
    pub verification_token: String,
    pub status: String,
    pub last_check_error: Option<String>,
    pub last_checked_at: Option<String>,
    pub verified_at: Option<String>,
    pub served_at: Option<String>,
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VerifiedHostRow {
    pub establishment_id: String,
    pub hostname: String,
    pub slug: String,
    pub is_published: bool,
    pub served: bool,
}

pub async fn list_for_establishment(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<CustomDomainRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, hostname, verification_token, status,
                last_check_error, last_checked_at, verified_at, served_at, revoked_at,
                created_at, updated_at
         FROM custom_domains
         WHERE establishment_id = ?
         ORDER BY created_at DESC, id DESC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn find_for_establishment(
    pool: &SqlitePool,
    establishment_id: &str,
    domain_id: &str,
) -> AppResult<Option<CustomDomainRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, hostname, verification_token, status,
                last_check_error, last_checked_at, verified_at, served_at, revoked_at,
                created_at, updated_at
         FROM custom_domains
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(domain_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn find_verified_by_hostname(
    pool: &SqlitePool,
    hostname: &str,
) -> AppResult<Option<CustomDomainRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, hostname, verification_token, status,
                last_check_error, last_checked_at, verified_at, served_at, revoked_at,
                created_at, updated_at
         FROM custom_domains
         WHERE hostname = ? AND status = 'verified'",
    )
    .bind(hostname)
    .fetch_optional(pool)
    .await?)
}

pub async fn list_verified_with_slugs(
    pool: &SqlitePool,
    limit: i64,
) -> AppResult<Vec<VerifiedHostRow>> {
    Ok(sqlx::query_as(
        "SELECT d.establishment_id, d.hostname, e.slug, e.is_published,
                d.served_at IS NOT NULL AS served
         FROM custom_domains d
         INNER JOIN establishments e ON e.id = d.establishment_id
         WHERE d.status = 'verified'
         ORDER BY d.verified_at ASC, d.id ASC
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn insert_pending(
    pool: &SqlitePool,
    id: &str,
    establishment_id: &str,
    hostname: &str,
    verification_token: &str,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM custom_domains WHERE establishment_id = ?")
            .bind(establishment_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_DOMAINS_PER_ESTABLISHMENT {
        return Err(AppError::Validation("domains.error.limit_reached"));
    }
    let res = sqlx::query(
        "INSERT INTO custom_domains (
            id, establishment_id, hostname, verification_token, status,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'pending', ?, ?)",
    )
    .bind(id)
    .bind(establishment_id)
    .bind(hostname)
    .bind(verification_token)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await;

    match res {
        Ok(_) => {
            append_domain_event(&mut tx, establishment_id, id, "added").await?;
            tx.commit().await?;
            Ok(())
        }
        Err(err) if err.to_string().contains("UNIQUE") => {
            Err(AppError::Conflict("domains.error.already_registered"))
        }
        Err(err) => Err(err.into()),
    }
}

/// Marks a domain verified, if `proven_token` is still its token. Proof of control wins: any other
/// establishment holding the same hostname as verified is revoked in the same transaction.
///
/// Every other row of the hostname gets a new token. TXT records coexist, so a record published
/// for a previous holder would otherwise let that holder take the domain back.
pub async fn mark_verified(
    pool: &SqlitePool,
    establishment_id: &str,
    domain_id: &str,
    proven_token: &str,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let hostname: Option<String> = sqlx::query_scalar(
        "SELECT hostname FROM custom_domains
         WHERE establishment_id = ? AND id = ? AND verification_token = ?",
    )
    .bind(establishment_id)
    .bind(domain_id)
    .bind(proven_token)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(hostname) = hostname else {
        return Ok(false);
    };
    let displaced: Vec<(String, String)> = sqlx::query_as(
        "UPDATE custom_domains
         SET status = 'revoked', revoked_at = ?, updated_at = ?
         WHERE hostname = ? AND status = 'verified' AND id <> ?
         RETURNING id, establishment_id",
    )
    .bind(now)
    .bind(now)
    .bind(&hostname)
    .bind(domain_id)
    .fetch_all(&mut *tx)
    .await?;
    for (old_id, old_establishment_id) in &displaced {
        append_domain_event(&mut tx, old_establishment_id, old_id, "revoked").await?;
    }
    let others: Vec<String> =
        sqlx::query_scalar("SELECT id FROM custom_domains WHERE hostname = ? AND id <> ?")
            .bind(&hostname)
            .bind(domain_id)
            .fetch_all(&mut *tx)
            .await?;
    for other_id in &others {
        sqlx::query("UPDATE custom_domains SET verification_token = ? WHERE id = ?")
            .bind(generate_token_32()?)
            .bind(other_id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE custom_domains
         SET status = 'verified', last_check_error = NULL, last_checked_at = ?,
             verified_at = COALESCE(verified_at, ?), served_at = NULL, revoked_at = NULL,
             updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(now)
    .bind(now)
    .bind(now)
    .bind(establishment_id)
    .bind(domain_id)
    .execute(&mut *tx)
    .await?;
    append_domain_event(&mut tx, establishment_id, domain_id, "verified").await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn record_check_failure(
    pool: &SqlitePool,
    establishment_id: &str,
    domain_id: &str,
    error_key: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE custom_domains
         SET last_check_error = ?, last_checked_at = ?, updated_at = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(error_key)
    .bind(now)
    .bind(now)
    .bind(establishment_id)
    .bind(domain_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_for_establishment(
    pool: &SqlitePool,
    establishment_id: &str,
    domain_id: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let res = sqlx::query("DELETE FROM custom_domains WHERE establishment_id = ? AND id = ?")
        .bind(establishment_id)
        .bind(domain_id)
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() == 0 {
        return Ok(false);
    }
    append_domain_event(&mut tx, establishment_id, domain_id, "removed").await?;
    tx.commit().await?;
    Ok(true)
}

async fn append_domain_event(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    domain_id: &str,
    action: &'static str,
) -> AppResult<()> {
    domain_events::append(
        tx,
        &NewEvent::new(
            EventType::CustomDomainChanged,
            establishment_id,
            domain_id,
            json!({
                "domain_id": domain_id,
                "action": action,
            }),
        ),
    )
    .await?;
    Ok(())
}
