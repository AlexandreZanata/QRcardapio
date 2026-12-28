//! Leases and results of the Web Push sender (`notification_queue`).

use sqlx::{Sqlite, SqlitePool, Transaction};

use super::{notification_devices, notification_orders};
use crate::domain::notifications::{
    LEASE_SECONDS, MAX_ATTEMPTS, MAX_IN_FLIGHT_PER_EST, NEW_ADDRESS_SECONDS, PushProvider,
};
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::web_push::DeliveryResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QueuedNotice {
    pub id: String,
    pub establishment_id: String,
    pub kind: String,
    pub subject_key: String,
    pub subject_id: String,
    pub assignment_no: Option<i64>,
    pub device_id: Option<String>,
    pub order_subscription_id: Option<String>,
    pub provider: String,
    pub created_at: i64,
    pub available_at: i64,
    pub expires_at: i64,
    pub attempts: i64,
    pub lease_token: Option<String>,
}

/// A "new order" notice waits while an automatic acceptance (QR Connect) of the same order has
/// not had its first try, so the text always says what happened. The wait ends after 30 seconds
/// whatever the automation does.
macro_rules! no_acceptance_pending {
    () => {
        "NOT (q.kind = 'new_order' AND EXISTS (
               SELECT 1 FROM connect_automation_runs r
               INNER JOIN connect_automations a
                  ON a.id = r.automation_id AND a.establishment_id = r.establishment_id
               WHERE r.establishment_id = q.establishment_id
                 AND r.order_id = q.subject_id
                 AND r.status = 'pending' AND r.attempts = 0
                 AND r.created_at_ms > (?2 - 30) * 1000
                 AND a.recipe = 'accept_up_to'
           ))"
    };
}

/// Parameters: provider, now, attempt limit, in-flight limit per establishment.
pub const HAS_DUE_SQL: &str = concat!(
    "SELECT EXISTS(
         SELECT 1 FROM notification_queue q
         WHERE q.finished_at IS NULL
           AND q.provider = ?1
           AND q.available_at <= ?2
           AND q.expires_at > ?2
           AND q.attempts < ?3
           AND ",
    no_acceptance_pending!(),
    "
           AND (
               SELECT COUNT(*) FROM notification_queue busy
               WHERE busy.finished_at IS NULL
                 AND busy.establishment_id = q.establishment_id
                 AND busy.lease_token IS NOT NULL
                 AND busy.available_at > ?2
           ) < ?4
     )"
);

/// Read-only check with the exact same filter as `claim_batch` so expired rows or saturated
/// providers/establishments never acquire the SQLite write lock.
pub async fn has_due(
    pool: &SqlitePool,
    now_unix: i64,
    open_providers: &[PushProvider],
) -> AppResult<bool> {
    if open_providers.is_empty() {
        return Ok(false);
    }
    for provider in open_providers {
        let found: bool = sqlx::query_scalar(HAS_DUE_SQL)
            .bind(provider.as_str())
            .bind(now_unix)
            .bind(MAX_ATTEMPTS)
            .bind(MAX_IN_FLIGHT_PER_EST)
            .fetch_one(pool)
            .await?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

pub const CLAIM_PROVIDER_SQL: &str = concat!(
    "WITH due AS (
         SELECT q.id, q.expires_at, q.created_at,
                ROW_NUMBER() OVER (
                    PARTITION BY q.establishment_id
                    ORDER BY q.expires_at ASC, q.created_at ASC, q.id ASC
                ) + (
                    SELECT COUNT(*) FROM notification_queue busy
                    WHERE busy.finished_at IS NULL
                      AND busy.establishment_id = q.establishment_id
                      AND busy.lease_token IS NOT NULL
                      AND busy.available_at > ?2
                ) AS turn
         FROM notification_queue q
         WHERE q.finished_at IS NULL
           AND q.provider = ?1
           AND q.available_at <= ?2
           AND q.expires_at > ?2
           AND q.attempts < ?3
           AND ",
    no_acceptance_pending!(),
    "
     )
     SELECT q.id, q.establishment_id, q.kind, q.subject_key, q.subject_id, q.assignment_no,
            q.device_id, q.order_subscription_id, q.provider, q.created_at, q.available_at,
            q.expires_at, q.attempts + 1 AS attempts, q.lease_token
     FROM due
     INNER JOIN notification_queue q ON q.id = due.id
     WHERE due.turn <= ?4
     ORDER BY due.turn ASC, due.expires_at ASC, due.created_at ASC, q.id ASC
     LIMIT ?5"
);

/// Leases due notifications per provider with free concurrency slots inside one short write
/// transaction. Updating each provider sequentially ensures the per-establishment cap (3 in
/// flight across all providers) holds globally.
pub async fn claim_batch(
    pool: &SqlitePool,
    provider_limits: &[(PushProvider, usize)],
    total_limit: usize,
    now_unix: i64,
    lease_token: &str,
) -> AppResult<Vec<QueuedNotice>> {
    if provider_limits.is_empty() || total_limit == 0 {
        return Ok(Vec::new());
    }
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let mut claimed = Vec::new();
    let lease_until = now_unix.saturating_add(LEASE_SECONDS);
    let mut remaining = total_limit;

    for &(provider, provider_free) in provider_limits {
        if remaining == 0 {
            break;
        }
        let take = provider_free.min(remaining);
        if take == 0 {
            continue;
        }
        let rows: Vec<QueuedNotice> = sqlx::query_as(CLAIM_PROVIDER_SQL)
            .bind(provider.as_str())
            .bind(now_unix)
            .bind(MAX_ATTEMPTS)
            .bind(MAX_IN_FLIGHT_PER_EST)
            .bind(take as i64)
            .fetch_all(&mut *tx)
            .await?;
        for row in rows {
            let changed = sqlx::query(
                "UPDATE notification_queue
                 SET available_at = ?1, lease_token = ?2, attempts = ?3
                 WHERE establishment_id = ?4 AND id = ?5 AND finished_at IS NULL",
            )
            .bind(lease_until)
            .bind(lease_token)
            .bind(row.attempts)
            .bind(&row.establishment_id)
            .bind(&row.id)
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() == 1 {
                remaining -= 1;
                claimed.push(QueuedNotice {
                    lease_token: Some(lease_token.to_owned()),
                    ..row
                });
            }
        }
    }

    tx.commit().await?;
    Ok(claimed)
}

pub async fn finish_skipped(
    pool: &SqlitePool,
    notice: &QueuedNotice,
    lease_token: &str,
    now_unix: i64,
) -> AppResult<bool> {
    let _turn = commerce_writes::enter(pool).await?;
    let changed = sqlx::query(
        "UPDATE notification_queue
         SET finished_at = ?1, outcome = 'skipped', lease_token = NULL
         WHERE establishment_id = ?2 AND id = ?3 AND lease_token = ?4",
    )
    .bind(now_unix)
    .bind(&notice.establishment_id)
    .bind(&notice.id)
    .bind(lease_token)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() == 1)
}

