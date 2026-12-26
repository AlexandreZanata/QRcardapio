//! External order placement and transitions for QR Connect `/api/v1/orders*`.
//! Reuses Commerce Core catalog snapshots, pricing, numbering, order state machine, and payments.

use axum::http::StatusCode;
use chrono::Duration;
use serde_json::{Map, Value, json};
use sqlx::{Acquire, SqlitePool};
use uuid::Uuid;

pub use super::external_order_pricing::{
    CreateExternalOrderRequest, ExternalOrderLineInput, ExternalOrderOptionInput,
    ExternalPaymentInput, TransitionExternalOrderRequest,
};
use super::external_order_pricing::{parse_integration_action, repriced_extra, validate_lines};
use super::idempotency::{
    IdempotentOutcome, WriteContext, check_in, problem_outcome, save_if_final_in,
};
use crate::application::commerce::{order_creation, order_transitions, payments};
use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commerce::checkout::REPRICED_CODE;
use crate::domain::commerce::order::{
    LineError, NewOrder, OrderChannel, OrderEventContext, TransitionOrder, assess_lines,
    business_date,
};
use crate::domain::commerce::order_payment::{OfflineMethod, OfflinePaymentChoice};
use crate::domain::commerce::pricing::{MAX_ORDER_TOTAL_CENTAVOS, price_order};
use crate::domain::commerce::state_machine::Actor;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::writes::{
    EXTERNAL_CATALOG_CHANNEL, parse_external_fulfillment, validate_external_label,
    validate_external_note, validate_external_reference,
};
use crate::domain::entitlements::{ActorRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    business_hours, catalog_snapshots, connect_commerce_reads, connect_external_orders,
    delivery_orders, orders,
};
use crate::infrastructure::events::dispatcher::notify_committed;

pub async fn place_external_order(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    ctx: &WriteContext<'_>,
    req: CreateExternalOrderRequest,
) -> AppResult<IdempotentOutcome> {
    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        ctx.establishment_id,
        ActorRole::IntegrationCredential,
        Operation::ConnectOrderPlace,
        billing_date(ctx.now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let mut sp = tx.begin().await?;
    let outcome = match place_in_savepoint(&mut sp, ctx, req).await {
        Ok(outcome) => {
            if outcome.status.is_success() {
                sp.commit().await?;
            } else {
                sp.rollback().await?;
            }
            outcome
        }
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => {
            sp.rollback().await?;
            problem_outcome(ctx, err.status_code(), err.i18n_key(), None)
        }
        Err(err) => {
            sp.rollback().await?;
            return Err(err);
        }
    };
    let created = outcome.status == StatusCode::CREATED;
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    if created {
        notify_committed();
    }
    Ok(outcome)
}

async fn place_in_savepoint(
    sp: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    ctx: &WriteContext<'_>,
    req: CreateExternalOrderRequest,
) -> AppResult<IdempotentOutcome> {
    let external_reference = validate_external_reference(&req.external_reference)?;
    let fulfillment = parse_external_fulfillment(&req.fulfillment)?;
    let label = validate_external_label(req.label.as_deref())?;
    let note = validate_external_note(req.note.as_deref())?;
    let items = validate_lines(&req.lines)?;
    if !(0..=MAX_ORDER_TOTAL_CENTAVOS).contains(&req.expected_total_centavos) {
        return Err(AppError::Validation("commerce.invalid_order_price"));
    }
    let method = OfflineMethod::parse(req.payment.method.trim())
        .ok_or(AppError::Validation("connect.error.invalid_payment_method"))?;
    let payment_choice = OfflinePaymentChoice {
        method,
        change_for_centavos: req.payment.change_for_centavos,
    };

    if let Some(existing_id) =
        connect_external_orders::find_by_reference_in(sp, ctx.establishment_id, &external_reference)
            .await?
    {
        let mut extra = Map::new();
        extra.insert("existing_order_id".into(), Value::String(existing_id));
        return Ok(problem_outcome(
            ctx,
            StatusCode::CONFLICT,
            "connect.error.duplicate_external_reference",
            Some(extra),
        ));
    }

    let now_str = ctx.now.to_rfc3339();
    let bdate =
        business_date(ctx.now).ok_or(AppError::Validation("commerce.invalid_order_date"))?;
    let schedule = business_hours::load_in(&mut *sp, ctx.establishment_id).await?;
    let (snapshot, content) = catalog_snapshots::ensure_current_in(
        sp,
        ctx.establishment_id,
        EXTERNAL_CATALOG_CHANNEL,
        &now_str,
    )
    .await?;

    let mut line_views = Vec::with_capacity(items.len());
    let mut priced_items = Vec::with_capacity(items.len());
    for line in assess_lines(&content, &items) {
        match line {
            Ok(item) => {
                line_views.push(json!({
                    "available": true,
                    "unit_price_centavos": item.price.unit_price_centavos,
                    "line_total_centavos": item.price.line_total_centavos,
                }));
                priced_items.push(item);
            }
            Err(LineError::InvalidSelection) => {
                line_views.push(json!({
                    "available": false,
                    "unit_price_centavos": Value::Null,
                    "line_total_centavos": Value::Null,
                }));
            }
            Err(LineError::Price) => {
                return Err(AppError::Validation("commerce.invalid_order_price"));
            }
        }
    }

    let totals = if priced_items.len() == items.len() {
        let prices: Vec<_> = priced_items.iter().map(|i| i.price).collect();
        Some(
            price_order(&prices, None, 0)
                .map_err(|_| AppError::Validation("commerce.invalid_order_price"))?,
        )
    } else {
        None
    };

    let Some(totals) = totals.filter(|t| t.total_centavos == req.expected_total_centavos) else {
        return Ok(problem_outcome(
            ctx,
            StatusCode::CONFLICT,
            REPRICED_CODE,
            Some(repriced_extra(snapshot.version, line_views, totals)),
        ));
    };

    let acceptance_deadline_at = ctx
        .now
        .checked_add_signed(Duration::minutes(schedule.settings.acceptance_minutes))
        .ok_or(AppError::Validation("commerce.invalid_acceptance_deadline"))?;
    let order = order_creation::insert_priced_order(
        sp,
        ctx.establishment_id,
        &NewOrder {
            channel: OrderChannel::External,
            fulfillment,
            catalog_channel: EXTERNAL_CATALOG_CHANNEL.to_owned(),
            catalog_version: snapshot.version,
            items,
            discount: None,
            delivery_fee_centavos: 0,
            acceptance_deadline_at,
            event_context: OrderEventContext {
                correlation_id: Some(Uuid::now_v7()),
                causation_id: None,
            },
        },
        ctx.now,
        bdate,
        &priced_items,
        totals,
    )
    .await?;

    // Never emit `external_reference`, `label`, `note`, or line notes into events or logs.
    for (position, line) in req.lines.iter().enumerate() {
        if let Some(item_note) = line
            .note
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            delivery_orders::insert_item_note_in(
                sp,
                ctx.establishment_id,
                &order.id,
                position,
                item_note,
            )
            .await?;
        }
    }
    connect_external_orders::insert_in(
        sp,
        &connect_external_orders::NewExternalOrder {
            order_id: &order.id,
            establishment_id: ctx.establishment_id,
            credential_id: ctx.credential_id,
            external_reference: &external_reference,
            label: &label,
            note: &note,
            created_at: &now_str,
        },
    )
    .await?;

    let payment = payments::create_pending_in(sp, &order, payment_choice, ctx.now).await?;
    let detail = connect_commerce_reads::order_detail_in(sp, ctx.establishment_id, &order.id)
        .await?
        .ok_or_else(|| AppError::Internal("inserted external order missing".into()))?;
    let mut body = serde_json::to_value(detail)
        .map_err(|e| AppError::Internal(format!("serialize external order: {e}")))?;
    if let Value::Object(map) = &mut body {
        map.insert("external_reference".into(), json!(external_reference));
        map.insert("label".into(), json!(label));
        map.insert("note".into(), json!(note));
        map.insert(
            "payment".into(),
            json!({
                "id": payment.id,
                "method": payment.method.as_str(),
                "state": payment.state.as_str(),
                "amount_centavos": payment.amount_centavos,
                "change_for_centavos": payment.change_for_centavos,
            }),
        );
    }
    Ok(IdempotentOutcome::json(
        StatusCode::CREATED,
        body.to_string(),
    ))
}

