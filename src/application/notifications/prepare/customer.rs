//! Customer notices about one order: accepted, rejected, cancelled, ready, on the way.

use serde_json::Value;

use super::Subject;
use crate::application::notifications::text;
use crate::domain::notifications::NotificationKind;
use crate::error::AppResult;
use crate::infrastructure::database::queries::notification_subjects as subjects;

pub(super) async fn body(subject: &Subject<'_>, order_id: &str) -> AppResult<Option<Value>> {
    let &Subject { pool, notice, .. } = subject;
    let est_id = &notice.establishment_id;
    let Some(order) = subjects::order(pool, est_id, order_id).await? else {
        return Ok(None);
    };
    let state = order.state.as_str();
    let key = match subject.kind {
        NotificationKind::CustomerAccepted if matches!(state, "accepted" | "preparing") => {
            "notify.push.customer_accepted"
        }
        NotificationKind::CustomerRejected if state == "rejected" => {
            "notify.push.customer_rejected"
        }
        NotificationKind::CustomerCancelled if state == "cancelled" => {
            "notify.push.customer_cancelled"
        }
        NotificationKind::CustomerReady if state == "ready" => {
            if order.fulfillment != "delivery" {
                "notify.push.customer_ready_pickup"
            } else if subjects::order_has_live_delivery(pool, est_id, order_id).await? {
                // QR Fleet tells the customer when the courier leaves.
                return Ok(None);
            } else {
                "notify.push.customer_ready_delivery"
            }
        }
        NotificationKind::CustomerOnTheWay
            if !matches!(state, "completed" | "cancelled" | "rejected") =>
        {
            let Some(delivery) = subjects::delivery(pool, est_id, &notice.subject_id).await? else {
                return Ok(None);
            };
            if delivery.state != "picked_up"
                || delivery.order_id.as_deref() != Some(order_id)
                || Some(delivery.assignment_no) != notice.assignment_no
            {
                return Ok(None);
            }
            "notify.push.customer_on_the_way"
        }
        _ => return Ok(None),
    };
    Ok(Some(text::customer_order_status(
        subject.locale,
        subject.store_name,
        &order.public_id,
        order.order_number,
        key,
    )))
}
