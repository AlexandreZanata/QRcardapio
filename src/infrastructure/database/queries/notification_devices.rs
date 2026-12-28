//! SQLite queries for team and courier Web Push device subscriptions (`notification_devices`).
//! The registration of a browser lives in `notification_device_registration.rs`.
//! A row without endpoint only keeps the choices of its browser: it is not listed, tested or sent to.

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};

use crate::domain::notifications::{NotificationKind, Surface};
use crate::error::AppResult;
use crate::infrastructure::database::commerce_writes;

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

pub(super) async fn insert_kinds_in(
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
               AND endpoint IS NOT NULL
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
             WHERE establishment_id = ?1 AND account_id = ?2 AND endpoint IS NOT NULL
             ORDER BY last_used_at DESC, registered_at DESC, id ASC",
        )
        .bind(establishment_id)
        .bind(account_id)
        .fetch_all(pool)
        .await?),
    }
}

/// Ids of every row of a person on one page, separated by spaces, also of those without address.
/// A browser that kept one of them may give its address again without a tap. The id of a device that
/// was removed is not here, so that browser stays off until somebody turns the notices on in it.
pub async fn known_ids_for_account(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    surface: Surface,
) -> AppResult<String> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM notification_devices
         WHERE establishment_id = ?1 AND account_id = ?2 AND surface = ?3
         ORDER BY id",
    )
    .bind(establishment_id)
    .bind(account_id)
    .bind(surface.as_str())
    .fetch_all(pool)
    .await?;
    Ok(ids.join(" "))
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
         WHERE establishment_id = ?1 AND id = ?2 AND endpoint IS NOT NULL",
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
         WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3 AND endpoint IS NOT NULL",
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
               AND endpoint IS NOT NULL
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

/// The provider says that this address no longer exists. The row stays without it, so the browser
/// finds its choices with the device id when it registers again.
pub async fn clear_address_if_matching_keys_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    device_id: &str,
    account_id: &str,
    p256dh: &str,
    auth_secret: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE notification_devices
         SET endpoint = NULL, p256dh = NULL, auth_secret = NULL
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

/// Stops every device of an account, in all its units, and returns how many. The rows keep the
/// choices, and only a browser that is signed in can give its address back.
pub async fn clear_addresses_of_account_in(
    tx: &mut Transaction<'_, Sqlite>,
    account_id: &str,
) -> AppResult<u64> {
    Ok(sqlx::query(
        "UPDATE notification_devices
         SET endpoint = NULL, p256dh = NULL, auth_secret = NULL
         WHERE account_id = ?1 AND endpoint IS NOT NULL",
    )
    .bind(account_id)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

/// Deletes the courier devices of a person except the one in their hand. `None` deletes them all.
pub async fn revoke_other_courier_devices(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    current_device_id: Option<&str>,
) -> AppResult<u64> {
    let _turn = commerce_writes::enter(pool).await?;
    Ok(sqlx::query(
        "DELETE FROM notification_devices
         WHERE establishment_id = ?1 AND account_id = ?2 AND surface = 'courier'
           AND id IS NOT ?3",
    )
    .bind(establishment_id)
    .bind(account_id)
    .bind(current_device_id)
    .execute(pool)
    .await?
    .rows_affected())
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