pub async fn transition_external_order(
    pool: &SqlitePool,
    ctx: &WriteContext<'_>,
    order_id: &str,
    req: TransitionExternalOrderRequest,
) -> AppResult<IdempotentOutcome> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }

    let order = orders::get(&mut *tx, ctx.establishment_id, order_id)
        .await?
        .filter(|o| o.channel == OrderChannel::External)
        .ok_or(AppError::NotFound("error.not_found"))?;

    let action = parse_integration_action(&req, ctx.now);
    let outcome = match action {
        Ok(action) => {
            let mut sp = tx.begin().await?;
            match order_transitions::transition_in(
                &mut sp,
                ctx.establishment_id,
                &order.id,
                TransitionOrder {
                    expected_state: order.state,
                    expected_version: req.expected_version,
                    action,
                    actor: Actor::Integration,
                    actor_account_id: None,
                    event_context: OrderEventContext {
                        correlation_id: Some(Uuid::now_v7()),
                        causation_id: None,
                    },
                },
                ctx.now,
            )
            .await
            {
                Ok(changed) => {
                    let detail = connect_commerce_reads::order_detail_in(
                        &mut sp,
                        ctx.establishment_id,
                        &changed.id,
                    )
                    .await?
                    .ok_or_else(|| AppError::Internal("updated external order missing".into()))?;
                    sp.commit().await?;
                    IdempotentOutcome::json(
                        StatusCode::OK,
                        serde_json::to_string(&detail).map_err(|e| {
                            AppError::Internal(format!("serialize order detail: {e}"))
                        })?,
                    )
                }
                Err(err @ (AppError::Conflict(_) | AppError::Validation(_))) => {
                    sp.rollback().await?;
                    problem_outcome(ctx, err.status_code(), err.i18n_key(), None)
                }
                Err(err) => {
                    sp.rollback().await?;
                    return Err(err);
                }
            }
        }
        Err(err @ (AppError::Validation(_) | AppError::Conflict(_))) => {
            problem_outcome(ctx, err.status_code(), err.i18n_key(), None)
        }
        Err(err) => return Err(err),
    };

    let transitioned = outcome.status.is_success();
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    if transitioned {
        notify_committed();
    }
    Ok(outcome)
}