pub struct GoneTarget<'a> {
    pub account_id: Option<&'a str>,
    pub p256dh: &'a str,
    pub auth_secret: &'a str,
}

/// Whether the browser gave the address of the notice, or a notice reached it, less than
/// `NEW_ADDRESS_SECONDS` ago. The address may be newer than the one that was tried.
async fn address_is_new_in(
    tx: &mut Transaction<'_, Sqlite>,
    notice: &QueuedNotice,
    now_unix: i64,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_devices
             WHERE establishment_id = ?1 AND id = ?2
               AND endpoint IS NOT NULL AND last_used_at > ?4
         ) OR EXISTS(
             SELECT 1 FROM notification_order_subscriptions
             WHERE establishment_id = ?1 AND id = ?3 AND registered_at > ?4
         )",
    )
    .bind(&notice.establishment_id)
    .bind(notice.device_id.as_deref())
    .bind(notice.order_subscription_id.as_deref())
    .bind(now_unix - NEW_ADDRESS_SECONDS)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn record_result(
    pool: &SqlitePool,
    notice: &QueuedNotice,
    lease_token: &str,
    result: DeliveryResult,
    gone_target: Option<GoneTarget<'_>>,
    now_unix: i64,
) -> AppResult<bool> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let result =
        if result == DeliveryResult::Gone && address_is_new_in(&mut tx, notice, now_unix).await? {
            DeliveryResult::Retry {
                after_seconds: None,
            }
        } else {
            result
        };
    let retry_at = match result {
        DeliveryResult::Retry { after_seconds } if notice.attempts < MAX_ATTEMPTS => {
            let backoff = (1_i64 << notice.attempts.clamp(0, 6)).min(60);
            let candidate =
                now_unix.saturating_add(after_seconds.unwrap_or(0).clamp(backoff, 3600));
            (candidate < notice.expires_at).then_some(candidate)
        }
        _ => None,
    };
    let outcome = retry_at.is_none().then_some(match result {
        DeliveryResult::Delivered => "delivered",
        DeliveryResult::Rejected => "rejected",
        DeliveryResult::Gone => "gone",
        DeliveryResult::Retry { .. } if notice.attempts >= MAX_ATTEMPTS => "exhausted",
        DeliveryResult::Retry { .. } => "expired",
    });

    let changed = sqlx::query(
        "UPDATE notification_queue
         SET finished_at = ?1, available_at = COALESCE(?2, available_at),
             outcome = ?3, lease_token = NULL
         WHERE establishment_id = ?4 AND id = ?5 AND lease_token = ?6",
    )
    .bind(retry_at.is_none().then_some(now_unix))
    .bind(retry_at)
    .bind(outcome)
    .bind(&notice.establishment_id)
    .bind(&notice.id)
    .bind(lease_token)
    .execute(&mut *tx)
    .await?;

    if changed.rows_affected() == 1 {
        match result {
            DeliveryResult::Delivered => {
                if let Some(device_id) = notice.device_id.as_deref() {
                    notification_devices::touch_last_used_in(
                        &mut tx,
                        &notice.establishment_id,
                        device_id,
                        now_unix,
                    )
                    .await?;
                }
            }
            DeliveryResult::Gone => {
                if let Some(target) = gone_target {
                    if let Some(device_id) = notice.device_id.as_deref() {
                        if let Some(account_id) = target.account_id {
                            notification_devices::clear_address_if_matching_keys_in(
                                &mut tx,
                                &notice.establishment_id,
                                device_id,
                                account_id,
                                target.p256dh,
                                target.auth_secret,
                            )
                            .await?;
                        }
                    } else if let Some(sub_id) = notice.order_subscription_id.as_deref() {
                        notification_orders::delete_if_matching_keys_in(
                            &mut tx,
                            &notice.establishment_id,
                            sub_id,
                            target.p256dh,
                            target.auth_secret,
                        )
                        .await?;
                    }
                }
            }
            DeliveryResult::Rejected | DeliveryResult::Retry { .. } => {}
        }
    }

    tx.commit().await?;
    Ok(changed.rows_affected() == 1)
}
