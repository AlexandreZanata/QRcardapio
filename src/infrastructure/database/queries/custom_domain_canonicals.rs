//! SQLite queries that decide and track the canonical origin of live menus (ADR-018).

use sqlx::SqlitePool;

use crate::error::AppResult;

/// Persists the first time each hostname was answered by this platform.
pub async fn record_served(pool: &SqlitePool, hostnames: &[String], now: &str) -> AppResult<()> {
    for hostname in hostnames {
        sqlx::query(
            "UPDATE custom_domains SET served_at = ?, updated_at = ?
             WHERE hostname = ? AND status = 'verified' AND served_at IS NULL",
        )
        .bind(now)
        .bind(now)
        .bind(hostname)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Oldest verified hostname of the establishment that this platform already answers for.
pub async fn find_served_hostname(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT hostname FROM custom_domains
         WHERE establishment_id = ? AND status = 'verified' AND served_at IS NOT NULL
         ORDER BY verified_at ASC, id ASC
         LIMIT 1",
    )
    .bind(establishment_id)
    .fetch_optional(pool)
    .await?)
}

/// Records the custom origin written into the live menu, or that it uses the platform address.
pub async fn set_published_origin(
    pool: &SqlitePool,
    establishment_id: &str,
    origin: Option<&str>,
    now: &str,
) -> AppResult<()> {
    let query = match origin {
        Some(origin) => sqlx::query(
            "INSERT INTO published_canonical_origins (establishment_id, origin, updated_at)
             VALUES (?, ?, ?)
             ON CONFLICT(establishment_id) DO UPDATE SET
                 origin = excluded.origin,
                 updated_at = excluded.updated_at",
        )
        .bind(establishment_id)
        .bind(origin)
        .bind(now),
        None => sqlx::query("DELETE FROM published_canonical_origins WHERE establishment_id = ?")
            .bind(establishment_id),
    };
    query.execute(pool).await?;
    Ok(())
}

/// Live menus without a pending draft that use, or could now use, a custom origin:
/// `(establishment_id, origin written into the live menu)`.
pub async fn list_canonical_candidates(
    pool: &SqlitePool,
) -> AppResult<Vec<(String, Option<String>)>> {
    Ok(sqlx::query_as(
        "SELECT e.id, p.origin
         FROM establishments e
         LEFT JOIN published_canonical_origins p ON p.establishment_id = e.id
         WHERE e.is_published = 1 AND e.has_unpublished_changes = 0
           AND e.id IN (
               SELECT establishment_id FROM published_canonical_origins
               UNION
               SELECT establishment_id FROM custom_domains
               WHERE status = 'verified' AND served_at IS NOT NULL
           )
         ORDER BY e.id ASC",
    )
    .fetch_all(pool)
    .await?)
}
