//! SQLite queries for the general Web Push delivery queue (`notification_queue`).

use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::notifications::{
    LEASE_SECONDS, MAX_ATTEMPTS, MAX_IN_FLIGHT_PER_EST, MAX_PENDING_QUEUE_PER_EST,
    NotificationKind, PushProvider, Surface,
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

pub struct SingleEnqueue<'a> {
    pub establishment_id: &'a str,
    pub kind: NotificationKind,
    pub subject_key: &'a str,
    pub subject_id: &'a str,
    pub assignment_no: Option<i64>,
    pub device_id: &'a str,
    pub provider: &'a str,
    pub now_unix: i64,
    pub expires_at: i64,
}

async fn count_active_for_est_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    now_unix: i64,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_queue
         WHERE establishment_id = ?1 AND finished_at IS NULL AND expires_at > ?2",
    )
    .bind(establishment_id)
    .bind(now_unix)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn enqueue_device_in(
    tx: &mut Transaction<'_, Sqlite>,
    row: SingleEnqueue<'_>,
) -> AppResult<bool> {
    if row.expires_at <= row.now_unix {
        return Ok(false);
    }
    let active = count_active_for_est_in(tx, row.establishment_id, row.now_unix).await?;
    if active >= MAX_PENDING_QUEUE_PER_EST {
        tracing::warn!(
            establishment_id = %row.establishment_id,
            kind = row.kind.as_str(),
            "Notification queue cap reached; dropping notice"
        );
        return Ok(false);
    }
    let res = sqlx::query(
        "INSERT INTO notification_queue (
            id, establishment_id, kind, subject_key, subject_id, assignment_no,
            device_id, order_subscription_id, provider, created_at, available_at, expires_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, ?9, ?10)
         ON CONFLICT DO NOTHING",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(row.establishment_id)
    .bind(row.kind.as_str())
    .bind(row.subject_key)
    .bind(row.subject_id)
    .bind(row.assignment_no)
    .bind(row.device_id)
    .bind(row.provider)
    .bind(row.now_unix)
    .bind(row.expires_at)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

#[allow(clippy::too_many_arguments)]
pub async fn enqueue_for_devices_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    surface: Surface,
    kind: NotificationKind,
    subject_key: &str,
    subject_id: &str,
    assignment_no: Option<i64>,
    account_id_filter: Option<&str>,
    max_registered_at: Option<i64>,
    now_unix: i64,
    expires_at: i64,
) -> AppResult<u64> {
    if expires_at <= now_unix {
        return Ok(0);
    }
    let active = count_active_for_est_in(tx, establishment_id, now_unix).await?;
    let remaining = MAX_PENDING_QUEUE_PER_EST - active;
    if remaining <= 0 {
        tracing::warn!(
            establishment_id = %establishment_id,
            kind = kind.as_str(),
            "Notification queue cap reached; dropping notices"
        );
        return Ok(0);
    }
    let targets: Vec<(String, String)> = sqlx::query_as(
        "SELECT d.id, d.provider
         FROM notification_devices d
         INNER JOIN notification_device_kinds k
            ON k.establishment_id = d.establishment_id AND k.device_id = d.id
         WHERE d.establishment_id = ?1
           AND d.surface = ?2
           AND k.kind = ?3
           AND (?4 IS NULL OR d.account_id = ?4)
           AND (?5 IS NULL OR d.registered_at <= ?5)
         ORDER BY d.last_used_at DESC, d.id ASC
         LIMIT ?6",
    )
    .bind(establishment_id)
    .bind(surface.as_str())
    .bind(kind.as_str())
    .bind(account_id_filter)
    .bind(max_registered_at)
    .bind(remaining)
    .fetch_all(&mut **tx)
    .await?;

    let mut inserted = 0u64;
    for (device_id, provider) in targets {
        let res = sqlx::query(
            "INSERT INTO notification_queue (
                id, establishment_id, kind, subject_key, subject_id, assignment_no,
                device_id, order_subscription_id, provider, created_at, available_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, ?9, ?10)
             ON CONFLICT DO NOTHING",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(establishment_id)
        .bind(kind.as_str())
        .bind(subject_key)
        .bind(subject_id)
        .bind(assignment_no)
        .bind(&device_id)
        .bind(&provider)
        .bind(now_unix)
        .bind(expires_at)
        .execute(&mut **tx)
        .await?;
        inserted += res.rows_affected();
    }
    Ok(inserted)
}

