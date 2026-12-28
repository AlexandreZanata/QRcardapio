//! Send-time validation (subject still true, live role/entitlement) and payload assembly.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::SqlitePool;

use super::{audience, text};
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::MemberRole;
use crate::domain::notifications::{MAX_TTL_SECONDS, NotificationKind};
use crate::error::AppResult;
use crate::i18n::Locale;
use crate::infrastructure::database::queries::notification_queue::QueuedNotice;
use crate::infrastructure::database::queries::{
    notification_devices, notification_orders, team_access,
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

pub(super) async fn prepare_send(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    notice: &QueuedNotice,
    now: DateTime<Utc>,
) -> AppResult<PreparedSend> {
    let Some(kind) = NotificationKind::parse(&notice.kind) else {
        return Ok(PreparedSend::Skip);
    };
    let est_id = &notice.establishment_id;
    let store_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM establishments WHERE id = ?1")
            .bind(est_id)
            .fetch_optional(pool)
            .await?;
    let Some(store_name) = store_name else {
        return Ok(PreparedSend::Skip);
    };
    let ttl_seconds = (notice.expires_at - now.timestamp()).clamp(1, MAX_TTL_SECONDS);

    if let Some(device_id) = notice.device_id.as_deref() {
        let Some(device) = notification_devices::get_device(pool, est_id, device_id).await? else {
            return Ok(PreparedSend::Skip);
        };
        let Some(expected_surface) = kind.surface() else {
            return Ok(PreparedSend::Skip);
        };
        if device.surface != expected_surface.as_str() {
            return Ok(PreparedSend::Skip);
        }
        let Some(role) = team_access::member_role(pool, est_id, &device.account_id).await? else {
            return Ok(PreparedSend::Skip);
        };
        let locale_raw: Option<String> =
            sqlx::query_scalar("SELECT preferred_locale FROM accounts WHERE id = ?1")
                .bind(&device.account_id)
                .fetch_optional(pool)
                .await?;
        let locale = locale_raw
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
            build_courier_body(
                pool,
                est_id,
                &courier_id,
                kind,
                notice,
                locale,
                &store_name,
                now,
            )
            .await?
        } else {
            build_team_body(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                notice,
                locale,
                &store_name,
                now,
            )
            .await?
        };
        let Some(body) = body else {
            return Ok(PreparedSend::Skip);
        };
        let tag = body
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or(kind.as_str())
            .to_owned();
        let Ok(subscription) =
            PushSubscription::parse(&device.endpoint, &device.p256dh, &device.auth_secret)
        else {
            return Ok(PreparedSend::Skip);
        };
        return Ok(PreparedSend::Send {
            outgoing: OutgoingNotice {
                endpoint: device.endpoint,
                kind,
                tag,
                ttl_seconds,
                urgency: kind.urgency(),
                body,
            },
            subscription: Box::new(subscription),
            gone_account_id: Some(device.account_id),
        });
    }

    if let Some(sub_id) = notice.order_subscription_id.as_deref() {
        let Some(sub) = notification_orders::get_order_sub(pool, est_id, sub_id).await? else {
            return Ok(PreparedSend::Skip);
        };
        let locale = Locale::parse(&sub.locale).unwrap_or_default();
        let Some(body) = build_customer_body(
            pool,
            est_id,
            &sub.order_id,
            kind,
            notice,
            locale,
            &store_name,
        )
        .await?
        else {
            return Ok(PreparedSend::Skip);
        };
        let tag = body
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or(kind.as_str())
            .to_owned();
        let Ok(subscription) =
            PushSubscription::parse(&sub.endpoint, &sub.p256dh, &sub.auth_secret)
        else {
            return Ok(PreparedSend::Skip);
        };
        return Ok(PreparedSend::Send {
            outgoing: OutgoingNotice {
                endpoint: sub.endpoint,
                kind,
                tag,
                ttl_seconds,
                urgency: kind.urgency(),
                body,
            },
            subscription: Box::new(subscription),
            gone_account_id: None,
        });
    }

    Ok(PreparedSend::Skip)
}

