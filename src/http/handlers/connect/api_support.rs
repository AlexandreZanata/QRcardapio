//! Authentication, limits, authorization, logging and problem responses for `/api/v1/*`.

use std::net::IpAddr;
use std::time::Instant;

use axum::extract::{FromRequestParts, MatchedPath};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use governor::clock::{Clock, DefaultClock};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::app::AppState;
use crate::application::connect::credentials::{
    AuthenticatedCredential, CredentialCheck, authenticate_credential,
};
use crate::application::connect::idempotency::IdempotentOutcome;
use crate::application::connect::openapi::{ApiRouteSpec, route_spec};
use crate::application::entitlements::authorize_with_catalog;
use crate::domain::billing::billing_now;
use crate::domain::entitlements::{ActorRole, Operation};
use crate::error::{AppError, AppResult};
use crate::http::middleware::auth::ClientIp;
use crate::http::middleware::locale::RequestLocale;
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::queries::connect_logs::NewRequestLog;
use crate::infrastructure::security::rate_limit::KeyedLimiter;

const PROBLEM_JSON: &str = "application/problem+json";
const RATE_LIMITED: &str = "error.rate_limited";

/// Why a request stops before its handler, or a failure the handler reports.
struct Refusal {
    status: StatusCode,
    code: &'static str,
    retry_after_secs: Option<u64>,
}

impl Refusal {
    const UNAUTHORIZED: Self = Self {
        status: StatusCode::UNAUTHORIZED,
        code: "connect.error.unauthorized",
        retry_after_secs: None,
    };

    fn forbidden(code: &'static str) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code,
            retry_after_secs: None,
        }
    }

    /// Rounds up, so a client that waits exactly `Retry-After` is accepted.
    fn rate_limited(wait: std::time::Duration) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: RATE_LIMITED,
            retry_after_secs: Some(wait.as_secs().saturating_add(1)),
        }
    }

    fn respond(&self, locale: Locale, request_id: &str) -> Response {
        let message = Catalog::global().t(locale, self.code);
        let body = json!({
            "type": "about:blank",
            "title": message,
            "status": self.status.as_u16(),
            "code": self.code,
            "detail": message,
            "request_id": request_id,
        });
        let mut response = (self.status, body.to_string()).into_response();
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        if self.status == StatusCode::UNAUTHORIZED {
            headers.insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(secs) = self.retry_after_secs {
            headers.insert(RETRY_AFTER, HeaderValue::from(secs));
        }
        with_request_id(response, request_id)
    }
}

impl From<AppError> for Refusal {
    fn from(error: AppError) -> Self {
        if error.status_code().is_server_error() {
            tracing::error!(%error, "QR Connect API request failed");
        }
        Self {
            status: error.status_code(),
            code: error.i18n_key(),
            retry_after_secs: None,
        }
    }
}

/// A request admitted to `/api/v1/*`. Extracting it authenticates the credential, applies the
/// limits and authorizes the scope that `API_ROUTES` declares for the matched route.
pub struct ApiGuard {
    cred: AuthenticatedCredential,
    call: ApiCall,
}

/// What the response and the request log keep of one call.
struct ApiCall {
    route: &'static ApiRouteSpec,
    locale: Locale,
    request_id: String,
    started: Instant,
}

impl FromRequestParts<AppState> for ApiGuard {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let started = Instant::now();
        let Ok(RequestLocale(locale)) = RequestLocale::from_request_parts(parts, state).await;
        let Ok(ClientIp(ip)) = ClientIp::from_request_parts(parts, state).await;
        let request_id = extract_request_id(&parts.headers);
        let route = parts
            .extensions
            .get::<MatchedPath>()
            .and_then(|path| route_spec(parts.method.as_str(), path.as_str()))
            .ok_or_else(|| {
                Refusal::from(AppError::Internal("unlisted QR Connect route".into()))
                    .respond(locale, &request_id)
            })?;
        let call = ApiCall {
            route,
            locale,
            request_id,
            started,
        };
        let cred = authenticate(state, &parts.headers, ip, &call)
            .await
            .map_err(|refusal| refusal.respond(locale, &call.request_id))?;
        let guard = Self { cred, call };
        match admit(state, &guard).await {
            Ok(()) => Ok(guard),
            Err(refusal) => Err(guard.refuse(state, &refusal)),
        }
    }
}

impl ApiGuard {
    pub(super) fn establishment_id(&self) -> &str {
        &self.cred.establishment_id
    }

    pub(super) fn credential_id(&self) -> &str {
        &self.cred.id
    }

    pub(super) fn method(&self) -> &str {
        self.call.route.method
    }

    pub(super) fn locale(&self) -> Locale {
        self.call.locale
    }

    pub(super) fn request_id(&self) -> &str {
        &self.call.request_id
    }

    /// Answers `200` with the resource, `404` when it is missing or belongs to another
    /// establishment, or the problem of the error.
    pub(super) fn respond<T: Serialize>(
        &self,
        state: &AppState,
        result: AppResult<Option<T>>,
    ) -> Response {
        match result.and_then(|found| found.ok_or(AppError::NotFound("error.not_found"))) {
            Ok(resource) => {
                self.call.record(state, &self.cred, StatusCode::OK, None);
                with_request_id(axum::Json(resource).into_response(), &self.call.request_id)
            }
            Err(error) => self.refuse(state, &error.into()),
        }
    }

