//! Live role and entitlement checks for phone notifications (page, registration, and send time).

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::notifications::NotificationKind;
use crate::error::AppResult;
use crate::infrastructure::database::queries::fleet_couriers;

async fn allowed(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    op: Operation,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    Ok(authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        op,
        billing_date(now),
    )
    .await?
    .is_ok())
}

fn channel_order_operation(channel: &str) -> Option<Operation> {
    match channel {
        "delivery" | "pickup" => Some(Operation::DeliveryOrderProgress),
        "external" => Some(Operation::ConnectOrderProgress),
        "table" => Some(Operation::TablesOrderProgress),
        _ => None,
    }
}

fn channel_refund_operation(channel: &str) -> Option<Operation> {
    match channel {
        "delivery" | "pickup" => Some(Operation::DeliveryOrderProgress),
        "external" => Some(Operation::ConnectOrderProgress),
        "table" => Some(Operation::TablesOrderProgress),
        "counter" => Some(Operation::PosSaleRegister),
        _ => None,
    }
}

/// Lists the team notification kinds offered to `role` in `est_id` right now.
pub async fn offered_team_kinds(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    now: DateTime<Utc>,
) -> AppResult<Vec<NotificationKind>> {
    let delivery_progress = allowed(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::DeliveryOrderProgress,
        now,
    )
    .await?;
    let connect_progress = allowed(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::ConnectOrderProgress,
        now,
    )
    .await?;
    let tables_progress = allowed(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::TablesOrderProgress,
        now,
    )
    .await?;
    let pos_register = allowed(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::PosSaleRegister,
        now,
    )
    .await?;
    let tables_bill_close = allowed(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::TablesBillClose,
        now,
    )
    .await?;

    let any_order_progress = delivery_progress || connect_progress || tables_progress;
    let mut out = Vec::new();
    if any_order_progress {
        out.push(NotificationKind::NewOrder);
        out.push(NotificationKind::OrderCancelled);
    }
    if (any_order_progress || pos_register) && Operation::DeliveryOrderRefund.permits(role) {
        out.push(NotificationKind::PaymentRefunded);
    }
    if delivery_progress && Operation::DeliveryRatingModerate.permits(role) {
        out.push(NotificationKind::LowRating);
    }
    if tables_bill_close {
        out.push(NotificationKind::TableCall);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub async fn can_receive_team_kind(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    kind: NotificationKind,
    channel: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    match kind {
        NotificationKind::NewOrder | NotificationKind::OrderCancelled => {
            let Some(op) = channel.and_then(channel_order_operation) else {
                return Ok(false);
            };
            allowed(pool, catalog, enforcement, est_id, role, op, now).await
        }
        NotificationKind::PaymentRefunded => {
            if !Operation::DeliveryOrderRefund.permits(role) {
                return Ok(false);
            }
            let Some(op) = channel.and_then(channel_refund_operation) else {
                return Ok(false);
            };
            allowed(pool, catalog, enforcement, est_id, role, op, now).await
        }
        NotificationKind::LowRating => {
            if !Operation::DeliveryRatingModerate.permits(role) {
                return Ok(false);
            }
            allowed(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                Operation::DeliveryOrderProgress,
                now,
            )
            .await
        }
        NotificationKind::TableCall => {
            allowed(
                pool,
                catalog,
                enforcement,
                est_id,
                role,
                Operation::TablesBillClose,
                now,
            )
            .await
        }
        NotificationKind::Test => {
            Ok(
                !offered_team_kinds(pool, catalog, enforcement, est_id, role, now)
                    .await?
                    .is_empty(),
            )
        }
        _ => Ok(false),
    }
}

/// Returns the active courier ID linked to `account_id` when Fleet offers are currently allowed.
pub async fn courier_for_push(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    account_id: &str,
    role: MemberRole,
    now: DateTime<Utc>,
) -> AppResult<Option<String>> {
    if role != MemberRole::Courier {
        return Ok(None);
    }
    if !allowed(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::FleetOfferAccept,
        now,
    )
    .await?
    {
        return Ok(None);
    }
    Ok(
        fleet_couriers::get_courier_by_account(pool, est_id, account_id)
            .await?
            .map(|row| row.id),
    )
}