#[allow(clippy::too_many_arguments)]
pub async fn enqueue_for_order_subs_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    kind: NotificationKind,
    subject_key: &str,
    subject_id: &str,
    assignment_no: Option<i64>,
    max_registered_at: Option<i64>,
    now_unix: i64,
    expires_at: i64,
) -> AppResult<u64> {
    if expires_at <= now_unix {
        return Ok(0);
    }
    let active = count_active_for_est_in(tx, establishment_id, now_unix).await?;
    let remaining = MAX_PENDING_QUEUE_PER_EST - active;
    if remaining <= 0 {
        tracing::warn!(
            establishment_id = %establishment_id,
            kind = kind.as_str(),
            "Notification queue cap reached; dropping customer notices"
        );
        return Ok(0);
    }
    let targets: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, provider
         FROM notification_order_subscriptions
         WHERE establishment_id = ?1
           AND order_id = ?2
           AND (?3 IS NULL OR registered_at <= ?3)
         ORDER BY registered_at DESC, id ASC
         LIMIT ?4",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(max_registered_at)
    .bind(remaining)
    .fetch_all(&mut **tx)
    .await?;

    let mut inserted = 0u64;
    for (sub_id, provider) in targets {
        let res = sqlx::query(
            "INSERT INTO notification_queue (
                id, establishment_id, kind, subject_key, subject_id, assignment_no,
                device_id, order_subscription_id, provider, created_at, available_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?9, ?10)
             ON CONFLICT DO NOTHING",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(establishment_id)
        .bind(kind.as_str())
        .bind(subject_key)
        .bind(subject_id)
        .bind(assignment_no)
        .bind(&sub_id)
        .bind(&provider)
        .bind(now_unix)
        .bind(expires_at)
        .execute(&mut **tx)
        .await?;
        inserted += res.rows_affected();
    }
    Ok(inserted)
}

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
        let found: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM notification_queue q
                 WHERE q.finished_at IS NULL
                   AND q.provider = ?1
                   AND q.available_at <= ?2
                   AND q.expires_at > ?2
                   AND q.attempts < ?3
                   AND (
                       SELECT COUNT(*) FROM notification_queue busy
                       WHERE busy.finished_at IS NULL
                         AND busy.establishment_id = q.establishment_id
                         AND busy.lease_token IS NOT NULL
                         AND busy.available_at > ?2
                   ) < ?4
             )",
        )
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

pub const CLAIM_PROVIDER_SQL: &str = "WITH due AS (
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
     )
     SELECT q.id, q.establishment_id, q.kind, q.subject_key, q.subject_id, q.assignment_no,
            q.device_id, q.order_subscription_id, q.provider, q.created_at, q.available_at,
            q.expires_at, q.attempts + 1 AS attempts, q.lease_token
     FROM due
     INNER JOIN notification_queue q ON q.id = due.id
     WHERE due.turn <= ?4
     ORDER BY due.turn ASC, due.expires_at ASC, due.created_at ASC, q.id ASC
     LIMIT ?5";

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

pub async fn record_result(
    pool: &SqlitePool,
    notice: &QueuedNotice,
    lease_token: &str,
    result: DeliveryResult,
    gone_target: Option<GoneTarget<'_>>,
    now_unix: i64,
) -> AppResult<bool> {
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

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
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
                    super::notification_devices::touch_last_used_in(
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
                            super::notification_devices::delete_if_matching_keys_in(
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
                        super::notification_orders::delete_if_matching_keys_in(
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

pub async fn has_test_since(
    pool: &SqlitePool,
    establishment_id: &str,
    device_id: &str,
    since_unix: i64,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_queue
             WHERE establishment_id = ?1
               AND device_id = ?2
               AND kind = 'test'
               AND created_at > ?3
         )",
    )
    .bind(establishment_id)
    .bind(device_id)
    .bind(since_unix)
    .fetch_one(pool)
    .await?)
}

pub async fn has_expirable(pool: &SqlitePool, now_unix: i64) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_queue
             WHERE finished_at IS NULL AND (
                 (expires_at <= ?1 AND (lease_token IS NULL OR available_at <= ?1))
                 OR (attempts >= ?2 AND available_at <= ?1)
             )
         )",
    )
    .bind(now_unix)
    .bind(MAX_ATTEMPTS)
    .fetch_one(pool)
    .await?)
}

pub async fn finish_expired(pool: &SqlitePool, now_unix: i64, limit: i64) -> AppResult<u64> {
    let _turn = commerce_writes::enter(pool).await?;
    Ok(sqlx::query(
        "UPDATE notification_queue
         SET finished_at = ?1, lease_token = NULL,
             outcome = CASE WHEN attempts >= ?2 THEN 'exhausted' ELSE 'expired' END
         WHERE (establishment_id, id) IN (
             SELECT establishment_id, id FROM notification_queue
             WHERE finished_at IS NULL AND (
                 (expires_at <= ?1 AND (lease_token IS NULL OR available_at <= ?1))
                 OR (attempts >= ?2 AND available_at <= ?1)
             )
             ORDER BY available_at ASC
             LIMIT ?3
         )",
    )
    .bind(now_unix)
    .bind(MAX_ATTEMPTS)
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected())
}

pub async fn has_prunable(pool: &SqlitePool, older_than: i64) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_queue
             WHERE finished_at IS NOT NULL AND finished_at <= ?1
         )",
    )
    .bind(older_than)
    .fetch_one(pool)
    .await?)
}

pub async fn prune_finished(pool: &SqlitePool, older_than: i64, limit: i64) -> AppResult<u64> {
    let _turn = commerce_writes::enter(pool).await?;
    Ok(sqlx::query(
        "DELETE FROM notification_queue
         WHERE (establishment_id, id) IN (
             SELECT establishment_id, id FROM notification_queue
             WHERE finished_at IS NOT NULL AND finished_at <= ?1
             ORDER BY finished_at ASC
             LIMIT ?2
         )",
    )
    .bind(older_than)
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected())
}