    pub(super) fn respond_outcome(&self, state: &AppState, outcome: IdempotentOutcome) -> Response {
        let reason_code = if outcome.status.is_success() {
            None
        } else {
            serde_json::from_str::<serde_json::Value>(&outcome.body)
                .ok()
                .and_then(|v| {
                    v.get("code")
                        .and_then(|c| c.as_str())
                        .map(ToOwned::to_owned)
                })
        };
        if outcome.status.is_success() {
            self.call.record(state, &self.cred, outcome.status, None);
        } else {
            self.call
                .record(state, &self.cred, outcome.status, reason_code.as_deref());
        }
        let mut response = (outcome.status, outcome.body).into_response();
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(outcome.content_type));
        if outcome.replayed {
            headers.insert("idempotency-replayed", HeaderValue::from_static("true"));
        }
        with_request_id(response, &self.call.request_id)
    }

    pub(super) fn refuse_status(
        &self,
        state: &AppState,
        status: StatusCode,
        code: &'static str,
    ) -> Response {
        self.refuse(
            state,
            &Refusal {
                status,
                code,
                retry_after_secs: None,
            },
        )
    }

    pub(super) fn refuse_rate_limited(
        &self,
        state: &AppState,
        wait: std::time::Duration,
    ) -> Response {
        self.refuse(state, &Refusal::rate_limited(wait))
    }

    pub(super) fn refuse_error(&self, state: &AppState, error: AppError) -> Response {
        self.refuse(state, &error.into())
    }

    fn refuse(&self, state: &AppState, refusal: &Refusal) -> Response {
        self.call
            .record_refusal(state, &self.cred, refusal, Some(refusal.code));
        refusal.respond(self.call.locale, &self.call.request_id)
    }
}

impl ApiCall {
    /// Queues a refused call. Nothing limits how many calls end in `401` or `429`, so a credential
    /// logs at most one of them a minute and cannot flood the database or the shared buffer.
    fn record_refusal(
        &self,
        state: &AppState,
        cred: &AuthenticatedCredential,
        refusal: &Refusal,
        reason_override: Option<&str>,
    ) {
        let unlimited = matches!(
            refusal.status,
            StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
        );
        let log_limiter = &state.rate_limiters.connect_refusal_log;
        if !unlimited || log_limiter.check_key(&cred.id).is_ok() {
            self.record(
                state,
                cred,
                refusal.status,
                reason_override.or(Some(refusal.code)),
            );
        }
    }

    /// Queues request metadata. Only the route template is kept, never the path or query.
    fn record(
        &self,
        state: &AppState,
        cred: &AuthenticatedCredential,
        status: StatusCode,
        reason_code: Option<&str>,
    ) {
        let now = Utc::now();
        state.connect_logs.record(NewRequestLog {
            id: Uuid::now_v7().to_string(),
            establishment_id: cred.establishment_id.clone(),
            credential_id: Some(cred.id.clone()),
            method: self.route.method.to_owned(),
            route_template: self.route.path.to_owned(),
            status_code: i64::from(status.as_u16()),
            reason_code: reason_code.map(ToOwned::to_owned),
            latency_ms: i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX),
            request_id: self.request_id.clone(),
            created_at_ms: now.timestamp_millis(),
            created_at: now.to_rfc3339(),
        });
    }
}

/// Resolves the Bearer credential. An address with too many recent failures is refused before
/// its token reaches SQLite. The owner sees in the log that a revoked or expired key is in use.
/// Such a key carries the right secret, so it is not a guess: it spends its own limit and leaves
/// the other integrations of the same address alone. Like an active key above its limit, it still
/// costs the credential lookup.
async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    ip: IpAddr,
    call: &ApiCall,
) -> Result<AuthenticatedCredential, Refusal> {
    let Some(token) = parse_bearer_header(headers) else {
        return Err(Refusal::UNAUTHORIZED);
    };
    let failures = &state.rate_limiters.connect_auth_failure_ip;
    if let Some(wait) = failures.retry_after(&ip) {
        return Err(Refusal::rate_limited(wait));
    }
    match authenticate_credential(&state.pool, token, Utc::now()).await? {
        CredentialCheck::Active(cred) => return Ok(cred),
        CredentialCheck::Inactive(cred) => {
            let refusal = within_limit(&state.rate_limiters.connect_credential, &cred.id)
                .err()
                .unwrap_or(Refusal::UNAUTHORIZED);
            call.record_refusal(state, &cred, &refusal, Some(refusal.code));
            return Err(refusal);
        }
        CredentialCheck::Unknown => {}
    }
    failures.record_failure(ip);
    Err(Refusal::UNAUTHORIZED)
}

fn within_limit(limiter: &KeyedLimiter<String>, key: &String) -> Result<(), Refusal> {
    limiter.check_key(key).map_err(|not_until| {
        Refusal::rate_limited(not_until.wait_time_from(DefaultClock::default().now()))
    })
}

/// Applies the limits first, so refused calls spend them too, then authorizes the operation and
/// the scope.
async fn admit(state: &AppState, guard: &ApiGuard) -> Result<(), Refusal> {
    let limiters = &state.rate_limiters;
    for (limiter, key) in [
        (&limiters.connect_credential, &guard.cred.id),
        (
            &limiters.connect_establishment,
            &guard.cred.establishment_id,
        ),
    ] {
        within_limit(limiter, key)?;
    }
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &guard.cred.establishment_id,
        ActorRole::IntegrationCredential,
        Operation::ConnectApiCall,
        billing_now().date_naive(),
    )
    .await?
    .map_err(|denial| Refusal::forbidden(denial.i18n_key()))?;
    match guard.call.route.required_scope {
        Some(scope) if !guard.cred.has_scope(scope) => {
            Err(Refusal::forbidden("connect.error.scope_denied"))
        }
        _ => Ok(()),
    }
}

fn parse_bearer_header(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

fn extract_request_id(headers: &HeaderMap) -> String {
    headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 128 && v.bytes().all(|b| b.is_ascii_graphic()))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::now_v7().to_string())
}

fn with_request_id(mut response: Response, request_id: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}
