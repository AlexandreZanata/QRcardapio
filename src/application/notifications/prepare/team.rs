//! Team notices: new or cancelled order, refund, low rating, table call, and the test.

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::Subject;
use crate::application::entitlements::Enforcement;
use crate::application::notifications::{audience, text};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::MemberRole;
use crate::domain::notifications::NotificationKind;
use crate::error::AppResult;
use crate::infrastructure::database::queries::notification_subjects as subjects;

pub(super) async fn body(
    subject: &Subject<'_>,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    role: MemberRole,
) -> AppResult<Option<Value>> {
    let &Subject {
        pool,
        notice,
        kind,
        locale,
        store_name,
        now,
    } = subject;
    let est_id = &notice.establishment_id;
    let subject_id = &notice.subject_id;

    let order = if matches!(
        kind,
        NotificationKind::NewOrder
            | NotificationKind::OrderCancelled
            | NotificationKind::PaymentRefunded
    ) {
        let Some(order) = subjects::order(pool, est_id, subject_id).await? else {
            return Ok(None);
        };
        Some(order)
    } else {
        None
    };
    let channel = order.as_ref().map(|order| order.channel.as_str());
    if !audience::can_receive_team_kind(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        kind,
        channel,
        now,
    )
    .await?
    {
        return Ok(None);
    }

    match (kind, order) {
        (NotificationKind::NewOrder, Some(order)) => {
            let waiting = order.state == "placed"
                && DateTime::parse_from_rfc3339(&order.acceptance_deadline_at)
                    .is_ok_and(|deadline| deadline.with_timezone(&Utc) > now);
            // The sender waits for the first try of an automatic acceptance, so here the order is
            // either still waiting for a person or already accepted by the rule of the owner.
            let accepted_alone = matches!(order.state.as_str(), "accepted" | "preparing")
                && subjects::accepted_by_automation(pool, est_id, subject_id).await?;
            if !waiting && !accepted_alone {
                return Ok(None);
            }
            let schedule = subjects::order_schedule(pool, est_id, subject_id).await?;
            Ok(text::new_order(
                locale,
                store_name,
                subject_id,
                order.order_number,
                &order.channel,
                accepted_alone,
                schedule
                    .as_ref()
                    .map(|s| (s.scheduled_for.as_str(), s.time_zone.as_str())),
            ))
        }
        (NotificationKind::OrderCancelled, Some(order)) if order.state == "cancelled" => {
            Ok(text::order_cancelled(
                locale,
                store_name,
                subject_id,
                order.order_number,
                &order.channel,
            ))
        }
        (NotificationKind::PaymentRefunded, Some(order)) => {
            if !subjects::order_has_refund(pool, est_id, subject_id).await? {
                return Ok(None);
            }
            Ok(text::payment_refunded(
                locale,
                store_name,
                subject_id,
                order.order_number,
                &order.channel,
            ))
        }
        (NotificationKind::LowRating, _) => {
            let rating = subjects::open_low_rating(pool, est_id, subject_id).await?;
            Ok(rating.map(|rating| {
                text::low_rating(
                    locale,
                    store_name,
                    subject_id,
                    rating.order_number,
                    rating.stars,
                )
            }))
        }
        (NotificationKind::TableCall, _) => {
            let call = subjects::open_table_call(pool, est_id, subject_id).await?;
            Ok(call.map(|call| {
                text::table_call(
                    locale,
                    store_name,
                    &call.session_id,
                    &call.table_label,
                    &call.kind,
                )
            }))
        }
        (NotificationKind::Test, _) => Ok(Some(text::test_notice(locale, store_name))),
        _ => Ok(None),
    }
}
