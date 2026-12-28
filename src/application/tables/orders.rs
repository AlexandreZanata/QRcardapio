//! In-venue table orders (reusing Commerce Core snapshots, orders, offline payments, and
//! outbox events), waiter calls, bill splitting, and append-only item transfers.

use chrono::{Duration, Utc};
use sqlx::SqlitePool;

use super::TABLE_CATALOG_CHANNEL;
use crate::application::commerce::{order_creation, order_transitions, payments};
use crate::application::entitlements::{
    Denial, Enforcement, authorize_existing_with_catalog, authorize_with_catalog,
};
use crate::domain::billing::billing_now;
use crate::domain::commerce::checkout::REPRICED_CODE;
use crate::domain::commerce::order::{
    Fulfillment, LineError, NewOrder, Order, OrderAction, OrderChannel, OrderEventContext,
    OrderItemSelection, SelectionIssue, TransitionOrder, assess_lines, business_date,
    classify_selection_error,
};
use crate::domain::commerce::order_payment::{
    OfflineMethod, OfflinePaymentChoice, PaymentOperation, RefundReason,
};
use crate::domain::commerce::pricing::price_order;
use crate::domain::commerce::state_machine::{Actor, TableSessionState};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{ActorRole, MemberRole, Operation};
use crate::domain::tables::WaiterCallKind;
use crate::domain::tables::split::{
    SplitMode, split_by_tab, split_custom, split_equal, split_item,
};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    catalog_snapshots, delivery_orders, table_idempotency, table_sessions,
    table_tabs::{self, BillSplitRow, ItemTransferCommand},
};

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

pub struct PlaceTableOrder<'a> {
    pub establishment_id: &'a str,
    pub session_id: &'a str,
    pub tab_id: &'a str,
    pub actor_role: ActorRole,
    pub participant_id: Option<&'a str>,
    pub catalog_version: Option<i64>,
    pub items: Vec<OrderItemSelection>,
    pub item_notes: Vec<String>,
    pub note: &'a str,
    pub idempotency_key: Option<&'a str>,
    pub payment_method: OfflineMethod,
}

/// Publishes the canonical `"table"` catalog snapshot for server-priced ordering.
pub async fn publish_table_catalog(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    role: MemberRole,
) -> AppResult<catalog_snapshots::CatalogSnapshot> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesSettingsManage,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    catalog_snapshots::publish(
        pool,
        establishment_id,
        TABLE_CATALOG_CHANNEL,
        &Utc::now().to_rfc3339(),
    )
    .await
}

