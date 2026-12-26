//! Publish and external order write handlers for QR Connect `/api/v1/*`.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{OriginalUri, Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use governor::clock::{Clock, DefaultClock};

use super::api_support::ApiGuard;
use super::api_writes::{finish, parse_write, write_ctx};
use crate::app::AppState;
use crate::application::connect::catalog_writes::{self, EmptyRequest};
use crate::application::connect::external_orders::{
    self, CreateExternalOrderRequest, TransitionExternalOrderRequest,
};

pub(super) async fn publish_catalog(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed =
        match parse_write::<EmptyRequest>(&state, &guard, &headers, uri.path(), body, false) {
            Ok(p) => p,
            Err(resp) => return *resp,
        };
    let ctx = write_ctx(&guard, &parsed.key, &parsed.request_hash);
    let est_key = guard.establishment_id().to_owned();
    let result = catalog_writes::publish_catalog(
        &state.pool,
        &state.config,
        &state.publish_locks,
        &state.connect_publish_locks,
        &state.commercial_catalog,
        state.billing.enforcement(),
        || {
            state
                .rate_limiters
                .connect_publish_est
                .check_key(&est_key)
                .map_err(|not_until| not_until.wait_time_from(DefaultClock::default().now()))
        },
        &ctx,
    )
    .await;
    match result {
        Ok(Ok(outcome)) => guard.respond_outcome(&state, outcome),
        Ok(Err(wait)) => guard.refuse_rate_limited(&state, wait),
        Err(error) => guard.refuse_error(&state, error),
    }
}

pub(super) async fn create_order(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed = match parse_write::<CreateExternalOrderRequest>(
        &state,
        &guard,
        &headers,
        uri.path(),
        body,
        true,
    ) {
        Ok(p) => p,
        Err(resp) => return *resp,
    };
    let ctx = write_ctx(&guard, &parsed.key, &parsed.request_hash);
    let result = external_orders::place_external_order(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn transition_order(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    Path(order_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed = match parse_write::<TransitionExternalOrderRequest>(
        &state,
        &guard,
        &headers,
        uri.path(),
        body,
        true,
    ) {
        Ok(p) => p,
        Err(resp) => return *resp,
    };
    let ctx = write_ctx(&guard, &parsed.key, &parsed.request_hash);
    let result =
        external_orders::transition_external_order(&state.pool, &ctx, &order_id, parsed.payload)
            .await;
    finish(&state, &guard, result)
}
