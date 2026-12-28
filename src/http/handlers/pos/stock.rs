//! Basic stock management handlers for QR POS.

use axum::Form;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use super::actor::PosContext;
use super::redirect_outcome;
use crate::app::AppState;
use crate::application::pos::access::staff_access;
use crate::application::pos::stock::{self, CreateStockItemInput, RecordStockMovementInput};
use crate::domain::account::AccountRole;
use crate::domain::entitlements::MemberRole;
use crate::domain::pos::StockMovementKind;
use crate::error::{AppError, AppResult};
use crate::http::middleware::locale::RequestLocale;
use crate::http::responses::take_flash;
use crate::infrastructure::database::queries::{list_products_for_est, pos_operators, pos_stock};
use crate::rendering::pos::{
    PosProductOption, PosStockItemView, PosStockMovementView, PosStockTemplate,
};
use crate::rendering::pos_terminal::{PosOperatorBarView, PosPinOperatorOption};
use crate::rendering::{PageMeta, render_html};

#[derive(Deserialize)]
pub struct CreateStockItemForm {
    _csrf: String,
    #[serde(default)]
    product_id: String,
    name: String,
    unit: String,
    #[serde(default)]
    low_stock_threshold: i64,
    #[serde(default)]
    initial_units: i64,
}

#[derive(Deserialize)]
pub struct StockMovementForm {
    _csrf: String,
    idempotency_key: String,
    kind: String,
    quantity: i64,
    reason: String,
}

pub async fn stock_page(
    State(state): State<AppState>,
    RequestLocale(locale): RequestLocale,
    ctx: PosContext,
    jar: CookieJar,
) -> AppResult<Response> {
    let est = &ctx.tenant.establishment;
    let access = staff_access(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est.id,
        ctx.actor.role,
    )
    .await?;
    if !access.board {
        return Err(AppError::Forbidden("error.module_unavailable"));
    }
    let items_db = pos_stock::list_items(&state.pool, &est.id).await?;
    let movements_db = pos_stock::list_recent_movements(&state.pool, &est.id, 40).await?;
    let products_db = list_products_for_est(&state.pool, &est.id).await?;
    let pin_operators = pos_operators::list_pin_operators(&state.pool, &est.id)
        .await?
        .into_iter()
        .map(|op| PosPinOperatorOption {
            id: op.id,
            display_code: op.display_code,
        })
        .collect();
    let can_switch = matches!(
        ctx.tenant.role,
        MemberRole::Owner | MemberRole::Manager | MemberRole::Cashier
    );
    let items: Vec<PosStockItemView> = items_db
        .into_iter()
        .map(|i| {
            let is_low = i.balance_units <= i.low_stock_threshold;
            PosStockItemView {
                id: i.id,
                name: i.name,
                unit: i.unit,
                product_name: i.product_name.unwrap_or_default(),
                balance_units: i.balance_units,
                low_stock_threshold: i.low_stock_threshold,
                is_low,
                movement_key: Uuid::now_v7().to_string(),
            }
        })
        .collect();
    let low_count = items.iter().filter(|i| i.is_low).count();
    let (jar, flash) = take_flash(jar);
    let tpl = PosStockTemplate {
        page: PageMeta::new(locale, "pos.stock.heading", flash).with_member_role(ctx.tenant.role),
        brand_name: est.name.clone(),
        has_establishment: true,
        has_theme: true,
        is_admin: ctx.tenant.auth.account.role == AccountRole::Admin,
        active_nav: "pos",
        csrf_token: ctx.tenant.auth.csrf_token,
        pos_token: ctx.token,
        operator_bar: PosOperatorBarView {
            operator_id: ctx.actor.operator_id,
            operator_code: ctx.actor.operator_code,
            by_pin: ctx.actor.by_pin,
            idle_minutes: ctx.idle_minutes,
            can_switch,
        },
        pin_operators,
        access,
        items,
        products: products_db
            .into_iter()
            .map(|p| PosProductOption {
                id: p.id,
                name: p.name,
                price_centavos: p.price_centavos,
                addon_groups: String::new(),
            })
            .collect(),
        movements: movements_db
            .into_iter()
            .map(|m| PosStockMovementView {
                item_name: m.item_name,
                kind_key: format!("pos.stock_kind.{}", m.kind),
                delta_units: m.delta_units,
                // Automatic movements store an internal code, and their kind already says it.
                reason: match (m.kind.as_str(), m.reason.as_str()) {
                    ("sale" | "sale_reversal", _) | ("entry", "initial") => String::new(),
                    _ => m.reason,
                },
                created_at: m.created_at,
            })
            .collect(),
        low_count,
    };
    Ok((jar, render_html(&tpl, StatusCode::OK)?).into_response())
}

pub async fn create_item_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    jar: CookieJar,
    Form(form): Form<CreateStockItemForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        stock::create_item(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            CreateStockItemInput {
                establishment_id: &ctx.tenant.establishment.id,
                actor_role: ctx.actor.role,
                actor_account_id: &ctx.actor.account_id,
                product_id: (!form.product_id.trim().is_empty())
                    .then_some(form.product_id.as_str()),
                name: &form.name,
                unit: &form.unit,
                low_stock_threshold: form.low_stock_threshold,
                initial_units: form.initial_units,
            },
        )
        .await
    }
    .await
    .map(|_| ("/dashboard/pos/stock".to_owned(), "pos.flash.stock_created"));
    redirect_outcome(&state, jar, "/dashboard/pos/stock", result)
}

pub async fn record_movement_submit(
    State(state): State<AppState>,
    ctx: PosContext,
    Path(id): Path<String>,
    jar: CookieJar,
    Form(form): Form<StockMovementForm>,
) -> AppResult<Response> {
    let result = async {
        ctx.verify(&form._csrf)?;
        let kind = StockMovementKind::parse(&form.kind)
            .filter(|k| {
                matches!(
                    k,
                    StockMovementKind::Entry
                        | StockMovementKind::Adjustment
                        | StockMovementKind::Loss
                )
            })
            .ok_or(AppError::Validation("pos.error.invalid_stock_quantity"))?;
        stock::record_movement(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            RecordStockMovementInput {
                establishment_id: &ctx.tenant.establishment.id,
                actor_role: ctx.actor.role,
                actor_account_id: &ctx.actor.account_id,
                stock_item_id: &id,
                idempotency_key: &form.idempotency_key,
                kind,
                quantity: form.quantity,
                reason: &form.reason,
            },
        )
        .await
    }
    .await
    .map(|(_, is_low)| {
        (
            "/dashboard/pos/stock".to_owned(),
            if is_low {
                "pos.flash.stock_moved_low"
            } else {
                "pos.flash.stock_moved"
            },
        )
    });
    redirect_outcome(&state, jar, "/dashboard/pos/stock", result)
}
