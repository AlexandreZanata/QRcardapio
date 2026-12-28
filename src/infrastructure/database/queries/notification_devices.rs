//! SQLite queries for team and courier Web Push device subscriptions (`notification_devices`).

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::notifications::{MAX_DEVICES_PER_ACCOUNT, NotificationKind, Surface};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::web_push::PushSubscription;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceRow {
    pub id: String,
    pub establishment_id: String,
    pub account_id: String,
    pub surface: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth_secret: String,
    pub provider: String,
    pub browser: String,
    pub system: String,
    pub registered_at: i64,
    pub last_used_at: i64,
}

#[allow(clippy::too_many_arguments)]
pub async fn register_device(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    surface: Surface,
    subscription: &PushSubscription,
    provider: &str,
    browser: &str,
    system: &str,
    default_kinds: &[NotificationKind],
    now_unix: i64,
) -> AppResult<(String, bool)> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;

    // Cross-unit cleanup: identical endpoint AND encryption keys prove the same browser switched
    // to another signed-in person, so drop the previous person's rows everywhere.
    sqlx::query(
        "DELETE FROM notification_devices
         WHERE endpoint = ?1 AND p256dh = ?2 AND auth_secret = ?3 AND account_id <> ?4",
    )
    .bind(subscription.endpoint())
    .bind(subscription.public_key())
    .bind(subscription.auth_secret())
    .bind(account_id)
    .execute(&mut *tx)
    .await?;

    let existing: Option<(String, String, String)> = sqlx::query_as(
        "SELECT id, account_id, surface FROM notification_devices
         WHERE establishment_id = ?1 AND endpoint = ?2",
    )
    .bind(establishment_id)
    .bind(subscription.endpoint())
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((id, owner_id, old_surface)) = existing {
        if owner_id != account_id {
            return Err(AppError::Conflict("notify.error.endpoint_taken"));
        }
        sqlx::query(
            "UPDATE notification_devices
             SET surface = ?1, p256dh = ?2, auth_secret = ?3, provider = ?4,
                 browser = ?5, system = ?6, last_used_at = ?7
             WHERE establishment_id = ?8 AND id = ?9 AND account_id = ?10",
        )
        .bind(surface.as_str())
        .bind(subscription.public_key())
        .bind(subscription.auth_secret())
        .bind(provider)
        .bind(browser)
        .bind(system)
        .bind(now_unix)
        .bind(establishment_id)
        .bind(&id)
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
        if old_surface != surface.as_str() {
            sqlx::query(
                "DELETE FROM notification_device_kinds
                 WHERE establishment_id = ?1 AND device_id = ?2",
            )
            .bind(establishment_id)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            insert_kinds_in(&mut tx, establishment_id, &id, default_kinds).await?;
        }
        tx.commit().await?;
        return Ok((id, false));
    }

    let mut replaced_oldest = false;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_devices
         WHERE establishment_id = ?1 AND account_id = ?2",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_one(&mut *tx)
    .await?;
    let excess = count - (MAX_DEVICES_PER_ACCOUNT as i64 - 1);
    if excess > 0 {
        let deleted = sqlx::query(
            "DELETE FROM notification_devices
             WHERE establishment_id = ?1 AND id IN (
                 SELECT id FROM notification_devices
                 WHERE establishment_id = ?1 AND account_id = ?2
                 ORDER BY last_used_at ASC, registered_at ASC, id ASC
                 LIMIT ?3
             )",
        )
        .bind(establishment_id)
        .bind(account_id)
        .bind(excess)
        .execute(&mut *tx)
        .await?;
        replaced_oldest = deleted.rows_affected() > 0;
    }

    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO notification_devices (
            id, establishment_id, account_id, surface, endpoint, p256dh, auth_secret,
            provider, browser, system, registered_at, last_used_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(account_id)
    .bind(surface.as_str())
    .bind(subscription.endpoint())
    .bind(subscription.public_key())
    .bind(subscription.auth_secret())
    .bind(provider)
    .bind(browser)
    .bind(system)
    .bind(now_unix)
    .execute(&mut *tx)
    .await?;
    insert_kinds_in(&mut tx, establishment_id, &id, default_kinds).await?;
    tx.commit().await?;
    Ok((id, replaced_oldest))
}

