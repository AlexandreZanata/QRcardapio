//! Line validation, repricing payloads, and action parsing for QR Connect external orders.

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::domain::commerce::order::{
    OrderAction, OrderAddonSelection, OrderHalfSelection, OrderItemSelection,
};
use crate::domain::commerce::pricing::{MAX_LINE_QUANTITY, OrderTotal};
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::connect::writes::{
    MAX_EXTERNAL_ORDER_LINES, deserialize_object_only, deserialize_object_vec, parse_cancel_reason,
    reject_null,
};
use crate::domain::delivery::storefront::DEFAULT_PREP_MINUTES;
use crate::error::{AppError, AppResult};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalOrderOptionInput {
    pub option_id: String,
    pub quantity: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalOrderHalfInput {
    pub product_id: String,
    #[serde(default)]
    pub variation_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalOrderLineInput {
    pub product_id: String,
    #[serde(default)]
    pub variation_id: Option<String>,
    pub quantity: i64,
    #[serde(default, deserialize_with = "deserialize_object_vec")]
    pub options: Vec<ExternalOrderOptionInput>,
    #[serde(default, deserialize_with = "reject_null")]
    pub note: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub half: Option<ExternalOrderHalfInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalPaymentInput {
    pub method: String,
    #[serde(default)]
    pub change_for_centavos: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateExternalOrderRequest {
    pub external_reference: String,
    pub fulfillment: String,
    #[serde(deserialize_with = "deserialize_object_vec")]
    pub lines: Vec<ExternalOrderLineInput>,
    #[serde(deserialize_with = "deserialize_object_only")]
    pub payment: ExternalPaymentInput,
    #[serde(default, deserialize_with = "reject_null")]
    pub label: Option<String>,
    #[serde(default, deserialize_with = "reject_null")]
    pub note: Option<String>,
    pub expected_total_centavos: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionExternalOrderRequest {
    pub to: String,
    pub expected_version: i64,
    #[serde(default, deserialize_with = "reject_null")]
    pub reason_code: Option<String>,
}

pub(super) fn validate_lines(
    lines: &[ExternalOrderLineInput],
) -> AppResult<Vec<OrderItemSelection>> {
    if !(1..=MAX_EXTERNAL_ORDER_LINES).contains(&lines.len()) {
        return Err(AppError::Validation("connect.error.invalid_external_order"));
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if !(1..=MAX_LINE_QUANTITY).contains(&line.quantity)
            || line.product_id.trim().is_empty()
            || line.product_id.chars().any(char::is_control)
        {
            return Err(AppError::Validation("connect.error.invalid_external_order"));
        }
        if let Some(note) = &line.note
            && (note.chars().count() > 140 || note.chars().any(char::is_control))
        {
            return Err(AppError::Validation("connect.error.invalid_external_order"));
        }
        let addons = line
            .options
            .iter()
            .map(|opt| OrderAddonSelection {
                option_id: opt.option_id.clone(),
                quantity: opt.quantity,
            })
            .collect();
        let half = match &line.half {
            None => None,
            Some(h) => {
                if h.product_id.trim().is_empty() || h.product_id.chars().any(char::is_control) {
                    return Err(AppError::Validation("connect.error.invalid_external_order"));
                }
                Some(OrderHalfSelection {
                    product_id: h.product_id.clone(),
                    variation_id: h.variation_id.clone(),
                })
            }
        };
        out.push(OrderItemSelection {
            product_id: line.product_id.clone(),
            variation_id: line.variation_id.clone(),
            quantity: line.quantity,
            addons,
            half,
        });
    }
    Ok(out)
}

pub(super) fn repriced_extra(
    catalog_version: i64,
    line_views: Vec<Value>,
    totals: Option<OrderTotal>,
) -> Map<String, Value> {
    let mut extra = Map::new();
    extra.insert("catalog_version".into(), json!(catalog_version));
    extra.insert("lines".into(), Value::Array(line_views));
    if let Some(t) = totals {
        extra.insert(
            "items_subtotal_centavos".into(),
            json!(t.items_subtotal_centavos),
        );
        extra.insert("discount_centavos".into(), json!(t.discount_centavos));
        extra.insert(
            "delivery_fee_centavos".into(),
            json!(t.delivery_fee_centavos),
        );
        extra.insert("total_centavos".into(), json!(t.total_centavos));
    } else {
        extra.insert("items_subtotal_centavos".into(), Value::Null);
        extra.insert("discount_centavos".into(), Value::Null);
        extra.insert("delivery_fee_centavos".into(), Value::Null);
        extra.insert("total_centavos".into(), Value::Null);
    }
    extra
}

pub(super) fn parse_integration_action(
    req: &TransitionExternalOrderRequest,
    now: DateTime<Utc>,
) -> AppResult<OrderAction> {
    if req.expected_version < 1 {
        return Err(AppError::Validation("connect.error.invalid_external_order"));
    }
    let target: OrderState = req
        .to
        .trim()
        .parse()
        .map_err(|_| AppError::Conflict("commerce.order_state_conflict"))?;
    if target != OrderState::Cancelled && req.reason_code.is_some() {
        return Err(AppError::Validation("connect.error.invalid_reason"));
    }
    match target {
        OrderState::Accepted => Ok(OrderAction::Accept {
            promised_at: now + Duration::minutes(DEFAULT_PREP_MINUTES),
        }),
        OrderState::Preparing => Ok(OrderAction::Prepare),
        OrderState::Ready => Ok(OrderAction::MarkReady),
        OrderState::Completed => Ok(OrderAction::Complete),
        OrderState::Cancelled => {
            let raw = req
                .reason_code
                .as_deref()
                .ok_or(AppError::Validation("connect.error.invalid_reason"))?;
            Ok(OrderAction::Cancel {
                reason: parse_cancel_reason(raw)?,
            })
        }
        OrderState::Placed | OrderState::Rejected => {
            Err(AppError::Conflict("commerce.order_state_conflict"))
        }
    }
}
