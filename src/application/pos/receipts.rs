//! Non-fiscal receipt snapshots and their monotonic reprint counter.

use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use super::access::authorize_op;
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::{ReceiptKind, non_fiscal_label};
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::pos_receipts;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptLineSnapshot {
    pub name: String,
    /// Names of the add-ons, separated by commas.
    pub addons: String,
    pub quantity: i64,
    pub unit_price_centavos: i64,
    pub gross_line_centavos: i64,
    pub discount_centavos: i64,
    pub net_line_centavos: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptTenderSnapshot {
    pub method: String,
    pub amount_centavos: i64,
    pub tendered_centavos: i64,
    pub change_centavos: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptSnapshot {
    pub establishment_name: String,
    pub order_id: String,
    pub order_number: i64,
    pub cash_session_id: String,
    pub operator_code: String,
    pub receipt_number: i64,
    pub kind: String,
    pub non_fiscal_label: String,
    pub issued_at: String,
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub total_centavos: i64,
    pub total_change_centavos: i64,
    pub lines: Vec<ReceiptLineSnapshot>,
    pub tenders: Vec<ReceiptTenderSnapshot>,
}

pub(super) async fn issue_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    kind: ReceiptKind,
    locale: Locale,
    snapshot: &mut ReceiptSnapshot,
    issued_at: &str,
) -> AppResult<(String, i64)> {
    let number = pos_receipts::next_receipt_number_in(tx, establishment_id).await?;
    let id = Uuid::now_v7().to_string();
    let label = non_fiscal_label(locale);
    snapshot.receipt_number = number;
    snapshot.kind = kind.as_str().to_owned();
    snapshot.non_fiscal_label = label.to_owned();
    snapshot.issued_at = issued_at.to_owned();
    let payload = serde_json::to_string(snapshot)
        .map_err(|e| AppError::Internal(format!("receipt snapshot serialize failed: {e}")))?;
    pos_receipts::insert_in(
        tx,
        &id,
        establishment_id,
        order_id,
        number,
        kind.as_str(),
        locale.code(),
        label,
        &payload,
        issued_at,
    )
    .await?;
    Ok((id, number))
}

pub async fn reprint(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    actor_role: MemberRole,
    receipt_id: &str,
) -> AppResult<i64> {
    authorize_op(
        pool,
        catalog,
        enforcement,
        establishment_id,
        actor_role,
        Operation::PosCashRegisterClose,
    )
    .await?;
    pos_receipts::increment_reprint(pool, establishment_id, receipt_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))
}
