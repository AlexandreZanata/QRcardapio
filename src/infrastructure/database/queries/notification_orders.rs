//! SQLite queries for customer per-order Web Push subscriptions (`notification_order_subscriptions`).

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::notifications::{
    MAX_SUBS_PER_ORDER, ORDER_SUB_GRACE_AFTER_END_SECS, ORDER_SUB_MAX_AFTER_END_SECS,
    ORDER_SUB_MAX_AGE_SECS,
};
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::web_push::PushSubscription;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OrderSubRow {
    pub id: String,
    pub establishment_id: String,
    pub order_id: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth_secret: String,
    pub provider: String,
    pub locale: String,
    pub registered_at: i64,
}

pub async fn register_order_sub_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    subscription: &PushSubscription,
    provider: &str,
    locale: &str,
    now_unix: i64,
) -> AppResult<String> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM notification_order_subscriptions
         WHERE establishment_id = ?1 AND order_id = ?2 AND endpoint = ?3",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(subscription.endpoint())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = existing {
        sqlx::query(
            "UPDATE notification_order_subscriptions
             SET p256dh = ?1, auth_secret = ?2, provider = ?3, locale = ?4
             WHERE establishment_id = ?5 AND id = ?6 AND order_id = ?7",
        )
        .bind(subscription.public_key())
        .bind(subscription.auth_secret())
        .bind(provider)
        .bind(locale)
        .bind(establishment_id)
        .bind(&id)
        .bind(order_id)
        .execute(&mut **tx)
        .await?;
        return Ok(id);
    }

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_order_subscriptions
         WHERE establishment_id = ?1 AND order_id = ?2",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?;
    let excess = count - (MAX_SUBS_PER_ORDER as i64 - 1);
    if excess > 0 {
        sqlx::query(
            "DELETE FROM notification_order_subscriptions
             WHERE establishment_id = ?1 AND id IN (
                 SELECT id FROM notification_order_subscriptions
                 WHERE establishment_id = ?1 AND order_id = ?2
                 ORDER BY registered_at ASC, id ASC
                 LIMIT ?3
             )",
        )
        .bind(establishment_id)
        .bind(order_id)
        .bind(excess)
        .execute(&mut **tx)
        .await?;
    }

    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO notification_order_subscriptions (
            id, establishment_id, order_id, endpoint, p256dh, auth_secret,
            provider, locale, registered_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(order_id)
    .bind(subscription.endpoint())
    .bind(subscription.public_key())
    .bind(subscription.auth_secret())
    .bind(provider)
    .bind(locale)
    .bind(now_unix)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub async fn revoke_order_sub(
    pool: &SqlitePool,
    establishment_id: &str,
    order_id: &str,
    endpoint: &str,
) -> AppResult<bool> {
    let _turn = commerce_writes::enter(pool).await?;
    let rows = sqlx::query(
        "DELETE FROM notification_order_subscriptions
         WHERE establishment_id = ?1 AND order_id = ?2 AND endpoint = ?3",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(endpoint)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(rows == 1)
}

pub async fn get_order_sub<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    sub_id: &str,
) -> AppResult<Option<OrderSubRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, order_id, endpoint, p256dh, auth_secret,
                provider, locale, registered_at
         FROM notification_order_subscriptions
         WHERE establishment_id = ?1 AND id = ?2",
    )
    .bind(establishment_id)
    .bind(sub_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn delete_if_matching_keys_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    sub_id: &str,
    p256dh: &str,
    auth_secret: &str,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM notification_order_subscriptions
         WHERE establishment_id = ?1 AND id = ?2 AND p256dh = ?3 AND auth_secret = ?4",
    )
    .bind(establishment_id)
    .bind(sub_id)
    .bind(p256dh)
    .bind(auth_secret)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn has_stale_order_subs(pool: &SqlitePool, now_unix: i64) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_order_subscriptions s
             WHERE s.registered_at <= ?1 - ?2
                OR EXISTS (
                    SELECT 1 FROM orders o
                    WHERE o.establishment_id = s.establishment_id
                      AND o.id = s.order_id
                      AND o.state IN ('completed', 'cancelled', 'rejected')
                      AND (
                          unixepoch(COALESCE(o.completed_at, o.cancelled_at, o.rejected_at, o.updated_at)) <= ?1 - ?3
                          OR (
                              unixepoch(COALESCE(o.completed_at, o.cancelled_at, o.rejected_at, o.updated_at)) <= ?1 - ?4
                              AND NOT EXISTS (
                                  SELECT 1 FROM notification_queue q
                                  WHERE q.establishment_id = s.establishment_id
                                    AND q.order_subscription_id = s.id
                                    AND q.finished_at IS NULL
                              )
                          )
                      )
                )
         )",
    )
    .bind(now_unix)
    .bind(ORDER_SUB_MAX_AGE_SECS)
    .bind(ORDER_SUB_MAX_AFTER_END_SECS)
    .bind(ORDER_SUB_GRACE_AFTER_END_SECS)
    .fetch_one(pool)
    .await?)
}

pub async fn delete_stale_order_subs(
    pool: &SqlitePool,
    now_unix: i64,
    limit: i64,
) -> AppResult<u64> {
    let _turn = commerce_writes::enter(pool).await?;
    Ok(sqlx::query(
        "DELETE FROM notification_order_subscriptions
         WHERE (establishment_id, id) IN (
             SELECT s.establishment_id, s.id FROM notification_order_subscriptions s
             WHERE s.registered_at <= ?1 - ?2
                OR EXISTS (
                    SELECT 1 FROM orders o
                    WHERE o.establishment_id = s.establishment_id
                      AND o.id = s.order_id
                      AND o.state IN ('completed', 'cancelled', 'rejected')
                      AND (
                          unixepoch(COALESCE(o.completed_at, o.cancelled_at, o.rejected_at, o.updated_at)) <= ?1 - ?3
                          OR (
                              unixepoch(COALESCE(o.completed_at, o.cancelled_at, o.rejected_at, o.updated_at)) <= ?1 - ?4
                              AND NOT EXISTS (
                                  SELECT 1 FROM notification_queue q
                                  WHERE q.establishment_id = s.establishment_id
                                    AND q.order_subscription_id = s.id
                                    AND q.finished_at IS NULL
                              )
                          )
                      )
                )
             LIMIT ?5
         )",
    )
    .bind(now_unix)
    .bind(ORDER_SUB_MAX_AGE_SECS)
    .bind(ORDER_SUB_MAX_AFTER_END_SECS)
    .bind(ORDER_SUB_GRACE_AFTER_END_SECS)
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected())
}
