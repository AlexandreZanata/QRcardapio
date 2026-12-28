//! Write handlers for QR Connect `/api/v1/*`. `ApiGuard` enforces auth, limits, and scopes first.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{OriginalUri, Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::Utc;
use serde::de::DeserializeOwned;

use super::api_support::ApiGuard;
use crate::app::AppState;
use crate::application::connect::catalog_writes::{
    self, CreateCategoryRequest, CreateProductRequest, EmptyRequest, PatchCategoryRequest,
    PatchPriceAvailabilityRequest, PatchProductRequest,
};
use crate::application::connect::idempotency::{IdempotentOutcome, WriteContext};
use crate::domain::connect::writes::{idempotency_request_hash, validate_idempotency_key};
use crate::error::AppResult;

pub(super) struct ParsedWrite<T> {
    pub(super) key: String,
    pub(super) request_hash: String,
    pub(super) payload: T,
}

pub(super) fn finish(
    state: &AppState,
    guard: &ApiGuard,
    result: AppResult<IdempotentOutcome>,
) -> Response {
    match result {
        Ok(outcome) => guard.respond_outcome(state, outcome),
        Err(error) => guard.refuse_error(state, error),
    }
}

pub(super) fn check_content_type(headers: &HeaderMap, required: bool) -> bool {
    let Some(raw) = headers.get(CONTENT_TYPE) else {
        return !required;
    };
    let Ok(text) = raw.to_str() else {
        return false;
    };
    text.split(';')
        .next()
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
}

pub(super) fn parse_write<T: DeserializeOwned>(
    state: &AppState,
    guard: &ApiGuard,
    headers: &HeaderMap,
    uri_path: &str,
    body: Result<Bytes, BytesRejection>,
    body_required: bool,
) -> Result<ParsedWrite<T>, Box<Response>> {
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            Box::new(guard.refuse_status(
                state,
                StatusCode::BAD_REQUEST,
                "connect.error.invalid_idempotency_key",
            ))
        })?;
    let key = validate_idempotency_key(key)
        .map_err(|_| {
            Box::new(guard.refuse_status(
                state,
                StatusCode::BAD_REQUEST,
                "connect.error.invalid_idempotency_key",
            ))
        })?
        .to_owned();

    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(err))
            if err.status() == StatusCode::PAYLOAD_TOO_LARGE =>
        {
            return Err(Box::new(guard.refuse_status(
                state,
                StatusCode::PAYLOAD_TOO_LARGE,
                "connect.error.payload_too_large",
            )));
        }
        Err(_) => {
            return Err(Box::new(guard.refuse_status(
                state,
                StatusCode::BAD_REQUEST,
                "connect.error.invalid_json",
            )));
        }
    };

    if !check_content_type(headers, body_required || !bytes.is_empty()) {
        return Err(Box::new(guard.refuse_status(
            state,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "connect.error.unsupported_media_type",
        )));
    }

    let payload = if !body_required && bytes.is_empty() {
        serde_json::from_slice::<T>(b"{}")
    } else if bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| *b == b'{')
    {
        serde_json::from_slice::<T>(&bytes)
    } else {
        return Err(Box::new(guard.refuse_status(
            state,
            StatusCode::BAD_REQUEST,
            "connect.error.invalid_json",
        )));
    }
    .map_err(|_| {
        Box::new(guard.refuse_status(state, StatusCode::BAD_REQUEST, "connect.error.invalid_json"))
    })?;

    let request_hash = idempotency_request_hash(guard.method(), uri_path, &bytes);
    Ok(ParsedWrite {
        key,
        request_hash,
        payload,
    })
}

pub(super) fn write_ctx<'a>(
    guard: &'a ApiGuard,
    key: &'a str,
    request_hash: &'a str,
) -> WriteContext<'a> {
    WriteContext {
        establishment_id: guard.establishment_id(),
        credential_id: guard.credential_id(),
        idempotency_key: key,
        request_hash,
        locale: guard.locale(),
        request_id: guard.request_id(),
        now: Utc::now(),
    }
}

pub(super) async fn create_product(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed =
        match parse_write::<CreateProductRequest>(&state, &guard, &headers, uri.path(), body, true)
        {
            Ok(p) => p,
            Err(resp) => return *resp,
        };
    let ctx = write_ctx(&guard, &parsed.key, &parsed.request_hash);
    let result = catalog_writes::create_product(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn patch_product(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    Path(product_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed = match parse_write::<PatchProductRequest>(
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
    let result = catalog_writes::patch_product(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        &product_id,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn delete_product(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    Path(product_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed =
        match parse_write::<EmptyRequest>(&state, &guard, &headers, uri.path(), body, false) {
            Ok(p) => p,
            Err(resp) => return *resp,
        };
    let ctx = write_ctx(&guard, &parsed.key, &parsed.request_hash);
    let result = catalog_writes::delete_product(
        &state.pool,
        &state.assets,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        &product_id,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn create_category(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed = match parse_write::<CreateCategoryRequest>(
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
    let result = catalog_writes::create_category(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn patch_category(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    Path(category_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed =
        match parse_write::<PatchCategoryRequest>(&state, &guard, &headers, uri.path(), body, true)
        {
            Ok(p) => p,
            Err(resp) => return *resp,
        };
    let ctx = write_ctx(&guard, &parsed.key, &parsed.request_hash);
    let result = catalog_writes::patch_category(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        &category_id,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn patch_variation(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    Path(variation_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed = match parse_write::<PatchPriceAvailabilityRequest>(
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
    let result = catalog_writes::patch_variation(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        &variation_id,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}

pub(super) async fn patch_option(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    Path(option_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let parsed = match parse_write::<PatchPriceAvailabilityRequest>(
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
    let result = catalog_writes::patch_option(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        &option_id,
        parsed.payload,
    )
    .await;
    finish(&state, &guard, result)
}
