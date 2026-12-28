//! What Fleet does when an order is completed without its delivery (ADR-027).

use sqlx::{Sqlite, Transaction};

use super::deliveries::cancel_as_system_in;
use crate::error::AppResult;
use crate::infrastructure::database::queries::domain_events::StoredEvent;
use crate::infrastructure::database::queries::fleet_deliveries;

/// Outbox consumer: when the store completes an order by hand, a delivery that still waits for a
/// courier is cancelled, so nobody is sent to collect money for a finished order. A delivery that a
/// courier has (`assigned`, `picked_up`) or that `failed` stays as it is and is closed by a person.
///
/// The usual completion comes from `DeliveryCompleted`: the delivery is then `delivered` and this
/// consumer finds nothing.
///
/// This consumer is newer than the outbox, so without a checkpoint it starts at the first event and
/// replays every old `OrderCompleted`. That is harmless, and it does the cleanup the old versions
/// lacked: `completed` is a final state, so a delivery that was waiting then is still not needed,
/// and `list_waiting_at_completion_in` leaves out what a person put back in the queue later. The
/// result is the same on a replay as when the event was new. It publishes no event, touches no
/// payout, and a second run finds the delivery already `cancelled`.
pub async fn handle_order_completed(
    tx: &mut Transaction<'_, Sqlite>,
    event: &StoredEvent,
) -> AppResult<()> {
    let waiting = fleet_deliveries::list_waiting_at_completion_in(
        tx,
        &event.establishment_id,
        &event.aggregate_id,
        &event.occurred_at,
    )
    .await?;
    for delivery in &waiting {
        cancel_as_system_in(tx, event, delivery).await?;
    }
    Ok(())
}
