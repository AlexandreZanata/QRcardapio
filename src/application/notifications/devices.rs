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
use crate::infrastructure::database::queries::notification_device_registration::{
    self, DeviceRegistration,
};
use crate::infrastructure::database::queries::{notification_devices, notification_queue};
use crate::infrastructure::web_push::PushSubscription;

/// The browser of a registration, as it presents itself.
pub struct BrowserInput<'a> {
    pub subscription: &'a PushSubscription,
    /// Device id the page kept from the last registration of this person in this browser.
    pub known_device_id: Option<&'a str>,
    pub user_agent: &'a str,
}

#[allow(clippy::too_many_arguments)]
pub async fn register_team_device(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    account_id: &str,
    role: MemberRole,
    browser: BrowserInput<'_>,
    now: DateTime<Utc>,
) -> AppResult<(String, bool)> {
    let offered = offered_team_kinds(pool, catalog, enforcement, est_id, role, now).await?;
    if offered.is_empty() {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    register(
        pool,
        est_id,
        account_id,
        Surface::Team,
        browser,
        &offered,
        now,
    )
    .await
}

pub async fn register_courier_device(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    browser: BrowserInput<'_>,
    now: DateTime<Utc>,
) -> AppResult<(String, bool)> {
    register(
        pool,
        est_id,
        account_id,
        Surface::Courier,
        browser,
        &NotificationKind::COURIER_ALL,
        now,
    )
    .await
}

async fn register(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    surface: Surface,
    input: BrowserInput<'_>,
    default_kinds: &[NotificationKind],
    now: DateTime<Utc>,
) -> AppResult<(String, bool)> {
    let provider = PushProvider::from_endpoint(input.subscription.endpoint())
        .ok_or(AppError::Validation("commerce.invalid_push_subscription"))?;
    let (browser, system) = parse_device_label(input.user_agent);
    notification_device_registration::register_device(
        pool,
        DeviceRegistration {
            establishment_id,
            account_id,
            surface,
            subscription: input.subscription,
            known_device_id: input.known_device_id,
            provider: provider.as_str(),
            browser,
            system,
            default_kinds,
            now_unix: now.timestamp(),
        },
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestOutcome {
    /// Waiting in the queue: this request put it there, or one of the last 10 seconds did.
    Queued,
    /// The queue of the establishment is full, so no notice will arrive.
    QueueFull,
    /// Not a team device of this person in this establishment.
    UnknownDevice,
}

/// Enqueues a single test notification to one team device owned by `account_id`.
pub async fn enqueue_test(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    device_id: &str,
    now: DateTime<Utc>,
) -> AppResult<TestOutcome> {
    let now_unix = now.timestamp();
    // Device and cooldown are read inside the write turn: two clicks at once queue one notice.
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let device =
        notification_devices::get_device_for_account(&mut *tx, est_id, account_id, device_id)
            .await?;
    let Some(device) = device.filter(|device| device.surface == Surface::Team.as_str()) else {
        return Ok(TestOutcome::UnknownDevice);
    };
    let since = now_unix - TEST_COOLDOWN_SECONDS;
    if notification_queue::has_test_since(&mut *tx, est_id, &device.id, since).await? {
        return Ok(TestOutcome::Queued);
    }
    let subject_key = format!("test:{}", Uuid::now_v7());
    let expires_at = now_unix.saturating_add(NotificationKind::Test.default_lifetime_secs());
    let queued = notification_queue::enqueue_device_in(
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
    Ok(if queued {
        TestOutcome::Queued
    } else {
        TestOutcome::QueueFull
    })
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

/// Stops the notices of a courier on every phone except `current_device_id`.
pub async fn revoke_other_courier_devices(
    pool: &SqlitePool,
    est_id: &str,
    account_id: &str,
    current_device_id: Option<&str>,
) -> AppResult<u64> {
    notification_devices::revoke_other_courier_devices(pool, est_id, account_id, current_device_id)
        .await
}