async fn insert_kinds_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    device_id: &str,
    kinds: &[NotificationKind],
) -> AppResult<()> {
    for kind in kinds {
        sqlx::query(
            "INSERT INTO notification_device_kinds (establishment_id, device_id, kind)
             VALUES (?1, ?2, ?3)
             ON CONFLICT DO NOTHING",
        )
        .bind(establishment_id)
        .bind(device_id)
        .bind(kind.as_str())
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn list_for_account(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    surface: Option<Surface>,
) -> AppResult<Vec<DeviceRow>> {
    match surface {
        Some(surface) => Ok(sqlx::query_as(
            "SELECT id, establishment_id, account_id, surface, endpoint, p256dh, auth_secret,
                    provider, browser, system, registered_at, last_used_at
             FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2 AND surface = ?3
             ORDER BY last_used_at DESC, registered_at DESC, id ASC",
        )
        .bind(establishment_id)
        .bind(account_id)
        .bind(surface.as_str())
        .fetch_all(pool)
        .await?),
        None => Ok(sqlx::query_as(
            "SELECT id, establishment_id, account_id, surface, endpoint, p256dh, auth_secret,
                    provider, browser, system, registered_at, last_used_at
             FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2
             ORDER BY last_used_at DESC, registered_at DESC, id ASC",
        )
        .bind(establishment_id)
        .bind(account_id)
        .fetch_all(pool)
        .await?),
    }
}

pub async fn list_kinds_for_account(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
) -> AppResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT k.device_id, k.kind
         FROM notification_device_kinds k
         INNER JOIN notification_devices d
            ON d.establishment_id = k.establishment_id AND d.id = k.device_id
         WHERE k.establishment_id = ?1 AND d.account_id = ?2",
    )
    .bind(establishment_id)
    .bind(account_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_device<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    device_id: &str,
) -> AppResult<Option<DeviceRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, account_id, surface, endpoint, p256dh, auth_secret,
                provider, browser, system, registered_at, last_used_at
         FROM notification_devices
         WHERE establishment_id = ?1 AND id = ?2",
    )
    .bind(establishment_id)
    .bind(device_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn get_device_for_account<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    account_id: &str,
    device_id: &str,
) -> AppResult<Option<DeviceRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, account_id, surface, endpoint, p256dh, auth_secret,
                provider, browser, system, registered_at, last_used_at
         FROM notification_devices
         WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3",
    )
    .bind(establishment_id)
    .bind(account_id)
    .bind(device_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn replace_kinds(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    device_id: &str,
    allowed_and_selected: &[NotificationKind],
) -> AppResult<bool> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3 AND surface = 'team'
         )",
    )
    .bind(establishment_id)
    .bind(account_id)
    .bind(device_id)
    .fetch_one(&mut *tx)
    .await?;
    if !owned {
        return Ok(false);
    }
    sqlx::query(
        "DELETE FROM notification_device_kinds
         WHERE establishment_id = ?1 AND device_id = ?2",
    )
    .bind(establishment_id)
    .bind(device_id)
    .execute(&mut *tx)
    .await?;
    insert_kinds_in(&mut tx, establishment_id, device_id, allowed_and_selected).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn revoke_device(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    device_id: &str,
    surface: Option<Surface>,
) -> AppResult<bool> {
    let _turn = commerce_writes::enter(pool).await?;
    let rows = match surface {
        Some(surface) => sqlx::query(
            "DELETE FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3 AND surface = ?4",
        )
        .bind(establishment_id)
        .bind(account_id)
        .bind(device_id)
        .bind(surface.as_str())
        .execute(pool)
        .await?
        .rows_affected(),
        None => sqlx::query(
            "DELETE FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3",
        )
        .bind(establishment_id)
        .bind(account_id)
        .bind(device_id)
        .execute(pool)
        .await?
        .rows_affected(),
    };
    Ok(rows == 1)
}

pub async fn touch_last_used_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    device_id: &str,
    now_unix: i64,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE notification_devices
         SET last_used_at = MAX(last_used_at, ?1)
         WHERE establishment_id = ?2 AND id = ?3",
    )
    .bind(now_unix)
    .bind(establishment_id)
    .bind(device_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn delete_if_matching_keys_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    device_id: &str,
    account_id: &str,
    p256dh: &str,
    auth_secret: &str,
) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM notification_devices
         WHERE establishment_id = ?1 AND id = ?2 AND account_id = ?3
           AND p256dh = ?4 AND auth_secret = ?5",
    )
    .bind(establishment_id)
    .bind(device_id)
    .bind(account_id)
    .bind(p256dh)
    .bind(auth_secret)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn has_roleless_devices(pool: &SqlitePool) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM notification_devices d
             WHERE NOT EXISTS (
                 SELECT 1 FROM establishment_members m
                 WHERE m.establishment_id = d.establishment_id AND m.account_id = d.account_id
             ) AND NOT EXISTS (
                 SELECT 1 FROM establishment_member_roles r
                 WHERE r.establishment_id = d.establishment_id AND r.account_id = d.account_id
             )
         )",
    )
    .fetch_one(pool)
    .await?)
}

pub async fn delete_roleless_devices(pool: &SqlitePool, limit: i64) -> AppResult<u64> {
    let _turn = commerce_writes::enter(pool).await?;
    Ok(sqlx::query(
        "DELETE FROM notification_devices
         WHERE (establishment_id, id) IN (
             SELECT d.establishment_id, d.id FROM notification_devices d
             WHERE NOT EXISTS (
                 SELECT 1 FROM establishment_members m
                 WHERE m.establishment_id = d.establishment_id AND m.account_id = d.account_id
             ) AND NOT EXISTS (
                 SELECT 1 FROM establishment_member_roles r
                 WHERE r.establishment_id = d.establishment_id AND r.account_id = d.account_id
             )
             LIMIT ?1
         )",
    )
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected())
}
