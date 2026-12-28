//! Courier notices: offer, manual assignment, trip, and delivery taken away.

use serde_json::Value;

use super::Subject;
use crate::application::notifications::text;
use crate::domain::notifications::NotificationKind;
use crate::error::AppResult;
use crate::infrastructure::database::queries::notification_subjects as subjects;

pub(super) async fn body(subject: &Subject<'_>, courier_id: &str) -> AppResult<Option<Value>> {
    let &Subject {
        pool,
        notice,
        locale,
        store_name,
        now,
        ..
    } = subject;
    let est_id = &notice.establishment_id;
    let subject_id = &notice.subject_id;
    match subject.kind {
        NotificationKind::CourierOffer => {
            let Some(offer) = subjects::offer(pool, est_id, subject_id, courier_id).await? else {
                return Ok(None);
            };
            let open = offer.offer_state == "open"
                && offer.expires_at > now.timestamp()
                && offer.delivery_state == "pending"
                && offer.delivery_version == offer.offered_version;
            Ok(open
                .then(|| text::courier_offer(locale, store_name, subject_id, offer.order_number)))
        }
        NotificationKind::CourierAssigned => {
            let Some(delivery) = subjects::delivery(pool, est_id, subject_id).await? else {
                return Ok(None);
            };
            let still_his = delivery.state == "assigned"
                && delivery.courier_id.as_deref() == Some(courier_id)
                && Some(delivery.assignment_no) == notice.assignment_no;
            Ok(still_his.then(|| {
                text::courier_assigned(locale, store_name, subject_id, delivery.order_number)
            }))
        }
        NotificationKind::CourierTrip => {
            let stops =
                subjects::count_assigned_trip_stops(pool, est_id, subject_id, courier_id).await?;
            Ok((stops > 0).then(|| text::courier_trip(locale, store_name, subject_id, stops)))
        }
        NotificationKind::CourierRemoved => {
            let Some(delivery) = subjects::delivery(pool, est_id, subject_id).await? else {
                return Ok(None);
            };
            // Given back to the same courier before the notice went out: nothing was taken away.
            let his_again = delivery.courier_id.as_deref() == Some(courier_id)
                && matches!(delivery.state.as_str(), "assigned" | "picked_up");
            Ok((!his_again).then(|| {
                text::courier_removed(locale, store_name, subject_id, delivery.order_number)
            }))
        }
        _ => Ok(None),
    }
}
