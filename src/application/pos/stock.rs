//! Basic stock item creation, manual movements, and sale/reversal application.

use chrono::Utc;
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use super::access::authorize_op;
use super::setup::map_unique_conflict;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::amounts::MAX_STOCK_UNITS;
use crate::domain::pos::{StockMovementKind, normalize_idempotency_key, normalize_label};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::pos_stock;

pub struct CreateStockItemInput<'a> {
    pub establishment_id: &'a str,
    pub actor_role: MemberRole,
    pub actor_account_id: &'a str,
    pub product_id: Option<&'a str>,
    pub name: &'a str,
    pub unit: &'a str,
    pub low_stock_threshold: i64,
    pub initial_units: i64,
}

pub async fn create_item(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: CreateStockItemInput<'_>,
) -> AppResult<String> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosStockAdjust,
    )
    .await?;
    let name = normalize_label(input.name, 80, "pos.error.invalid_stock_name")
        .map_err(AppError::Validation)?;
    let unit = normalize_label(input.unit, 16, "pos.error.invalid_stock_unit")
        .map_err(AppError::Validation)?;
    let units = 0..=MAX_STOCK_UNITS;
    if !units.contains(&input.low_stock_threshold) || !units.contains(&input.initial_units) {
        return Err(AppError::Validation("pos.error.invalid_stock_quantity"));
    }

    let now = Utc::now().to_rfc3339();
    let id = Uuid::now_v7().to_string();
    let product_id = input.product_id.map(str::trim).filter(|s| !s.is_empty());

    let mut tx = begin_immediate(pool).await?;
    if let Some(pid) = product_id
        && !pos_stock::product_belongs_in(&mut tx, input.establishment_id, pid).await?
    {
        return Err(AppError::NotFound("error.not_found"));
    }
    pos_stock::insert_item_in(
        &mut tx,
        &id,
        input.establishment_id,
        product_id,
        &name,
        &unit,
        input.low_stock_threshold,
        &now,
    )
    .await
    .map_err(|err| map_unique_conflict(err, "pos.error.stock_item_exists"))?;

    if input.initial_units > 0 {
        pos_stock::apply_movement_in(
            &mut tx,
            &Uuid::now_v7().to_string(),
            input.establishment_id,
            &id,
            StockMovementKind::Entry.as_str(),
            input.initial_units,
            "initial",
            None,
            input.actor_account_id,
            None,
            &now,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub struct RecordStockMovementInput<'a> {
    pub establishment_id: &'a str,
    pub actor_role: MemberRole,
    pub actor_account_id: &'a str,
    pub stock_item_id: &'a str,
    /// Key of the rendered form, so sending it twice moves the stock once.
    pub idempotency_key: &'a str,
    pub kind: StockMovementKind,
    pub quantity: i64,
    pub reason: &'a str,
}

/// Records an entry, adjustment or loss and returns the balance and whether it is low. A form
/// sent again returns the current balance and changes nothing.
pub async fn record_movement(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: RecordStockMovementInput<'_>,
) -> AppResult<(i64, bool)> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosStockAdjust,
    )
    .await?;
    let delta = match (input.kind, input.quantity) {
        (StockMovementKind::Entry, units @ 1..=MAX_STOCK_UNITS) => units,
        (StockMovementKind::Loss, units @ 1..=MAX_STOCK_UNITS) => -units,
        (StockMovementKind::Adjustment, units)
            if units != 0 && (-MAX_STOCK_UNITS..=MAX_STOCK_UNITS).contains(&units) =>
        {
            units
        }
        _ => return Err(AppError::Validation("pos.error.invalid_stock_quantity")),
    };
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key).map_err(AppError::Validation)?;
    let reason = normalize_label(input.reason, 160, "pos.error.reason_required")
        .map_err(AppError::Validation)?;
    let now = Utc::now().to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let item = pos_stock::get_item(&mut *tx, input.establishment_id, input.stock_item_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if let Some(first) =
        pos_stock::find_by_idempotency_in(&mut tx, input.establishment_id, idempotency_key).await?
    {
        if first.stock_item_id != item.id
            || first.kind != input.kind.as_str()
            || first.delta_units != delta
        {
            return Err(AppError::Conflict("pos.error.idempotency_mismatch"));
        }
        return Ok((
            item.balance_units,
            item.balance_units <= item.low_stock_threshold,
        ));
    }
    let (balance, threshold) = pos_stock::apply_movement_in(
        &mut tx,
        &Uuid::now_v7().to_string(),
        input.establishment_id,
        input.stock_item_id,
        input.kind.as_str(),
        delta,
        &reason,
        None,
        input.actor_account_id,
        Some(idempotency_key),
        &now,
    )
    .await?;
    tx.commit().await?;
    Ok((balance, balance <= threshold))
}

/// Applies `sale` stock movements inside the counter sale transaction.
/// Returns `true` if any linked stock item reached or fell below its low-stock threshold.
pub(super) async fn apply_sale_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    product_quantities: &[(String, i64)],
    actor_account_id: &str,
    now: &str,
) -> AppResult<bool> {
    let mut low_stock_warning = false;
    for (product_id, qty) in product_quantities {
        if *qty <= 0 {
            continue;
        }
        let Some(item) = pos_stock::find_by_product_in(tx, establishment_id, product_id).await?
        else {
            continue;
        };
        let (balance, threshold) = pos_stock::apply_movement_in(
            tx,
            &Uuid::now_v7().to_string(),
            establishment_id,
            &item.id,
            StockMovementKind::Sale.as_str(),
            -*qty,
            "counter_sale",
            Some(order_id),
            actor_account_id,
            None,
            now,
        )
        .await?;
        if balance <= threshold {
            low_stock_warning = true;
        }
    }
    Ok(low_stock_warning)
}

/// Reverses `sale` stock movements once when a counter sale is cancelled.
pub(super) async fn reverse_sale_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    actor_account_id: &str,
    now: &str,
) -> AppResult<()> {
    if pos_stock::has_sale_reversal_in(tx, establishment_id, order_id).await? {
        return Ok(());
    }
    let movements =
        pos_stock::list_sale_movements_for_order_in(tx, establishment_id, order_id).await?;
    for (stock_item_id, delta_units) in movements {
        let reversal = delta_units.checked_neg().filter(|&v| v != 0);
        let Some(reversal_delta) = reversal else {
            continue;
        };
        pos_stock::apply_movement_in(
            tx,
            &Uuid::now_v7().to_string(),
            establishment_id,
            &stock_item_id,
            StockMovementKind::SaleReversal.as_str(),
            reversal_delta,
            "sale_cancelled",
            Some(order_id),
            actor_account_id,
            None,
            now,
        )
        .await?;
    }
    Ok(())
}
