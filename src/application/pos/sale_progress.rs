//! Counter path of the shared order machine: `placed -> accepted -> ready -> completed`.

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::access::{authorize_op, member_to_actor};
use crate::application::commerce::order_transitions;
use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::domain::billing::billing_now;
use crate::domain::commerce::order::{Order, OrderAction, OrderEventContext, TransitionOrder};
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::{Capability, MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{kitchen_stations, orders, pos_sales};
use crate::infrastructure::events::dispatcher::notify_committed;

/// Moves a counter order one step along the counter path.
#[allow(clippy::too_many_arguments)]
pub async fn advance_sale(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    order_id: &str,
    expected_version: i64,
    actor_account_id: &str,
    actor_role: MemberRole,
) -> AppResult<OrderState> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        actor_role,
        Operation::PosCashRegisterClose,
    )
    .await?;
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let now = Utc::now();
    pos_sales::get_by_order(&mut *tx, establishment_id, order_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let order = orders::get(&mut *tx, establishment_id, order_id)
        .await?
        .filter(|order| order.version == expected_version)
        .ok_or(AppError::Conflict("commerce.order_state_conflict"))?;
    let changed = step_in(&mut tx, &order, actor_account_id, actor_role, now).await?;
    tx.commit().await?;
    notify_committed();
    Ok(changed.state)
}

/// Accepts a sale just registered in `tx`. With `complete`, also hands it over.
pub(super) async fn start_in(
    tx: &mut Transaction<'_, Sqlite>,
    order: &Order,
    actor_account_id: &str,
    actor_role: MemberRole,
    complete: bool,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let mut current = step_in(tx, order, actor_account_id, actor_role, now).await?;
    while complete && current.state != OrderState::Completed {
        current = step_in(tx, &current, actor_account_id, actor_role, now).await?;
    }
    Ok(())
}

async fn step_in(
    tx: &mut Transaction<'_, Sqlite>,
    order: &Order,
    actor_account_id: &str,
    actor_role: MemberRole,
    now: DateTime<Utc>,
) -> AppResult<Order> {
    let action = match order.state {
        OrderState::Placed => OrderAction::Accept { promised_at: now },
        OrderState::Accepted => OrderAction::MarkReady,
        OrderState::Ready => OrderAction::Complete,
        _ => return Err(AppError::Conflict("commerce.order_state_conflict")),
    };
    order_transitions::transition_in(
        tx,
        &order.establishment_id,
        &order.id,
        TransitionOrder {
            expected_state: order.state,
            expected_version: order.version,
            action,
            actor: member_to_actor(actor_role),
            actor_account_id: Some(actor_account_id),
            event_context: OrderEventContext::default(),
        },
        now,
    )
    .await
}

/// With QR Kitchen active, its tickets drive the order through `preparing` and `ready`.
pub(super) async fn kitchen_drives_orders(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
) -> AppResult<bool> {
    if catalog
        .capability_lifecycle(Capability::KitchenTicketCreate)
        .grants()
        == GrantPolicy::Never
    {
        return Ok(false);
    }
    let decision = resolve_capability_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        Capability::KitchenTicketCreate,
        billing_now().date_naive(),
    )
    .await?;
    Ok(decision.is_allowed()
        && kitchen_stations::has_active_station(pool, establishment_id).await?)
}
