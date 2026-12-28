use sqlx::SqlitePool;

use crate::domain::connect::{ConnectScope, MAX_ACTIVE_CREDENTIALS};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CredentialRow {
    pub id: String,
    pub establishment_id: String,
    pub label: String,
    pub prefix: String,
    pub last4: String,
    pub created_by: Option<String>,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuthCredentialRow {
    pub id: String,
    pub establishment_id: String,
    pub secret_hash: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
    pub creator_is_member: bool,
}

#[derive(Debug, Clone)]
pub struct NewCredential<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub label: &'a str,
    pub prefix: &'a str,
    pub secret_hash: &'a str,
    pub last4: &'a str,
    pub created_by: &'a str,
    pub expires_at: Option<&'a str>,
    pub scopes: &'a [ConnectScope],
    pub now: &'a str,
}

pub async fn insert(pool: &SqlitePool, cred: &NewCredential<'_>) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    // The secret was shown only in the first answer, so a repeated form cannot show it again.
    let already_issued: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM connect_credentials WHERE id = ?)")
            .bind(cred.id)
            .fetch_one(&mut *tx)
            .await?;
    if already_issued {
        return Err(AppError::Conflict(
            "connect.error.credential_already_issued",
        ));
    }
    let active_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connect_credentials
         WHERE establishment_id = ?
           AND revoked_at IS NULL
           AND (expires_at IS NULL OR expires_at > ?)",
    )
    .bind(cred.establishment_id)
    .bind(cred.now)
    .fetch_one(&mut *tx)
    .await?;

    if active_count >= MAX_ACTIVE_CREDENTIALS {
        return Err(AppError::Conflict("connect.error.credential_limit"));
    }

    sqlx::query(
        "INSERT INTO connect_credentials (
            id, establishment_id, label, prefix, secret_hash, last4,
            created_by, expires_at, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(cred.id)
    .bind(cred.establishment_id)
    .bind(cred.label)
    .bind(cred.prefix)
    .bind(cred.secret_hash)
    .bind(cred.last4)
    .bind(cred.created_by)
    .bind(cred.expires_at)
    .bind(cred.now)
    .execute(&mut *tx)
    .await?;

    for scope in cred.scopes {
        let sql = if scope.is_write() {
            "INSERT INTO connect_credential_write_scopes (credential_id, establishment_id, scope)
             VALUES (?, ?, ?)"
        } else if *scope == ConnectScope::AnalyticsRead {
            "INSERT INTO connect_credential_analytics_scopes (credential_id, establishment_id, scope)
             VALUES (?, ?, ?)"
        } else {
            "INSERT INTO connect_credential_scopes (credential_id, establishment_id, scope)
             VALUES (?, ?, ?)"
        };
        sqlx::query(sql)
            .bind(cred.id)
            .bind(cred.establishment_id)
            .bind(scope.as_str())
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn list_for_est(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<Vec<(CredentialRow, Vec<String>)>> {
    let rows: Vec<CredentialRow> = sqlx::query_as(
        "SELECT id, establishment_id, label, prefix, last4, created_by,
                expires_at, revoked_at, last_used_at, created_at
         FROM connect_credentials
         WHERE establishment_id = ?
         ORDER BY created_at DESC, id DESC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let scope_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT credential_id, scope
         FROM connect_credential_scopes
         WHERE establishment_id = ?1
         UNION ALL
         SELECT credential_id, scope
         FROM connect_credential_write_scopes
         WHERE establishment_id = ?1
         UNION ALL
         SELECT credential_id, scope
         FROM connect_credential_analytics_scopes
         WHERE establishment_id = ?1
         ORDER BY scope ASC",
    )
    .bind(est_id)
    .fetch_all(pool)
    .await?;

    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let scopes = scope_rows
            .iter()
            .filter(|(cid, _)| cid == &row.id)
            .map(|(_, s)| s.clone())
            .collect();
        result.push((row, scopes));
    }
    Ok(result)
}

pub async fn find_for_auth(
    pool: &SqlitePool,
    prefix: &str,
) -> AppResult<Option<(AuthCredentialRow, Vec<ConnectScope>)>> {
    let row: Option<AuthCredentialRow> = sqlx::query_as(
        "SELECT c.id, c.establishment_id, c.secret_hash, c.expires_at, c.revoked_at,
                c.last_used_at,
                EXISTS(
                    SELECT 1 FROM establishment_members m
                    WHERE m.establishment_id = c.establishment_id
                      AND m.account_id = c.created_by
                ) AS creator_is_member
         FROM connect_credentials c
         WHERE c.prefix = ?",
    )
    .bind(prefix)
    .fetch_optional(pool)
    .await?;

    let Some(cred) = row else {
        return Ok(None);
    };
    let raw_scopes: Vec<String> = sqlx::query_scalar(
        "SELECT scope FROM connect_credential_scopes
         WHERE credential_id = ?1 AND establishment_id = ?2
         UNION ALL
         SELECT scope FROM connect_credential_write_scopes
         WHERE credential_id = ?1 AND establishment_id = ?2
         UNION ALL
         SELECT scope FROM connect_credential_analytics_scopes
         WHERE credential_id = ?1 AND establishment_id = ?2
         ORDER BY scope ASC",
    )
    .bind(&cred.id)
    .bind(&cred.establishment_id)
    .fetch_all(pool)
    .await?;

    let scopes = raw_scopes
        .iter()
        .filter_map(|s| ConnectScope::parse(s))
        .collect();
    Ok(Some((cred, scopes)))
}

/// Records a use unless another request already recorded one after `stale_before`.
pub async fn touch_last_used(
    pool: &SqlitePool,
    est_id: &str,
    credential_id: &str,
    now: &str,
    stale_before: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE connect_credentials
         SET last_used_at = ?
         WHERE id = ? AND establishment_id = ? AND revoked_at IS NULL
           AND (last_used_at IS NULL OR last_used_at <= ?)",
    )
    .bind(now)
    .bind(credential_id)
    .bind(est_id)
    .bind(stale_before)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Whether the establishment ever set up an integration.
pub async fn has_integrations(pool: &SqlitePool, est_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM connect_credentials WHERE establishment_id = ?)
             OR EXISTS(SELECT 1 FROM connect_webhook_endpoints WHERE establishment_id = ?)",
    )
    .bind(est_id)
    .bind(est_id)
    .fetch_one(pool)
    .await?)
}

/// Revokes the credential, or leaves an already revoked one as it is. Answers whether the
/// establishment has it.
pub async fn revoke(
    pool: &SqlitePool,
    est_id: &str,
    credential_id: &str,
    revoked_by: &str,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE connect_credentials
         SET revoked_by = CASE WHEN revoked_at IS NULL THEN ? ELSE revoked_by END,
             revoked_at = COALESCE(revoked_at, ?)
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(revoked_by)
    .bind(now)
    .bind(credential_id)
    .bind(est_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}
