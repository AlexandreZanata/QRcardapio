//! Registration of counter sales, reusing the Commerce Core order and payment.

use chrono::{Duration, Utc};
use sqlx::SqlitePool;

use super::COUNTER_CATALOG_CHANNEL;
use super::access::{authorize_op, ledger_actor_in, require_operator, resolve_manager_approval};
use super::sale_pricing::{PricedSale, price_sale};
use super::sale_records::{
    SaleLink, SaleRecord, append_registered_event_in, issue_receipt_in, link_in, settle_in,
};
use super::{sale_progress, sale_replay, stock};
use crate::application::commerce::{order_creation, payments};
use crate::application::entitlements::Enforcement;
use crate::domain::commerce::order::{
    Fulfillment, NewOrder, OrderChannel, OrderEventContext, OrderItemSelection, business_date,
};
use crate::domain::commerce::order_payment::{
    OfflineMethod, OfflinePaymentChoice, PaymentOperation,
};
use crate::domain::commerce::state_machine::CashSessionState;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::pos::pin::accept_offline_sold_at;
use crate::domain::pos::tenders::{TenderInput, resolve_tenders};
use crate::domain::pos::{DiscountInput, discount_requires_approval, normalize_idempotency_key};
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    catalog_snapshots, pos_discarded_sales, pos_offline_sales, pos_sessions, pos_settings,
};
use crate::infrastructure::events::dispatcher::notify_committed;
use crate::infrastructure::security::PasswordService;

pub struct SaleLineInput {
    pub selection: OrderItemSelection,
    pub discount: DiscountInput,
}

pub struct RegisterSaleInput<'a> {
    pub establishment_id: &'a str,
    pub establishment_name: &'a str,
    pub cash_session_id: &'a str,
    pub actor_account_id: &'a str,
    pub actor_role: MemberRole,
    pub locale: Locale,
    pub idempotency_key: &'a str,
    pub lines: Vec<SaleLineInput>,
    pub order_discount: DiscountInput,
    pub discount_reason: &'a str,
    pub approver_email: Option<&'a str>,
    pub approver_password: Option<&'a str>,
    pub tenders: Vec<TenderInput>,
    /// When true (operator switched by PIN), approvals always require e-mail and password.
    pub password_approval: bool,
    /// Optional browser-reported timestamp when this sale was made offline (informational only).
    pub offline_sold_at: Option<&'a str>,
    /// Completes the order at once, unless QR Kitchen drives it.
    pub complete_now: bool,
}

#[derive(Debug, Clone)]
pub struct RegisterSaleResult {
    pub order_id: String,
    pub order_number: i64,
    pub receipt_id: String,
    pub receipt_number: i64,
    pub total_centavos: i64,
    pub total_change_centavos: i64,
    pub low_stock_warning: bool,
    pub replayed: bool,
}

