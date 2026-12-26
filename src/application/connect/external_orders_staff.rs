//! Staff dashboard actions on QR Connect external orders (`/dashboard/integrations/orders`).

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::application::commerce::{order_transitions, payments};
use crate::application::entitlements::{
    Denial, Enforcement, authorize_existing_with_catalog, authorize_with_catalog,
};
use crate::domain::billing::billing_now;
use crate::domain::commerce::order::{
    Order, OrderAction, OrderChannel, OrderEventContext, TransitionOrder,
};
use crate::domain::commerce::order_payment::{OfflineMethod, OrderPayment, PaymentOperation};
use crate::domain::commerce::state_machine::{Actor, OrderState};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::writes::{
    parse_cancel_reason, parse_refund_reason, parse_staff_reject_reason,
};
use crate::domain::delivery::storefront::DEFAULT_PREP_MINUTES;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{order_payments, orders};

#[allow(clippy::too_many_arguments)]
pub async fn transition_staff_order(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    actor_account_id: &str,
    order_id: &str,
    to: &str,
    expected_version: i64,
    reason_code: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<Order> {
    let order = external_order(pool, est_id, order_id).await?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::ConnectOrderProgress,
        order.business_date,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;

    let target: OrderState = to
        .trim()
        .parse()
        .map_err(|_| AppError::Conflict("commerce.order_state_conflict"))?;

    let action = match (order.state, target) {
        (OrderState::Placed, OrderState::Accepted) => OrderAction::Accept {
            promised_at: now + Duration::minutes(DEFAULT_PREP_MINUTES),
        },
        (OrderState::Placed, OrderState::Rejected) => {
            if !matches!(
                role,
                MemberRole::Owner | MemberRole::Manager | MemberRole::Cashier
            ) {
                return Err(AppError::Forbidden("error.permission_denied"));
            }
            let reason = parse_staff_reject_reason(reason_code.unwrap_or("other"))?;
            OrderAction::Reject { reason }
        }
        (OrderState::Accepted, OrderState::Preparing) => {
            if !matches!(role, MemberRole::Owner | MemberRole::Manager) {
                return Err(AppError::Forbidden("error.permission_denied"));
            }
            OrderAction::Prepare
        }
        (OrderState::Preparing, OrderState::Ready) => {
            if !matches!(role, MemberRole::Owner | MemberRole::Manager) {
                return Err(AppError::Forbidden("error.permission_denied"));
            }
            OrderAction::MarkReady
        }
        (OrderState::Accepted, OrderState::Ready) => OrderAction::MarkReady,
        (OrderState::Ready, OrderState::Completed) => OrderAction::Complete,
        (
            OrderState::Accepted | OrderState::Preparing | OrderState::Ready,
            OrderState::Cancelled,
        ) => {
            if !matches!(role, MemberRole::Owner | MemberRole::Manager) {
                return Err(AppError::Forbidden("error.permission_denied"));
            }
            let reason = parse_cancel_reason(reason_code.unwrap_or("other"))?;
            OrderAction::Cancel { reason }
        }
        _ => return Err(AppError::Conflict("commerce.order_state_conflict")),
    };

    order_transitions::transition_loaded(
        pool,
        &order,
        TransitionOrder {
            expected_state: order.state,
            expected_version,
            action,
            actor: member_to_actor(role),
            actor_account_id: Some(actor_account_id),
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id: None,
            },
        },
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn confirm_staff_payment(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    actor_account_id: &str,
    order_id: &str,
    payment_id: &str,
    method: &str,
    expected_version: i64,
    now: DateTime<Utc>,
) -> AppResult<OrderPayment> {
    let order = external_order(pool, est_id, order_id).await?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::ConnectOrderProgress,
        order.business_date,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;

    let collected = OfflineMethod::parse(method.trim())
        .ok_or(AppError::Validation("connect.error.invalid_payment_method"))?;
    let current = order_payments::get(pool, est_id, order_id, payment_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    payments::confirm(
        pool,
        PaymentOperation {
            establishment_id: est_id,
            order_id,
            payment_id: &current.id,
            expected_version,
            actor: member_to_actor(role),
            actor_account_id,
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id: None,
            },
        },
        collected,
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn refund_staff_payment(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    est_id: &str,
    role: MemberRole,
    actor_account_id: &str,
    order_id: &str,
    payment_id: &str,
    expected_version: i64,
    amount_centavos: i64,
    reason_code: &str,
    now: DateTime<Utc>,
) -> AppResult<OrderPayment> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        est_id,
        role,
        Operation::ConnectOrderRefund,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;

    external_order(pool, est_id, order_id).await?;
    let reason = parse_refund_reason(reason_code)?;
    let current = order_payments::get(pool, est_id, order_id, payment_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    payments::refund(
        pool,
        PaymentOperation {
            establishment_id: est_id,
            order_id,
            payment_id: &current.id,
            expected_version,
            actor: member_to_actor(role),
            actor_account_id,
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id: None,
            },
        },
        amount_centavos,
        reason,
        now,
    )
    .await
}

async fn external_order(pool: &SqlitePool, est_id: &str, order_id: &str) -> AppResult<Order> {
    orders::get(pool, est_id, order_id)
        .await?
        .filter(|order| order.channel == OrderChannel::External)
        .ok_or(AppError::NotFound("error.not_found"))
}

fn member_to_actor(role: MemberRole) -> Actor {
    match role {
        MemberRole::Owner => Actor::Owner,
        MemberRole::Manager => Actor::Manager,
        MemberRole::Cashier => Actor::Cashier,
        MemberRole::Waiter => Actor::Waiter,
        MemberRole::KitchenOperator => Actor::KitchenOperator,
        MemberRole::Courier => Actor::Courier,
    }
}
