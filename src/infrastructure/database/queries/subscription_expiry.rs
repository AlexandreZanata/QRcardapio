//! Queries for the daily `SubscriptionExpired` event producer.

use chrono::{Duration, NaiveDate};
use sqlx::{SqliteConnection, SqlitePool};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExpiredContractCandidate {
    pub establishment_id: String,
    pub contract_id: String,
    pub ended_on: NaiveDate,
    pub renewing: bool,
}

/// Days that a contract with a live subscription waits after its end. The payment of the renewal
/// may be confirmed on the due day itself, so it waits one day even when the catalog gives no grace.
fn renewal_wait(grace_days: i64) -> Duration {
    Duration::days(grace_days.max(1))
}

/// Lists contracts whose latest effective period ended (after `renewal_wait` for renewing
/// contracts) within `(today - 7 days, today]` and is not superseded by any replacement contract
/// with a period ending on the same day or later.
pub async fn list_expired_candidates(
    pool: &SqlitePool,
    environment: &str,
    today: NaiveDate,
    grace_days: i64,
) -> AppResult<Vec<ExpiredContractCandidate>> {
    let mut conn = pool.acquire().await?;
    list_expired_candidates_in(&mut conn, environment, today, grace_days).await
}

pub(crate) async fn list_expired_candidates_in(
    conn: &mut SqliteConnection,
    environment: &str,
    today: NaiveDate,
    grace_days: i64,
) -> AppResult<Vec<ExpiredContractCandidate>> {
    let window_start = today - Duration::days(7);
    let max_cutoff = window_start - renewal_wait(grace_days);
    let rows: Vec<ExpiredContractCandidate> = sqlx::query_as(
        "WITH contract_ends AS (
             SELECT establishment_id,
                    contract_id,
                    MAX(ends_on) AS ended_on
             FROM commercial_effective_entitlement_periods
             WHERE environment = ?1
             GROUP BY establishment_id, contract_id
             HAVING MAX(ends_on) <= ?2 AND MAX(ends_on) > ?3
         ),
         candidates AS (
             SELECT ce.establishment_id,
                    ce.contract_id,
                    ce.ended_on,
                    COALESCE(MAX(CASE WHEN p.ends_on = ce.ended_on THEN p.renewing ELSE 0 END), 0) AS renewing
             FROM contract_ends ce
             INNER JOIN commercial_effective_entitlement_periods p
               ON p.environment = ?1
              AND p.establishment_id = ce.establishment_id
              AND p.contract_id = ce.contract_id
              AND p.ends_on = ce.ended_on
             GROUP BY ce.establishment_id, ce.contract_id, ce.ended_on
         ),
         replacements(root_id, next_id) AS (
             SELECT supersedes_contract_id, contract_id
             FROM commercial_contract_supersessions
             UNION
             SELECT r.root_id, s.contract_id
             FROM replacements r
             INNER JOIN commercial_contract_supersessions s
               ON s.supersedes_contract_id = r.next_id
         )
         SELECT c.establishment_id, c.contract_id, c.ended_on, c.renewing != 0 AS renewing
         FROM candidates c
         WHERE NOT EXISTS (
             SELECT 1
             FROM replacements r
             INNER JOIN commercial_effective_entitlement_periods rp
               ON rp.environment = ?1
              AND rp.establishment_id = c.establishment_id
              AND rp.contract_id = r.next_id
              AND rp.ends_on >= c.ended_on
             WHERE r.root_id = c.contract_id
         )
         ORDER BY c.ended_on ASC, c.contract_id ASC",
    )
    .bind(environment)
    .bind(today)
    .bind(max_cutoff)
    .fetch_all(conn)
    .await?;

    let effective = rows
        .into_iter()
        .filter(|row| {
            let effective_end = if row.renewing {
                row.ended_on + renewal_wait(grace_days)
            } else {
                row.ended_on
            };
            effective_end <= today && effective_end > window_start
        })
        .collect();
    Ok(effective)
}

/// Checks `idx_domain_events_aggregate` for an existing `SubscriptionExpired` event for this
/// contract with `ended_on >= candidate_ended_on` (preventing duplicate facts after refunds).
pub async fn has_event_at_or_after(
    pool: &SqlitePool,
    contract_id: &str,
    ended_on: NaiveDate,
) -> AppResult<bool> {
    let mut conn = pool.acquire().await?;
    has_event_at_or_after_in(&mut conn, contract_id, ended_on).await
}

pub(crate) async fn has_event_at_or_after_in(
    conn: &mut SqliteConnection,
    contract_id: &str,
    ended_on: NaiveDate,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM domain_events
             WHERE aggregate_type = 'commercial_contract'
               AND aggregate_id = ?1
               AND event_type = 'SubscriptionExpired'
               AND json_extract(payload, '$.ended_on') >= ?2
         )",
    )
    .bind(contract_id)
    .bind(ended_on.to_string())
    .fetch_one(conn)
    .await?)
}

/// Re-checks a single candidate inside a write transaction before appending `SubscriptionExpired`.
pub(crate) async fn recheck_candidate_in(
    conn: &mut SqliteConnection,
    environment: &str,
    contract_id: &str,
    today: NaiveDate,
    grace_days: i64,
) -> AppResult<Option<ExpiredContractCandidate>> {
    let list = list_expired_candidates_in(conn, environment, today, grace_days).await?;
    Ok(list.into_iter().find(|c| c.contract_id == contract_id))
}