/// Registers a counter sale in one `BEGIN IMMEDIATE` transaction. The same idempotency key and
/// content return the first sale and write nothing; other content is a conflict.
pub async fn register_sale(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    passwords: &PasswordService,
    input: RegisterSaleInput<'_>,
) -> AppResult<RegisterSaleResult> {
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
    if input.lines.is_empty() {
        return Err(AppError::Validation("pos.error.empty_sale"));
    }
    let discount_reason = input.discount_reason.trim();
    if discount_reason.chars().count() > 160 {
        return Err(AppError::Validation("pos.error.invalid_discount"));
    }
    let request_hash = sale_replay::request_hash(&input)?;

    // Argon2id runs before the write lock, so an approval never blocks other sales.
    let approver = approve_discounts(pool, catalog, enforcement, passwords, &input).await?;
    let threshold_bps = pos_settings::get_or_default(pool, input.establishment_id)
        .await?
        .discount_approval_threshold_bps;
    let kitchen_drives =
        sale_progress::kitchen_drives_orders(pool, catalog, enforcement, input.establishment_id)
            .await?;

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if let Some(first) = sale_replay::find_in(
        &mut tx,
        input.establishment_id,
        idempotency_key,
        &request_hash,
    )
    .await?
    {
        return Ok(first);
    }
    if pos_discarded_sales::exists_by_idempotency_in(
        &mut tx,
        input.establishment_id,
        idempotency_key,
    )
    .await?
    {
        return Err(AppError::Conflict("pos.error.sale_discarded"));
    }

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let session = pos_sessions::get(&mut *tx, input.establishment_id, input.cash_session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    if session.state != CashSessionState::Open.as_str() {
        return Err(AppError::Conflict("pos.error.session_not_open"));
    }
    let operator =
        require_operator(&mut *tx, input.establishment_id, input.actor_account_id).await?;

    let (snapshot, content) = catalog_snapshots::ensure_current_in(
        &mut tx,
        input.establishment_id,
        COUNTER_CATALOG_CHANNEL,
        &now_str,
    )
    .await?;
    let selections: Vec<_> = input
        .lines
        .iter()
        .map(|line| line.selection.clone())
        .collect();
    let priced = price_sale(&content, &selections, &input.lines, input.order_discount)?;
    let discount_approved_by = required_approval(&priced, threshold_bps, approver)?;
    let plan = resolve_tenders(priced.totals.total_centavos, &input.tenders)
        .map_err(AppError::Validation)?;

    let order = order_creation::insert_priced_order(
        &mut tx,
        input.establishment_id,
        &NewOrder {
            channel: OrderChannel::Counter,
            fulfillment: Fulfillment::InVenue,
            catalog_channel: COUNTER_CATALOG_CHANNEL.to_owned(),
            catalog_version: snapshot.version,
            items: selections,
            discount: priced.discount(),
            delivery_fee_centavos: 0,
            acceptance_deadline_at: now + Duration::minutes(30),
            event_context: OrderEventContext::default(),
        },
        now,
        business_date(now).ok_or(AppError::Validation("commerce.invalid_order_date"))?,
        &priced.items,
        priced.totals,
    )
    .await?;
    let sale = SaleRecord {
        order: &order,
        priced: &priced,
        plan: &plan,
        operator: &operator,
        cash_session_id: &session.id,
        establishment_name: input.establishment_name,
        locale: input.locale,
        now: &now_str,
    };
    let items = link_in(
        &mut tx,
        &sale,
        SaleLink {
            idempotency_key,
            request_hash: &request_hash,
            discount_reason,
            discount_approved_by: discount_approved_by.as_deref(),
        },
    )
    .await?;
    if let Some(sold_at) = accept_offline_sold_at(input.offline_sold_at, now) {
        pos_offline_sales::insert_in(
            &mut tx,
            &order.id,
            input.establishment_id,
            &operator.id,
            &sold_at,
            &now_str,
        )
        .await?;
    }

    // One Commerce Core payment per order. Its method is the largest tender (ADR-016).
    let only_cash = plan.legs.len() == 1 && plan.primary_offline_method == OfflineMethod::Cash;
    let pending = payments::create_pending_in(
        &mut tx,
        &order,
        OfflinePaymentChoice {
            method: plan.primary_offline_method,
            change_for_centavos: (only_cash && plan.total_change_centavos > 0)
                .then_some(plan.cash_gross_centavos),
        },
        now,
    )
    .await?;
    let ledger_actor =
        ledger_actor_in(&mut tx, input.establishment_id, input.actor_account_id).await?;
    let payment = payments::confirm_in(
        &mut tx,
        PaymentOperation {
            establishment_id: input.establishment_id,
            order_id: &order.id,
            payment_id: &pending.id,
            expected_version: pending.version,
            actor: ledger_actor,
            actor_account_id: input.actor_account_id,
            event_context: OrderEventContext::default(),
        },
        plan.primary_offline_method,
        now,
    )
    .await?;
    settle_in(&mut tx, &sale, &payment.id).await?;

    let mut sold_map: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for (item, snap) in items.iter().zip(&priced.items) {
        let q = item.quantity;
        if let Some(half) = &snap.half {
            let first_units = q - q / 2;
            let second_units = q / 2;
            if first_units > 0 {
                *sold_map.entry(item.product_id.clone()).or_insert(0) += first_units;
            }
            if second_units > 0 {
                *sold_map.entry(half.second_product.id.clone()).or_insert(0) += second_units;
            }
        } else if q > 0 {
            *sold_map.entry(item.product_id.clone()).or_insert(0) += q;
        }
    }
    let sold: Vec<_> = sold_map.into_iter().collect();
    let low_stock_warning = stock::apply_sale_in(
        &mut tx,
        input.establishment_id,
        &order.id,
        &sold,
        input.actor_account_id,
        &now_str,
    )
    .await?;
    let (receipt_id, receipt_number) = issue_receipt_in(&mut tx, &sale, &items).await?;
    append_registered_event_in(&mut tx, &sale).await?;
    sale_progress::start_in(
        &mut tx,
        &order,
        input.actor_account_id,
        input.complete_now && !kitchen_drives,
        now,
    )
    .await?;

    tx.commit().await?;
    notify_committed();
    Ok(RegisterSaleResult {
        receipt_id,
        receipt_number,
        order_number: order.order_number,
        total_centavos: order.total_centavos,
        total_change_centavos: plan.total_change_centavos,
        low_stock_warning,
        replayed: false,
        order_id: order.id,
    })
}

/// The member who may approve discounts on this sale: the operator when the role allows it,
/// or the owner or manager who typed a password. `None` when nobody did.
async fn approve_discounts(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    passwords: &PasswordService,
    input: &RegisterSaleInput<'_>,
) -> AppResult<Option<String>> {
    if !input.password_approval && Operation::PosDiscountApprove.permits(input.actor_role) {
        return Ok(Some(input.actor_account_id.to_owned()));
    }
    if input
        .approver_email
        .is_none_or(|email| email.trim().is_empty())
    {
        return Ok(None);
    }
    let approval_role = if input.password_approval {
        MemberRole::Cashier
    } else {
        input.actor_role
    };
    resolve_manager_approval(
        pool,
        catalog,
        enforcement,
        passwords,
        input.establishment_id,
        input.actor_account_id,
        approval_role,
        input.approver_email,
        input.approver_password,
        "pos.error.discount_approval_required",
    )
    .await
    .map(Some)
}

/// Approver to record on the sale, or a denial when the discount needs one.
fn required_approval(
    priced: &PricedSale<'_>,
    threshold_bps: i64,
    approver: Option<String>,
) -> AppResult<Option<String>> {
    if !discount_requires_approval(
        priced.totals.items_subtotal_centavos,
        priced.totals.discount_centavos,
        threshold_bps,
    ) {
        return Ok(None);
    }
    approver
        .map(Some)
        .ok_or(AppError::Forbidden("pos.error.discount_approval_required"))
}
