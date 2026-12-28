//! Device registration, preference updates, test notification enqueue, and revocation.

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use super::audience::offered_team_kinds;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::MemberRole;
use crate::domain::notifications::{
    NotificationKind, PushProvider, Surface, TEST_COOLDOWN_SECONDS, parse_device_label,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{notification_devices, notification_queue};
use crate::infrastructure::web_push::PushSubscription;

#[allow(clippy::too_many_arguments)]
pub async fn register_team_device(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    account_id: &str,
    role: MemberRole,
    subscription: &PushSubscription,
    user_agent: &str,
    now: DateTime<Utc>,
) -> AppResult<(String, bool)> {
    let offered = offered_team_kinds(pool, catalog, enforcement, est_id, role, now).await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let provider = PushProvider::from_endpoint(subscription.endpoint())
        .ok_or(AppError::Validation("commerce.invalid_push_subscription"))?;
    let (browser, system) = parse_device_label(user_agent);
    notification_devices::register_device(
        pool,
        est_id,
        account_id,
        Surface::Team,
        subscription,
        provider.as_str(),
        browser,
        system,
        &offered,
        now.timestamp(),
    )
    .await
}

pub async fn register_courier_device(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    subscription: &PushSubscription,
    user_agent: &str,
    now: DateTime<Utc>,
) -> AppResult<(String, bool)> {
    let provider = PushProvider::from_endpoint(subscription.endpoint())
        .ok_or(AppError::Validation("commerce.invalid_push_subscription"))?;
    let (browser, system) = parse_device_label(user_agent);
    notification_devices::register_device(
        pool,
        est_id,
        account_id,
        Surface::Courier,
        subscription,
        provider.as_str(),
        browser,
        system,
        &NotificationKind::COURIER_ALL,
        now.timestamp(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn update_team_kinds(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    account_id: &str,
    role: MemberRole,
    device_id: &str,
    selected_raw: &[String],
    now: DateTime<Utc>,
) -> AppResult<bool> {
    let offered = offered_team_kinds(pool, catalog, enforcement, est_id, role, now).await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    let filtered: Vec<NotificationKind> = offered
        .into_iter()
        .filter(|kind| selected_raw.iter().any(|raw| raw == kind.as_str()))
        .collect();
    notification_devices::replace_kinds(pool, est_id, account_id, device_id, &filtered).await
}

/// Enqueues a single test notification to one device owned by `account_id`.
/// A repeat click within 10 s returns `Ok(true)` (rate-limited silently without a second row).
pub async fn enqueue_test(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    device_id: &str,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    let Some(device) =
        notification_devices::get_device_for_account(pool, est_id, account_id, device_id).await?
    else {
        return Ok(false);
    };
    if device.surface != Surface::Team.as_str() {
        return Ok(false);
    }
    let now_unix = now.timestamp();
    if notification_queue::has_test_since(
        pool,
        est_id,
        &device.id,
        now_unix - TEST_COOLDOWN_SECONDS,
    )
    .await?
    {
        return Ok(true);
    }
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if notification_devices::get_device_for_account(&mut *tx, est_id, account_id, device_id)
        .await?
        .is_none()
    {
        return Ok(false);
    }
    let subject_key = format!("test:{}", Uuid::now_v7());
    let expires_at = now_unix.saturating_add(NotificationKind::Test.default_lifetime_secs());
    notification_queue::enqueue_device_in(
        &mut tx,
        notification_queue::SingleEnqueue {
            establishment_id: est_id,
            kind: NotificationKind::Test,
            subject_key: &subject_key,
            subject_id: &device.id,
            assignment_no: None,
            device_id: &device.id,
            provider: &device.provider,
            now_unix,
            expires_at,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn revoke(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    device_id: &str,
    surface: Option<Surface>,
) -> AppResult<bool> {
    notification_devices::revoke_device(pool, est_id, account_id, device_id, surface).await
}