#[allow(clippy::too_many_arguments)]
async fn build_courier_body(
    pool: &SqlitePool,
    est_id: &str,
    courier_id: &str,
    kind: NotificationKind,
    notice: &QueuedNotice,
    locale: Locale,
    store_name: &str,
    now: DateTime<Utc>,
) -> AppResult<Option<Value>> {
    match kind {
        NotificationKind::CourierOffer => {
            let row: Option<(String, i64, i64, String, i64, Option<i64>)> = sqlx::query_as(
                "SELECT o.state, o.expires_at, o.delivery_version,
                        d.state, d.version, ord.order_number
                 FROM fleet_delivery_offers o
                 INNER JOIN fleet_deliveries d
                    ON d.establishment_id = o.establishment_id AND d.id = o.delivery_id
                 LEFT JOIN orders ord
                    ON d.source = 'order' AND ord.establishment_id = d.establishment_id AND ord.id = d.order_id
                 WHERE o.establishment_id = ?1 AND o.delivery_id = ?2 AND o.courier_id = ?3",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .bind(courier_id)
            .fetch_optional(pool)
            .await?;
            let Some((offer_state, offer_exp, offer_ver, del_state, del_ver, order_no)) = row
            else {
                return Ok(None);
            };
            if offer_state != "open"
                || offer_exp <= now.timestamp()
                || del_state != "pending"
                || del_ver != offer_ver
            {
                return Ok(None);
            }
            Ok(Some(text::courier_offer(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
            )))
        }
        NotificationKind::CourierAssigned => {
            let row: Option<(String, Option<String>, i64, Option<i64>)> = sqlx::query_as(
                "SELECT d.state, d.courier_id, d.assignment_no, ord.order_number
                 FROM fleet_deliveries d
                 LEFT JOIN orders ord
                    ON d.source = 'order' AND ord.establishment_id = d.establishment_id AND ord.id = d.order_id
                 WHERE d.establishment_id = ?1 AND d.id = ?2",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .fetch_optional(pool)
            .await?;
            let Some((state, assigned_to, assign_no, order_no)) = row else {
                return Ok(None);
            };
            if state != "assigned"
                || assigned_to.as_deref() != Some(courier_id)
                || Some(assign_no) != notice.assignment_no
            {
                return Ok(None);
            }
            Ok(Some(text::courier_assigned(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
            )))
        }
        NotificationKind::CourierTrip => {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)
                 FROM fleet_trip_stops s
                 INNER JOIN fleet_trips t
                    ON t.establishment_id = s.establishment_id AND t.id = s.trip_id
                 INNER JOIN fleet_deliveries d
                    ON d.establishment_id = s.establishment_id AND d.id = s.delivery_id
                 WHERE s.establishment_id = ?1
                   AND s.trip_id = ?2
                   AND t.courier_id = ?3
                   AND d.courier_id = ?3
                   AND d.assignment_no = s.assignment_no
                   AND d.state = 'assigned'",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .bind(courier_id)
            .fetch_one(pool)
            .await?;
            if count == 0 {
                return Ok(None);
            }
            Ok(Some(text::courier_trip(
                locale,
                store_name,
                &notice.subject_id,
                count,
            )))
        }
        NotificationKind::CourierRemoved => {
            let row: Option<(String, Option<String>, Option<i64>)> = sqlx::query_as(
                "SELECT d.state, d.courier_id, ord.order_number
                 FROM fleet_deliveries d
                 LEFT JOIN orders ord
                    ON d.source = 'order' AND ord.establishment_id = d.establishment_id AND ord.id = d.order_id
                 WHERE d.establishment_id = ?1 AND d.id = ?2",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .fetch_optional(pool)
            .await?;
            let Some((state, current_courier, order_no)) = row else {
                return Ok(None);
            };
            // Skip if the delivery was reassigned back to this courier before the notice went out.
            if current_courier.as_deref() == Some(courier_id)
                && matches!(state.as_str(), "assigned" | "picked_up")
            {
                return Ok(None);
            }
            Ok(Some(text::courier_removed(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
            )))
        }
        _ => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_team_body(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    kind: NotificationKind,
    notice: &QueuedNotice,
    locale: Locale,
    store_name: &str,
    now: DateTime<Utc>,
) -> AppResult<Option<Value>> {
    match kind {
        NotificationKind::NewOrder => {
            let row: Option<(i64, String, String, String, Option<String>, String)> =
                sqlx::query_as(
                    "SELECT o.order_number, o.channel, o.state, o.acceptance_deadline_at,
                        sch.scheduled_for, COALESCE(cs.time_zone, 'America/Sao_Paulo')
                 FROM orders o
                 LEFT JOIN scheduled_orders sch
                    ON sch.establishment_id = o.establishment_id AND sch.order_id = o.id
                 LEFT JOIN commercial_settings cs
                    ON cs.establishment_id = o.establishment_id
                 WHERE o.establishment_id = ?1 AND o.id = ?2",
                )
                .bind(est_id)
                .bind(&notice.subject_id)
                .fetch_optional(pool)
                .await?;
            let Some((order_no, channel, state, deadline_raw, scheduled_for, tz)) = row else {
                return Ok(None);
            };
            if state != "placed" {
                return Ok(None);
            }
            let Ok(deadline) = DateTime::parse_from_rfc3339(&deadline_raw) else {
                return Ok(None);
            };
            if deadline.with_timezone(&Utc) <= now {
                return Ok(None);
            }
            if !audience::can_receive_team_kind(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                Some(&channel),
                now,
            )
            .await?
            {
                return Ok(None);
            }
            Ok(text::new_order(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
                &channel,
                scheduled_for.as_deref(),
                &tz,
            ))
        }
        NotificationKind::OrderCancelled => {
            let row: Option<(i64, String, String)> = sqlx::query_as(
                "SELECT order_number, channel, state FROM orders
                 WHERE establishment_id = ?1 AND id = ?2",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .fetch_optional(pool)
            .await?;
            let Some((order_no, channel, state)) = row else {
                return Ok(None);
            };
            if state != "cancelled" {
                return Ok(None);
            }
            if !audience::can_receive_team_kind(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                Some(&channel),
                now,
            )
            .await?
            {
                return Ok(None);
            }
            Ok(text::order_cancelled(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
                &channel,
            ))
        }
        NotificationKind::PaymentRefunded => {
            let row: Option<(i64, String)> = sqlx::query_as(
                "SELECT o.order_number, o.channel
                 FROM orders o
                 WHERE o.establishment_id = ?1 AND o.id = ?2
                   AND EXISTS (
                       SELECT 1 FROM order_payments op
                       INNER JOIN payment_refunds pr
                          ON pr.establishment_id = op.establishment_id AND pr.payment_id = op.id
                       WHERE op.establishment_id = o.establishment_id AND op.order_id = o.id
                   )",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .fetch_optional(pool)
            .await?;
            let Some((order_no, channel)) = row else {
                return Ok(None);
            };
            if !audience::can_receive_team_kind(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                Some(&channel),
                now,
            )
            .await?
            {
                return Ok(None);
            }
            Ok(text::payment_refunded(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
                &channel,
            ))
        }
        NotificationKind::LowRating => {
            if !audience::can_receive_team_kind(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                None,
                now,
            )
            .await?
            {
                return Ok(None);
            }
            let row: Option<(i64, i64)> = sqlx::query_as(
                "SELECT o.order_number, r.stars
                 FROM order_ratings r
                 INNER JOIN orders o
                    ON o.establishment_id = r.establishment_id AND o.id = r.order_id
                 WHERE r.establishment_id = ?1 AND r.order_id = ?2
                   AND r.stars <= 2 AND r.replied_at IS NULL AND r.hidden_at IS NULL",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .fetch_optional(pool)
            .await?;
            let Some((order_no, stars)) = row else {
                return Ok(None);
            };
            Ok(Some(text::low_rating(
                locale,
                store_name,
                &notice.subject_id,
                order_no,
                stars,
            )))
        }
        NotificationKind::TableCall => {
            if !audience::can_receive_team_kind(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                None,
                now,
            )
            .await?
            {
                return Ok(None);
            }
            let row: Option<(String, String, String)> = sqlx::query_as(
                "SELECT c.session_id, c.kind, t.label
                 FROM table_waiter_calls c
                 INNER JOIN table_sessions s
                    ON s.establishment_id = c.establishment_id AND s.id = c.session_id
                 INNER JOIN restaurant_tables t
                    ON t.establishment_id = s.establishment_id AND t.id = s.table_id
                 WHERE c.establishment_id = ?1 AND c.id = ?2 AND c.status = 'open'",
            )
            .bind(est_id)
            .bind(&notice.subject_id)
            .fetch_optional(pool)
            .await?;
            let Some((session_id, call_kind, table_label)) = row else {
                return Ok(None);
            };
            Ok(Some(text::table_call(
                locale,
                store_name,
                &session_id,
                &table_label,
                &call_kind,
            )))
        }
        NotificationKind::Test => {
            if !audience::can_receive_team_kind(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                kind,
                None,
                now,
            )
            .await?
            {
                return Ok(None);
            }
            Ok(Some(text::test_notice(locale, store_name)))
        }
        _ => Ok(None),
    }
}

async fn build_customer_body(
    pool: &SqlitePool,
    est_id: &str,
    order_id: &str,
    kind: NotificationKind,
    notice: &QueuedNotice,
    locale: Locale,
    store_name: &str,
) -> AppResult<Option<Value>> {
    if kind == NotificationKind::CustomerOnTheWay {
        let row: Option<(String, Option<String>, i64, String, i64, String)> = sqlx::query_as(
            "SELECT d.state, d.order_id, d.assignment_no, o.public_id, o.order_number, o.state
             FROM fleet_deliveries d
             INNER JOIN orders o
                ON o.establishment_id = d.establishment_id AND o.id = d.order_id
             WHERE d.establishment_id = ?1 AND d.id = ?2",
        )
        .bind(est_id)
        .bind(&notice.subject_id)
        .fetch_optional(pool)
        .await?;
        let Some((del_state, del_order_id, assign_no, public_id, order_no, order_state)) = row
        else {
            return Ok(None);
        };
        if del_state != "picked_up"
            || del_order_id.as_deref() != Some(order_id)
            || Some(assign_no) != notice.assignment_no
            || matches!(order_state.as_str(), "completed" | "cancelled" | "rejected")
        {
            return Ok(None);
        }
        return Ok(Some(text::customer_order_status(
            locale,
            store_name,
            &public_id,
            order_no,
            "notify.push.customer_on_the_way",
        )));
    }

    let row: Option<(String, i64, String, String)> = sqlx::query_as(
        "SELECT public_id, order_number, state, fulfillment
         FROM orders WHERE establishment_id = ?1 AND id = ?2",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    let Some((public_id, order_no, state, fulfillment)) = row else {
        return Ok(None);
    };

    let key = match kind {
        NotificationKind::CustomerAccepted
            if matches!(state.as_str(), "accepted" | "preparing") =>
        {
            "notify.push.customer_accepted"
        }
        NotificationKind::CustomerRejected if state == "rejected" => {
            "notify.push.customer_rejected"
        }
        NotificationKind::CustomerCancelled if state == "cancelled" => {
            "notify.push.customer_cancelled"
        }
        NotificationKind::CustomerReady if state == "ready" => {
            if fulfillment == "delivery" {
                let has_fleet: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                         SELECT 1 FROM fleet_deliveries
                         WHERE establishment_id = ?1 AND order_id = ?2
                           AND state NOT IN ('cancelled', 'returned')
                     )",
                )
                .bind(est_id)
                .bind(order_id)
                .fetch_one(pool)
                .await?;
                if has_fleet {
                    return Ok(None);
                }
                "notify.push.customer_ready_delivery"
            } else {
                "notify.push.customer_ready_pickup"
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(text::customer_order_status(
        locale, store_name, &public_id, order_no, key,
    )))
}
