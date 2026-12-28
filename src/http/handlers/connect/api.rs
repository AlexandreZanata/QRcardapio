//! Read-only `/api/v1/*` handlers. `ApiGuard` admits the request before each one runs.

use axum::extract::{DefaultBodyLimit, Path, Query, State, rejection::QueryRejection};
use axum::response::Response;
use axum::routing::{MethodRouter, delete, get, patch, post};
use serde::Deserialize;
use serde_json::json;

use super::api_imports;
use super::api_order_writes;
use super::api_reports;
use super::api_support::ApiGuard;
use super::api_writes;
use crate::app::AppState;
use crate::application::connect::catalog_imports::IMPORT_MAX_BODY_BYTES;
use crate::application::connect::openapi::{ApiOperation, generate_openapi};
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::connect::filters::parse_business_date_range;
use crate::domain::connect::normalize_page_limit;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::{connect_commerce_reads, connect_reads};

const MAX_TOKEN_LEN: usize = 128;

#[derive(Deserialize)]
struct CatalogQuery {
    limit: Option<i64>,
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct OrdersQuery {
    limit: Option<i64>,
    cursor: Option<String>,
    state: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

#[derive(Deserialize)]
struct PaymentsQuery {
    limit: Option<i64>,
    cursor: Option<String>,
    order_id: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

pub(super) fn handler(operation: ApiOperation) -> MethodRouter<AppState> {
    match operation {
        ApiOperation::GetOpenApi => get(get_openapi),
        ApiOperation::GetEstablishment => get(get_establishment),
        ApiOperation::ListCatalog => get(list_catalog),
        ApiOperation::ListOrders => get(list_orders),
        ApiOperation::GetOrder => get(get_order),
        ApiOperation::ListPayments => get(list_payments),
        ApiOperation::GetPayment => get(get_payment),
        ApiOperation::CreateProduct => post(api_writes::create_product),
        ApiOperation::ImportCatalog => {
            post(api_imports::import_catalog).layer(DefaultBodyLimit::max(IMPORT_MAX_BODY_BYTES))
        }
        ApiOperation::PatchProduct => patch(api_writes::patch_product),
        ApiOperation::DeleteProduct => delete(api_writes::delete_product),
        ApiOperation::CreateCategory => post(api_writes::create_category),
        ApiOperation::PatchCategory => patch(api_writes::patch_category),
        ApiOperation::PatchVariation => patch(api_writes::patch_variation),
        ApiOperation::PatchOption => patch(api_writes::patch_option),
        ApiOperation::PublishCatalog => post(api_order_writes::publish_catalog),
        ApiOperation::CreateOrder => post(api_order_writes::create_order),
        ApiOperation::TransitionOrder => post(api_order_writes::transition_order),
        ApiOperation::GetSalesReport => get(api_reports::sales_report),
        ApiOperation::GetChannelsReport => get(api_reports::channels_report),
        ApiOperation::GetProductsReport => get(api_reports::products_report),
        ApiOperation::GetTimesReport => get(api_reports::times_report),
    }
}

async fn get_openapi(State(state): State<AppState>, guard: ApiGuard) -> Response {
    let document = generate_openapi(&state.config.public_base_url);
    guard.respond(&state, Ok(Some(document)))
}

async fn get_establishment(State(state): State<AppState>, guard: ApiGuard) -> Response {
    let profile = connect_reads::establishment_profile(&state.pool, guard.establishment_id()).await;
    guard.respond(&state, profile)
}

async fn list_catalog(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<CatalogQuery>, QueryRejection>,
) -> Response {
    let page = async {
        let Query(query) = query.map_err(invalid_query)?;
        let limit = normalize_page_limit(query.limit)?;
        let cursor = optional_token(query.cursor.as_deref())?;
        connect_reads::catalog_page(&state.pool, guard.establishment_id(), cursor, limit).await
    }
    .await;
    guard.respond(&state, page)
}

async fn list_orders(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<OrdersQuery>, QueryRejection>,
) -> Response {
    let page = async {
        let Query(query) = query.map_err(invalid_query)?;
        let limit = normalize_page_limit(query.limit)?;
        let cursor = optional_token(query.cursor.as_deref())?;
        let order_state = optional_token(query.state.as_deref())?
            .map(str::parse::<OrderState>)
            .transpose()
            .map_err(invalid_query)?
            .map(OrderState::as_str);
        match parse_business_date_range(query.from.as_deref(), query.to.as_deref())? {
            Some(range) => {
                let (from_b, to_b) = range.sql_bounds();
                connect_commerce_reads::orders_page_in_range(
                    &state.pool,
                    guard.establishment_id(),
                    &from_b,
                    &to_b,
                    order_state,
                    cursor,
                    limit,
                )
                .await
            }
            None => {
                connect_commerce_reads::orders_page(
                    &state.pool,
                    guard.establishment_id(),
                    order_state,
                    cursor,
                    limit,
                )
                .await
            }
        }
    }
    .await;
    guard.respond(
        &state,
        page.map(|(items, next_cursor)| {
            Some(json!({ "items": items, "next_cursor": next_cursor }))
        }),
    )
}

async fn get_order(
    State(state): State<AppState>,
    guard: ApiGuard,
    Path(order_id): Path<String>,
) -> Response {
    let order =
        connect_commerce_reads::order_detail(&state.pool, guard.establishment_id(), &order_id)
            .await;
    guard.respond(&state, order)
}

async fn list_payments(
    State(state): State<AppState>,
    guard: ApiGuard,
    query: Result<Query<PaymentsQuery>, QueryRejection>,
) -> Response {
    let page = async {
        let Query(query) = query.map_err(invalid_query)?;
        let limit = normalize_page_limit(query.limit)?;
        let cursor = optional_token(query.cursor.as_deref())?;
        let order_id = optional_token(query.order_id.as_deref())?;
        match parse_business_date_range(query.from.as_deref(), query.to.as_deref())? {
            Some(range) => {
                let (from_b, to_b) = range.sql_bounds();
                connect_commerce_reads::payments_page_in_range(
                    &state.pool,
                    guard.establishment_id(),
                    &from_b,
                    &to_b,
                    order_id,
                    cursor,
                    limit,
                )
                .await
            }
            None => {
                connect_commerce_reads::payments_page(
                    &state.pool,
                    guard.establishment_id(),
                    order_id,
                    cursor,
                    limit,
                )
                .await
            }
        }
    }
    .await;
    guard.respond(
        &state,
        page.map(|(items, next_cursor)| {
            Some(json!({ "items": items, "next_cursor": next_cursor }))
        }),
    )
}

async fn get_payment(
    State(state): State<AppState>,
    guard: ApiGuard,
    Path(payment_id): Path<String>,
) -> Response {
    let payment =
        connect_commerce_reads::payment_detail(&state.pool, guard.establishment_id(), &payment_id)
            .await;
    guard.respond(&state, payment)
}

/// A blank value means "not sent". An oversized one is refused, because ignoring a filter or a
/// cursor would answer with rows the caller did not ask for.
fn optional_token(raw: Option<&str>) -> AppResult<Option<&str>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(token) if token.len() <= MAX_TOKEN_LEN => Ok(Some(token)),
        Some(token) => Err(invalid_query(token)),
    }
}

fn invalid_query<E>(_: E) -> AppError {
    AppError::Validation("connect.error.invalid_query")
}
