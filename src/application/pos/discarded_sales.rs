//! Recording explicitly discarded offline counter sales.

use chrono::Utc;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::access::authorize_op;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::amounts::check_amount;
use crate::domain::pos::normalize_idempotency_key;
use crate::domain::pos::pin::{DiscardReason, accept_offline_sold_at};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    pos_discarded_sales::{self, NewDiscardedSale},
    pos_operators, pos_sales, pos_sessions,
};

pub struct DiscardSaleInput<'a> {
    pub establishment_id: &'a str,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub idempotency_key: &'a str,
    pub operator_id: &'a str,
    pub cash_session_id: &'a str,
    pub total_centavos: i64,
    pub reason: &'a str,
    pub sold_at: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub enum DiscardOutcome {
    Discarded,
    AlreadyRegistered {
        receipt_id: String,
        receipt_number: i64,
        order_number: i64,
        total_centavos: i64,
    },
}

/// Records an offline sale discard idempotently.
/// - If the key already registered a sale, returns that receipt and writes nothing.
/// - If the key was already discarded, returns `Discarded` without writing a second row.
/// - A cashier may discard only their own sales; owners and managers may discard any.
pub async fn discard_sale(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    input: DiscardSaleInput<'_>,
) -> AppResult<DiscardOutcome> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        input.establishment_id,
        input.actor_role,
        Operation::PosSaleRegister,
    )
    .await?;
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key).map_err(AppError::Validation)?;
    let reason = DiscardReason::parse(input.reason)
        .ok_or(AppError::Validation("pos.error.invalid_discard_reason"))?;
    check_amount(input.total_centavos).map_err(AppError::Validation)?;

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let accepted_sold_at = accept_offline_sold_at(input.sold_at, now);

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if let Some((order_id, _)) =
        pos_sales::find_by_idempotency_in(&mut tx, input.establishment_id, idempotency_key).await?
    {
        let sale = pos_sales::get_by_order(&mut *tx, input.establishment_id, &order_id)
            .await?
            .ok_or_else(|| AppError::Internal("registered sale missing on discard".into()))?;
        let (Some(receipt_id), Some(receipt_number)) =
            (sale.sale_receipt_id, sale.sale_receipt_number)
        else {
            return Err(AppError::Internal("registered sale missing receipt".into()));
        };
        return Ok(DiscardOutcome::AlreadyRegistered {
            receipt_id,
            receipt_number,
            order_number: sale.order_number,
            total_centavos: sale.total_centavos,
        });
    }

    if pos_discarded_sales::find_by_idempotency_in(&mut tx, input.establishment_id, idempotency_key)
        .await?
        .is_some()
    {
        return Ok(DiscardOutcome::Discarded);
    }

    let operator = pos_operators::get_by_id(&mut *tx, input.establishment_id, input.operator_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    pos_sessions::get(&mut *tx, input.establishment_id, input.cash_session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;

    let is_manager = matches!(input.actor_role, MemberRole::Owner | MemberRole::Manager);
    if !is_manager && operator.account_id != input.actor_account_id {
        return Err(AppError::Forbidden("pos.error.discard_other_operator"));
    }

    pos_discarded_sales::insert_in(
        &mut tx,
        NewDiscardedSale {
            id: &Uuid::now_v7().to_string(),
            establishment_id: input.establishment_id,
            idempotency_key,
            operator_id: &operator.id,
            cash_session_id: input.cash_session_id,
            total_centavos: input.total_centavos,
            reason: reason.as_str(),
            sold_at: accepted_sold_at.as_deref(),
            discarded_by_account_id: input.actor_account_id,
            discarded_at: &now_str,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(DiscardOutcome::Discarded)
}
