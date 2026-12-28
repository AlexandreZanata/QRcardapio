//! Send-time validation (subject still true, live role/entitlement) and payload assembly.
//! What is still true and what it says is decided per audience in the submodules.

mod courier;
mod customer;
mod team;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::SqlitePool;

use super::audience;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::notifications::{MAX_TTL_SECONDS, NotificationKind};
use crate::error::AppResult;
use crate::i18n::Locale;
use crate::infrastructure::database::queries::notification_claims::QueuedNotice;
use crate::infrastructure::database::queries::{
    notification_devices, notification_orders, notification_subjects, team_access,
};
use crate::infrastructure::web_push::PushSubscription;

#[derive(Debug, Clone)]
pub struct OutgoingNotice {
    pub endpoint: String,
    pub kind: NotificationKind,
    pub tag: String,
    pub ttl_seconds: i64,
    pub urgency: &'static str,
    pub body: Value,
}

pub(super) enum PreparedSend {
    Skip,
    Send {
        outgoing: OutgoingNotice,
        subscription: Box<PushSubscription>,
        gone_account_id: Option<String>,
    },
}

/// One claimed notice with everything the audiences need to decide and write it.
struct Subject<'a> {
    pool: &'a SqlitePool,
    notice: &'a QueuedNotice,
    kind: NotificationKind,
    locale: Locale,
    store_name: &'a str,
    now: DateTime<Utc>,
}

/// Browser that receives the notice: a device of the team or a courier, or one order's customer.
struct Target {
    endpoint: String,
    p256dh: String,
    auth_secret: String,
    account_id: Option<String>,
}

pub(super) async fn prepare_send(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    notice: &QueuedNotice,
    now: DateTime<Utc>,
) -> AppResult<PreparedSend> {
    let est_id = &notice.establishment_id;
    let Some(kind) = NotificationKind::parse(&notice.kind) else {
        return Ok(PreparedSend::Skip);
    };
    let Some(store_name) = notification_subjects::store_name(pool, est_id).await? else {
        return Ok(PreparedSend::Skip);
    };
    let subject = |locale| Subject {
        pool,
        notice,
        kind,
        locale,
        store_name: &store_name,
        now,
    };

    let (body, target) = if let Some(device_id) = notice.device_id.as_deref() {
        let Some(device) = notification_devices::get_device(pool, est_id, device_id).await? else {
            return Ok(PreparedSend::Skip);
        };
        if kind.surface().map(|surface| surface.as_str()) != Some(device.surface.as_str()) {
            return Ok(PreparedSend::Skip);
        }
        let Some(role) = team_access::member_role(pool, est_id, &device.account_id).await? else {
            return Ok(PreparedSend::Skip);
        };
        let locale = notification_subjects::account_locale(pool, &device.account_id)
            .await?
            .as_deref()
            .and_then(Locale::parse)
            .unwrap_or_default();
        let body = if kind.is_courier() {
            let Some(courier_id) = audience::courier_for_push(
                pool,
                catalog,
                enforcement,
                est_id,
                &device.account_id,
                role,
                now,
            )
            .await?
            else {
                return Ok(PreparedSend::Skip);
            };
            courier::body(&subject(locale), &courier_id).await?
        } else {
            team::body(&subject(locale), catalog, enforcement, role).await?
        };
        let target = Target {
            endpoint: device.endpoint,
            p256dh: device.p256dh,
            auth_secret: device.auth_secret,
            account_id: Some(device.account_id),
        };
        (body, target)
    } else if let Some(sub_id) = notice.order_subscription_id.as_deref() {
        let Some(sub) = notification_orders::get_order_sub(pool, est_id, sub_id).await? else {
            return Ok(PreparedSend::Skip);
        };
        let locale = Locale::parse(&sub.locale).unwrap_or_default();
        let body = customer::body(&subject(locale), &sub.order_id).await?;
        let target = Target {
            endpoint: sub.endpoint,
            p256dh: sub.p256dh,
            auth_secret: sub.auth_secret,
            account_id: None,
        };
        (body, target)
    } else {
        return Ok(PreparedSend::Skip);
    };

    let Some(body) = body else {
        return Ok(PreparedSend::Skip);
    };
    let Ok(subscription) =
        PushSubscription::parse(&target.endpoint, &target.p256dh, &target.auth_secret)
    else {
        return Ok(PreparedSend::Skip);
    };
    let tag = body
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or(kind.as_str())
        .to_owned();
    Ok(PreparedSend::Send {
        outgoing: OutgoingNotice {
            endpoint: target.endpoint,
            kind,
            tag,
            ttl_seconds: (notice.expires_at - now.timestamp()).clamp(1, MAX_TTL_SECONDS),
            urgency: kind.urgency(),
            body,
        },
        subscription: Box::new(subscription),
        gone_account_id: target.account_id,
    })
}
