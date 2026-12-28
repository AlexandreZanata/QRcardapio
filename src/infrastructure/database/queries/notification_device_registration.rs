//! Registration of one browser in `notification_devices`: handover, repair, and device limit.

use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use super::notification_devices::insert_kinds_in;
use crate::domain::notifications::{MAX_DEVICES_PER_ACCOUNT, NotificationKind, Surface};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::web_push::PushSubscription;

pub struct DeviceRegistration<'a> {
    pub establishment_id: &'a str,
    pub account_id: &'a str,
    pub surface: Surface,
    pub subscription: &'a PushSubscription,
    /// Id the browser kept from its last registration. It finds the row when the endpoint
    /// changed or was reported as gone, and is ignored unless it is a device of this person,
    /// unit and surface.
    pub known_device_id: Option<&'a str>,
    pub provider: &'a str,
    pub browser: &'a str,
    pub system: &'a str,
    /// Kinds switched on for a new device. A device already known keeps its own choice.
    pub default_kinds: &'a [NotificationKind],
    pub now_unix: i64,
}

#[derive(sqlx::FromRow)]
struct StoredDevice {
    id: String,
    account_id: String,
    surface: String,
}

/// Returns the device id and whether the limit replaced the least recently used device.
pub async fn register_device(
    pool: &SqlitePool,
    new: DeviceRegistration<'_>,
) -> AppResult<(String, bool)> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;

    // Cross-unit cleanup: identical endpoint AND encryption keys prove the same browser switched
    // to another signed-in person, so drop the previous person's rows everywhere.
    sqlx::query(
        "DELETE FROM notification_devices
         WHERE endpoint = ?1 AND p256dh = ?2 AND auth_secret = ?3 AND account_id <> ?4",
    )
    .bind(new.subscription.endpoint())
    .bind(new.subscription.public_key())
    .bind(new.subscription.auth_secret())
    .bind(new.account_id)
    .execute(&mut *tx)
    .await?;

    let same_endpoint: Option<StoredDevice> = sqlx::query_as(
        "SELECT id, account_id, surface FROM notification_devices
         WHERE establishment_id = ?1 AND endpoint = ?2",
    )
    .bind(new.establishment_id)
    .bind(new.subscription.endpoint())
    .fetch_optional(&mut *tx)
    .await?;
    if same_endpoint
        .as_ref()
        .is_some_and(|device| device.account_id != new.account_id)
    {
        return Err(AppError::Conflict("notify.error.endpoint_taken"));
    }

    let known = known_device_in(&mut tx, &new).await?;
    if let (Some(known), Some(other)) = (&known, &same_endpoint)
        && known.id != other.id
    {
        // One browser, two rows of the same person: keep the one with the person's choices.
        sqlx::query(
            "DELETE FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3",
        )
        .bind(new.establishment_id)
        .bind(new.account_id)
        .bind(&other.id)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(device) = known.or(same_endpoint) {
        refresh_in(&mut tx, &new, &device).await?;
        tx.commit().await?;
        return Ok((device.id, false));
    }

    let replaced_oldest = make_room_in(&mut tx, &new).await?;
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO notification_devices (
            id, establishment_id, account_id, surface, endpoint, p256dh, auth_secret,
            provider, browser, system, registered_at, last_used_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
    )
    .bind(&id)
    .bind(new.establishment_id)
    .bind(new.account_id)
    .bind(new.surface.as_str())
    .bind(new.subscription.endpoint())
    .bind(new.subscription.public_key())
    .bind(new.subscription.auth_secret())
    .bind(new.provider)
    .bind(new.browser)
    .bind(new.system)
    .bind(new.now_unix)
    .execute(&mut *tx)
    .await?;
    insert_kinds_in(&mut tx, new.establishment_id, &id, new.default_kinds).await?;
    tx.commit().await?;
    Ok((id, replaced_oldest))
}

async fn known_device_in(
    tx: &mut Transaction<'_, Sqlite>,
    new: &DeviceRegistration<'_>,
) -> AppResult<Option<StoredDevice>> {
    let Some(device_id) = new.known_device_id else {
        return Ok(None);
    };
    Ok(sqlx::query_as(
        "SELECT id, account_id, surface FROM notification_devices
         WHERE establishment_id = ?1 AND account_id = ?2 AND id = ?3 AND surface = ?4",
    )
    .bind(new.establishment_id)
    .bind(new.account_id)
    .bind(device_id)
    .bind(new.surface.as_str())
    .fetch_optional(&mut **tx)
    .await?)
}

/// Same browser again: new address and keys, same choices and same `registered_at`, so an event
/// in between is not lost.
async fn refresh_in(
    tx: &mut Transaction<'_, Sqlite>,
    new: &DeviceRegistration<'_>,
    device: &StoredDevice,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE notification_devices
         SET surface = ?1, endpoint = ?2, p256dh = ?3, auth_secret = ?4, provider = ?5,
             browser = ?6, system = ?7, last_used_at = ?8
         WHERE establishment_id = ?9 AND id = ?10 AND account_id = ?11",
    )
    .bind(new.surface.as_str())
    .bind(new.subscription.endpoint())
    .bind(new.subscription.public_key())
    .bind(new.subscription.auth_secret())
    .bind(new.provider)
    .bind(new.browser)
    .bind(new.system)
    .bind(new.now_unix)
    .bind(new.establishment_id)
    .bind(&device.id)
    .bind(new.account_id)
    .execute(&mut **tx)
    .await?;
    if device.surface != new.surface.as_str() {
        sqlx::query(
            "DELETE FROM notification_device_kinds
             WHERE establishment_id = ?1 AND device_id = ?2",
        )
        .bind(new.establishment_id)
        .bind(&device.id)
        .execute(&mut **tx)
        .await?;
        insert_kinds_in(tx, new.establishment_id, &device.id, new.default_kinds).await?;
    }
    Ok(())
}

/// Deletes devices so that the new one stays inside the limit: first those without an address,
/// then the least recently used. `true` when one that still received notices was deleted.
async fn make_room_in(
    tx: &mut Transaction<'_, Sqlite>,
    new: &DeviceRegistration<'_>,
) -> AppResult<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notification_devices
         WHERE establishment_id = ?1 AND account_id = ?2",
    )
    .bind(new.establishment_id)
    .bind(new.account_id)
    .fetch_one(&mut **tx)
    .await?;
    let excess = count - (MAX_DEVICES_PER_ACCOUNT as i64 - 1);
    if excess <= 0 {
        return Ok(false);
    }
    let deleted_with_address: Vec<bool> = sqlx::query_scalar(
        "DELETE FROM notification_devices
         WHERE establishment_id = ?1 AND id IN (
             SELECT id FROM notification_devices
             WHERE establishment_id = ?1 AND account_id = ?2
             ORDER BY endpoint IS NOT NULL, last_used_at ASC, registered_at ASC, id ASC
             LIMIT ?3
         )
         RETURNING endpoint IS NOT NULL",
    )
    .bind(new.establishment_id)
    .bind(new.account_id)
    .bind(excess)
    .fetch_all(&mut **tx)
    .await?;
    Ok(deleted_with_address.contains(&true))
}
