//! Enqueue and housekeeping queries of the general Web Push queue (`notification_queue`).
//! Claims and results of the sender live in `notification_claims.rs`.

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::notifications::{
    MAX_ATTEMPTS, MAX_PENDING_QUEUE_PER_EST, NotificationKind, Surface,
};
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;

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
           AND d.endpoint IS NOT NULL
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

pub async fn has_test_since<'e>(
    executor: impl SqliteExecutor<'e>,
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
    .fetch_one(executor)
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
