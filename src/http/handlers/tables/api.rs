use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use crate::app::AppState;
use crate::application::tables::{TABLE_COOKIE_NAME, orders as table_orders};
use crate::domain::commerce::order::{OrderAddonSelection, OrderHalfSelection, OrderItemSelection};
use crate::domain::commerce::order_payment::OfflineMethod;
use crate::domain::entitlements::ActorRole;
use crate::domain::tables::WaiterCallKind;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{table_sessions, table_tabs};

async fn resolve_session_participant(
    state: &AppState,
    jar: &CookieJar,
    session_id: &str,
) -> AppResult<(String, String)> {
    let raw_token = jar
        .get(TABLE_COOKIE_NAME)
        .map(|c| c.value().to_owned())
        .ok_or(AppError::Forbidden("error.tables_join_required"))?;
    let est_id: Option<String> =
        sqlx::query_scalar("SELECT establishment_id FROM table_sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&state.pool)
            .await?;
    let est_id = est_id.ok_or(AppError::Forbidden("error.tables_join_required"))?;
    let participant_id =
        table_sessions::find_admitted_participant(&state.pool, &est_id, session_id, &raw_token)
            .await?
            .ok_or(AppError::Forbidden("error.tables_join_required"))?;
    Ok((est_id, participant_id))
}

#[derive(Serialize)]
pub struct SessionStatusResponse {
    pub session_id: String,
    pub state: String,
    pub total_centavos: i64,
    pub paid_centavos: i64,
    pub remaining_centavos: i64,
    pub order_count: usize,
}

pub async fn get_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    jar: CookieJar,
) -> AppResult<impl IntoResponse> {
    let (est_id, _) = resolve_session_participant(&state, &jar, &session_id).await?;
    let session = table_sessions::get_session(&state.pool, &est_id, &session_id)
        .await?
        .ok_or(AppError::NotFound("error.not_found"))?;
    let balance = table_tabs::compute_session_balance(&state.pool, &est_id, &session_id).await?;
    let orders = table_tabs::list_session_orders(&state.pool, &est_id, &session_id).await?;
    Ok((
        StatusCode::OK,
        Json(SessionStatusResponse {
            session_id: session.id,
            state: session.state.as_str().to_owned(),
            total_centavos: balance.items_total_centavos,
            paid_centavos: balance.confirmed_payments_centavos,
            remaining_centavos: balance.remaining_centavos,
            order_count: orders.len(),
        }),
    ))
}

#[derive(Deserialize)]
pub struct ConsumerAddonInput {
    pub option_id: String,
    #[serde(default = "default_qty")]
    pub quantity: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerHalfInput {
    pub product_id: String,
    #[serde(default)]
    pub variation_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerItemInput {
    pub product_id: String,
    #[serde(default)]
    pub variation_id: Option<String>,
    #[serde(default = "default_qty")]
    pub quantity: i64,
    #[serde(default)]
    pub addons: Vec<ConsumerAddonInput>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub half: Option<ConsumerHalfInput>,
}

fn default_qty() -> i64 {
    1
}

#[derive(Deserialize)]
pub struct ConsumerOrderRequest {
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub catalog_version: Option<i64>,
    pub items: Vec<ConsumerItemInput>,
    #[serde(default)]
    pub note: String,
}

#[derive(Serialize)]
pub struct ConsumerOrderResponse {
    pub order_id: String,
    pub order_number: i64,
    pub state: String,
    pub total_centavos: i64,
}

pub async fn post_order(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<ConsumerOrderRequest>,
) -> AppResult<impl IntoResponse> {
    let (est_id, participant_id) = resolve_session_participant(&state, &jar, &session_id).await?;
    let tab_id = match body.tab_id {
        Some(id) if !id.trim().is_empty() => id,
        _ => {
            table_tabs::list_tabs(&state.pool, &est_id, &session_id)
                .await?
                .into_iter()
                .next()
                .ok_or(AppError::NotFound("error.not_found"))?
                .id
        }
    };
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut item_notes = Vec::with_capacity(body.items.len());
    let items: Vec<OrderItemSelection> = body
        .items
        .into_iter()
        .map(|it| {
            item_notes.push(it.note.unwrap_or_default());
            OrderItemSelection {
                product_id: it.product_id,
                variation_id: it.variation_id,
                quantity: it.quantity,
                addons: it
                    .addons
                    .into_iter()
                    .map(|a| OrderAddonSelection {
                        option_id: a.option_id,
                        quantity: a.quantity,
                    })
                    .collect(),
                half: it.half.map(|h| OrderHalfSelection {
                    product_id: h.product_id,
                    variation_id: h.variation_id,
                }),
            }
        })
        .collect();
    let order = table_orders::place_order(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        table_orders::PlaceTableOrder {
            establishment_id: &est_id,
            session_id: &session_id,
            tab_id: &tab_id,
            actor_role: ActorRole::Consumer,
            participant_id: Some(&participant_id),
            catalog_version: body.catalog_version,
            items,
            item_notes,
            note: &body.note,
            idempotency_key,
            payment_method: OfflineMethod::Cash,
        },
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(ConsumerOrderResponse {
            order_id: order.id,
            order_number: order.order_number,
            state: order.state.as_str().to_owned(),
            total_centavos: order.total_centavos,
        }),
    ))
}

#[derive(Deserialize)]
pub struct WaiterCallRequest {
    pub kind: String,
    #[serde(default)]
    pub tab_id: Option<String>,
}

#[derive(Serialize)]
pub struct WaiterCallResponse {
    pub call_id: String,
    pub kind: String,
}

pub async fn post_waiter_call(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    jar: CookieJar,
    Json(body): Json<WaiterCallRequest>,
) -> AppResult<impl IntoResponse> {
    let (est_id, participant_id) = resolve_session_participant(&state, &jar, &session_id).await?;
    let kind = WaiterCallKind::parse(&body.kind)
        .ok_or(AppError::Validation("error.tables_invalid_call_kind"))?;
    let call_id = table_orders::raise_waiter_call(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &est_id,
        &session_id,
        body.tab_id.as_deref(),
        &participant_id,
        kind,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(WaiterCallResponse {
            call_id,
            kind: kind.as_str().to_owned(),
        }),
    ))
}