/// Places a server-priced table order (`channel = 'table'`, `fulfillment = 'in_venue'`)
/// inside one atomic `BEGIN IMMEDIATE` transaction with idempotency and pending offline payment.
pub async fn place_order(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    req: PlaceTableOrder<'_>,
) -> AppResult<Order> {
    let today = billing_now().date_naive();
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        req.establishment_id,
        req.actor_role,
        Operation::TablesOrderPlace,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;

    if req.items.is_empty() {
        return Err(AppError::Validation("error.tables_empty_order"));
    }
    let cleaned_notes: Vec<String> = req
        .item_notes
        .iter()
        .map(|n| {
            let normalized = n.replace('\t', " ");
            let trimmed = normalized.trim();
            if trimmed.chars().count() > 140 || trimmed.chars().any(char::is_control) {
                return Err(AppError::Validation("error.tables_invalid_note"));
            }
            Ok(trimmed.to_owned())
        })
        .collect::<AppResult<_>>()?;
    if !cleaned_notes.is_empty() && cleaned_notes.len() != req.items.len() {
        return Err(AppError::Validation("error.tables_invalid_note"));
    }

    let now = Utc::now();
    let bdate = business_date(now).ok_or(AppError::Validation("commerce.invalid_order_date"))?;
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;

    if let Some(key) = req.idempotency_key.filter(|k| !k.trim().is_empty())
        && let Some(existing_id) =
            table_tabs::check_idempotency(&mut tx, req.establishment_id, req.session_id, key)
                .await?
    {
        let existing = crate::infrastructure::database::queries::orders::get(
            &mut *tx,
            req.establishment_id,
            &existing_id,
        )
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
        let matches = table_idempotency::matches_existing_order(
            &mut tx,
            table_idempotency::OrderReplayCandidate {
                establishment_id: req.establishment_id,
                session_id: req.session_id,
                order_id: &existing.id,
                catalog_channel: &existing.catalog_channel,
                catalog_version: existing.catalog_version,
                tab_id: req.tab_id,
                order_note: req.note,
                items: &req.items,
                item_notes: &cleaned_notes,
            },
        )
        .await?;
        if !matches {
            return Err(AppError::Conflict("tables.error.idempotency_mismatch"));
        }
        tx.commit().await?;
        return Ok(existing);
    }

    let session_state: Option<String> = sqlx::query_scalar(
        "SELECT state FROM table_sessions WHERE establishment_id = ? AND id = ?",
    )
    .bind(req.establishment_id)
    .bind(req.session_id)
    .fetch_optional(&mut *tx)
    .await?;
    match session_state.as_deref() {
        Some("open" | "bill_requested") => {}
        Some(_) => return Err(AppError::Forbidden("error.tables_session_not_open")),
        None => return Err(AppError::NotFound("error.not_found")),
    }

    let tab_ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM table_tabs WHERE establishment_id = ? AND session_id = ? AND id = ?)",
    )
    .bind(req.establishment_id)
    .bind(req.session_id)
    .bind(req.tab_id)
    .fetch_one(&mut *tx)
    .await?;
    if !tab_ok {
        return Err(AppError::NotFound("error.not_found"));
    }

    let snapshot =
        catalog_snapshots::current_in(&mut tx, req.establishment_id, TABLE_CATALOG_CHANNEL)
            .await?
            .ok_or(AppError::Conflict(REPRICED_CODE))?;
    if let Some(expected_ver) = req.catalog_version
        && snapshot.version != expected_ver
    {
        return Err(AppError::Conflict(REPRICED_CODE));
    }
    let content = snapshot.decode()?;
    let priced_items: Vec<_> = assess_lines(&content, &req.items)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| match err {
            LineError::InvalidSelection => match classify_selection_error(&content, &req.items) {
                SelectionIssue::ProductUnavailable => AppError::Conflict(REPRICED_CODE),
                SelectionIssue::InvalidHalf => AppError::Validation("tables.error.invalid_half"),
                SelectionIssue::InvalidAddons => {
                    AppError::Validation("tables.error.invalid_addons")
                }
            },
            LineError::Price => AppError::Validation("commerce.invalid_order_price"),
        })?;
    let line_prices: Vec<_> = priced_items.iter().map(|l| l.price).collect();
    let totals = price_order(&line_prices, None, 0)
        .map_err(|_| AppError::Validation("commerce.invalid_order_price"))?;

    let command = NewOrder {
        channel: OrderChannel::Table,
        fulfillment: Fulfillment::InVenue,
        catalog_channel: TABLE_CATALOG_CHANNEL.to_owned(),
        catalog_version: snapshot.version,
        items: req.items,
        discount: None,
        delivery_fee_centavos: 0,
        acceptance_deadline_at: now + Duration::minutes(30),
        event_context: OrderEventContext::default(),
    };
    let order = order_creation::insert_priced_order(
        &mut tx,
        req.establishment_id,
        &command,
        now,
        bdate,
        &priced_items,
        totals,
    )
    .await?;
    for (position, item_note) in cleaned_notes.iter().enumerate() {
        if !item_note.is_empty() {
            delivery_orders::insert_item_note_in(
                &mut tx,
                req.establishment_id,
                &order.id,
                position,
                item_note,
            )
            .await?;
        }
    }
    table_tabs::link_order_in_tx(
        &mut tx,
        req.establishment_id,
        req.session_id,
        req.tab_id,
        &order.id,
        req.participant_id,
        req.note,
        now,
    )
    .await?;
    payments::create_pending_in(
        &mut tx,
        &order,
        OfflinePaymentChoice {
            method: req.payment_method,
            change_for_centavos: None,
        },
        now,
    )
    .await?;
    if let Some(key) = req.idempotency_key.filter(|k| !k.trim().is_empty()) {
        table_tabs::save_idempotency(
            &mut tx,
            req.establishment_id,
            req.session_id,
            key,
            &order.id,
            now,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(order)
}

#[allow(clippy::too_many_arguments)]
pub async fn progress_order(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    order_id: &str,
    role: MemberRole,
    account_id: &str,
    expected_version: i64,
    action: OrderAction,
) -> AppResult<Order> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let today = billing_now().date_naive();
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesOrderProgress,
        session.business_date,
        today,
    )
    .await?
    .map_err(Denial::into_error)?;
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM table_session_orders WHERE establishment_id = ? AND session_id = ? AND order_id = ?)",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(order_id)
    .fetch_one(pool)
    .await?;
    if !linked {
        return Err(AppError::NotFound("error.not_found"));
    }
    let order =
        crate::infrastructure::database::queries::orders::get(pool, establishment_id, order_id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
    order_transitions::transition(
        pool,
        establishment_id,
        order_id,
        TransitionOrder {
            expected_state: order.state,
            expected_version,
            actor: member_to_actor(role),
            actor_account_id: Some(account_id),
            action,
            event_context: OrderEventContext::default(),
        },
        Utc::now(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn confirm_payment(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    order_id: &str,
    payment_id: &str,
    expected_version: i64,
    method: OfflineMethod,
    role: MemberRole,
    account_id: &str,
) -> AppResult<()> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesOrderProgress,
        session.business_date,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    payments::confirm(
        pool,
        PaymentOperation {
            establishment_id,
            order_id,
            payment_id,
            expected_version,
            actor: member_to_actor(role),
            actor_account_id: account_id,
            event_context: OrderEventContext::default(),
        },
        method,
        Utc::now(),
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn refund_payment(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    order_id: &str,
    payment_id: &str,
    expected_version: i64,
    amount_centavos: i64,
    reason: RefundReason,
    role: MemberRole,
    account_id: &str,
) -> AppResult<()> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesOrderProgress,
        session.business_date,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    payments::refund(
        pool,
        PaymentOperation {
            establishment_id,
            order_id,
            payment_id,
            expected_version,
            actor: member_to_actor(role),
            actor_account_id: account_id,
            event_context: OrderEventContext::default(),
        },
        amount_centavos,
        reason,
        Utc::now(),
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn raise_waiter_call(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    tab_id: Option<&str>,
    participant_id: &str,
    kind: WaiterCallKind,
) -> AppResult<String> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        ActorRole::Consumer,
        Operation::TablesWaiterCall,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    let now = Utc::now();
    let mut tx = crate::infrastructure::database::begin_immediate(pool).await?;
    let call_id = table_tabs::insert_waiter_call_in(
        &mut tx,
        establishment_id,
        session_id,
        tab_id,
        Some(participant_id),
        kind.as_str(),
        now,
    )
    .await?;
    crate::application::notifications::feed::enqueue_table_call_in(
        &mut tx,
        establishment_id,
        session_id,
        &call_id,
        kind.as_str(),
        now,
    )
    .await;
    tx.commit().await?;
    if kind == WaiterCallKind::Bill {
        let session = table_sessions::get_session(pool, establishment_id, session_id)
            .await?
            .ok_or(AppError::NotFound("error.not_found"))?;
        if session.state == TableSessionState::Open {
            table_sessions::transition_session(
                pool,
                table_sessions::TransitionParams {
                    establishment_id,
                    session_id,
                    to_state: TableSessionState::BillRequested,
                    actor: Actor::Consumer,
                    actor_account_id: None,
                    reason: "",
                    bill_total_centavos: 0,
                    now,
                },
            )
            .await?;
        }
    }
    Ok(call_id)
}

pub async fn transfer_item(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    role: MemberRole,
    cmd: ItemTransferCommand<'_>,
) -> AppResult<i64> {
    let session = table_sessions::get_session(pool, cmd.establishment_id, cmd.from_session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        cmd.establishment_id,
        role,
        Operation::TablesItemTransfer,
        session.business_date,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    table_tabs::transfer_item(pool, cmd).await
}

#[allow(clippy::too_many_arguments)]
pub async fn create_bill_split(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    session_id: &str,
    role: MemberRole,
    account_id: &str,
    mode: SplitMode,
    parts_count: usize,
    custom_amounts: &[i64],
    item_total_centavos: Option<i64>,
) -> AppResult<BillSplitRow> {
    let session = table_sessions::get_session(pool, establishment_id, session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    authorize_existing_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        role,
        Operation::TablesBillClose,
        session.business_date,
        billing_now().date_naive(),
    )
    .await?
    .map_err(Denial::into_error)?;
    let balance = table_tabs::compute_session_balance(pool, establishment_id, session_id).await?;
    let (target_total, parts) = match mode {
        SplitMode::Equal => (
            balance.items_total_centavos,
            split_equal(balance.items_total_centavos, parts_count)
                .map_err(|e| AppError::Validation(e.i18n_key()))?,
        ),
        SplitMode::ByItem => {
            let item_total = item_total_centavos.unwrap_or(balance.items_total_centavos);
            (
                item_total,
                split_item(item_total, parts_count)
                    .map_err(|e| AppError::Validation(e.i18n_key()))?,
            )
        }
        SplitMode::ByTab => {
            let tab_totals: Vec<i64> = balance.tab_totals.values().copied().collect();
            (
                balance.items_total_centavos,
                split_by_tab(balance.items_total_centavos, &tab_totals)
                    .map_err(|e| AppError::Validation(e.i18n_key()))?,
            )
        }
        SplitMode::Custom => (
            balance.items_total_centavos,
            split_custom(balance.items_total_centavos, custom_amounts)
                .map_err(|e| AppError::Validation(e.i18n_key()))?,
        ),
    };
    table_tabs::record_bill_split(
        pool,
        establishment_id,
        session_id,
        mode,
        target_total,
        &parts,
        account_id,
    )
    .await
}
