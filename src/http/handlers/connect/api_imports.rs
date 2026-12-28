//! Batch catalog import handler (`POST /api/v1/catalog/imports`, 1 MiB body limit).

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use tokio::sync::Semaphore;

use super::api_support::ApiGuard;
use super::api_writes::{check_content_type, finish, write_ctx};
use crate::app::AppState;
use crate::application::connect::catalog_imports::{
    self, ImportCatalogRequest, parse_import_errors_from_raw,
};
use crate::application::kitchen::availability::refresh_boards_or_warn;
use crate::domain::connect::writes::{idempotency_request_hash, validate_idempotency_key};

/// Imports write one at a time anyway. The other requests wait with their body only.
static IMPORTS: Semaphore = Semaphore::const_new(1);

pub(super) async fn import_catalog(
    State(state): State<AppState>,
    guard: ApiGuard,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let key = match headers.get("idempotency-key").and_then(|v| v.to_str().ok()) {
        Some(raw) => match validate_idempotency_key(raw) {
            Ok(valid) => valid.to_owned(),
            Err(_) => {
                return guard.refuse_status(
                    &state,
                    StatusCode::BAD_REQUEST,
                    "connect.error.invalid_idempotency_key",
                );
            }
        },
        None => {
            return guard.refuse_status(
                &state,
                StatusCode::BAD_REQUEST,
                "connect.error.invalid_idempotency_key",
            );
        }
    };

    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(err))
            if err.status() == StatusCode::PAYLOAD_TOO_LARGE =>
        {
            return guard.refuse_status(
                &state,
                StatusCode::PAYLOAD_TOO_LARGE,
                "connect.error.import_payload_too_large",
            );
        }
        Err(_) => {
            return guard.refuse_status(
                &state,
                StatusCode::BAD_REQUEST,
                "connect.error.invalid_json",
            );
        }
    };

    if !check_content_type(&headers, true) {
        return guard.refuse_status(
            &state,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "connect.error.unsupported_media_type",
        );
    }

    let request_hash = idempotency_request_hash(guard.method(), uri.path(), &bytes);
    let ctx = write_ctx(&guard, &key, &request_hash);

    let starts_object = bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| *b == b'{');
    if !starts_object {
        return guard.refuse_status(
            &state,
            StatusCode::BAD_REQUEST,
            "connect.error.invalid_json",
        );
    }

    // Held until the answer is ready, so at most one parsed catalogue is in memory.
    let _turn = IMPORTS.acquire().await;
    let parsed = match serde_json::from_slice::<ImportCatalogRequest>(&bytes) {
        Ok(req) => req,
        Err(_) => {
            if let Some(line_errors) = parse_import_errors_from_raw(&bytes) {
                let result = catalog_imports::store_import_line_errors(
                    &state.pool,
                    &state.commercial_catalog,
                    state.billing.enforcement(),
                    &ctx,
                    line_errors,
                )
                .await;
                return finish(&state, &guard, result);
            }
            return guard.refuse_status(
                &state,
                StatusCode::BAD_REQUEST,
                "connect.error.invalid_json",
            );
        }
    };

    let result = catalog_imports::import_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &ctx,
        parsed,
    )
    .await;
    if result.as_ref().is_ok_and(|o| o.status.is_success()) {
        refresh_boards_or_warn(
            &state.pool,
            &state.kitchen_revisions,
            guard.establishment_id(),
            "connect_catalog_import",
        )
        .await;
    }
    finish(&state, &guard, result)
}
