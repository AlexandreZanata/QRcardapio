//! Idempotency helpers and per-key async locks for QR Connect write routes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};
use sqlx::SqliteConnection;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::domain::connect::writes::IDEMPOTENCY_RETENTION_DAYS;
use crate::error::{AppError, AppResult};
use crate::i18n::{Catalog, Locale};
use crate::infrastructure::database::queries::connect_idempotency::{self, NewIdempotencyRecord};
use crate::infrastructure::security::constant_time_eq;

/// Request metadata shared across idempotent write operations.
pub struct WriteContext<'a> {
    pub establishment_id: &'a str,
    pub credential_id: &'a str,
    pub idempotency_key: &'a str,
    pub request_hash: &'a str,
    pub locale: Locale,
    pub request_id: &'a str,
    pub now: DateTime<Utc>,
}

impl WriteContext<'_> {
    pub fn now_ms(&self) -> i64 {
        self.now.timestamp_millis()
    }

    pub fn expires_at_ms(&self) -> i64 {
        (self.now + Duration::days(IDEMPOTENCY_RETENTION_DAYS)).timestamp_millis()
    }
}

/// Final HTTP outcome produced by a write operation (either newly executed or replayed).
#[derive(Debug, Clone)]
pub struct IdempotentOutcome {
    pub status: StatusCode,
    pub body: String,
    pub replayed: bool,
    pub content_type: &'static str,
}

impl IdempotentOutcome {
    pub fn json(status: StatusCode, body: String) -> Self {
        Self {
            status,
            body,
            replayed: false,
            content_type: "application/json",
        }
    }

    pub fn problem(status: StatusCode, body: String) -> Self {
        Self {
            status,
            body,
            replayed: false,
            content_type: "application/problem+json",
        }
    }

    pub fn from_stored(status_code: i64, body: String) -> AppResult<Self> {
        let code = u16::try_from(status_code)
            .ok()
            .and_then(|n| StatusCode::from_u16(n).ok())
            .ok_or_else(|| AppError::Internal("invalid stored idempotency status".into()))?;
        let content_type = if code.is_success() {
            "application/json"
        } else {
            "application/problem+json"
        };
        Ok(Self {
            status: code,
            body,
            replayed: true,
            content_type,
        })
    }
}

/// Only final business outcomes are persisted: `2xx`, `409`, and `422`.
pub fn should_store(status: StatusCode) -> bool {
    status.is_success()
        || status == StatusCode::CONFLICT
        || status == StatusCode::UNPROCESSABLE_ENTITY
}

/// Formats an `application/problem+json` body with optional extra top-level fields.
pub fn problem_body(
    status: StatusCode,
    code: &'static str,
    locale: Locale,
    request_id: &str,
    extra: Option<Map<String, Value>>,
) -> String {
    let message = Catalog::global().t(locale, code);
    let mut obj = Map::new();
    obj.insert("type".into(), Value::String("about:blank".into()));
    obj.insert("title".into(), Value::String(message.to_owned()));
    obj.insert("status".into(), Value::from(status.as_u16()));
    obj.insert("code".into(), Value::String(code.into()));
    obj.insert("detail".into(), Value::String(message.to_owned()));
    obj.insert("request_id".into(), Value::String(request_id.into()));
    if let Some(extra) = extra {
        for (k, v) in extra {
            obj.insert(k, v);
        }
    }
    Value::Object(obj).to_string()
}

pub fn problem_outcome(
    ctx: &WriteContext<'_>,
    status: StatusCode,
    code: &'static str,
    extra: Option<Map<String, Value>>,
) -> IdempotentOutcome {
    IdempotentOutcome::problem(
        status,
        problem_body(status, code, ctx.locale, ctx.request_id, extra),
    )
}

/// Checks if a live idempotency record exists in `conn`.
/// Returns `Ok(Some(outcome))` on matching replay, `422` on hash mismatch, `Ok(None)` if fresh.
pub async fn check_in(
    conn: &mut SqliteConnection,
    ctx: &WriteContext<'_>,
) -> AppResult<Option<IdempotentOutcome>> {
    let Some(stored) = connect_idempotency::find_in(
        conn,
        ctx.establishment_id,
        ctx.credential_id,
        ctx.idempotency_key,
    )
    .await?
    else {
        return Ok(None);
    };
    if stored.expires_at_ms <= ctx.now_ms() {
        return Ok(None);
    }
    if !constant_time_eq(&stored.request_hash, ctx.request_hash) {
        return Err(AppError::Validation("connect.error.idempotency_mismatch"));
    }
    IdempotentOutcome::from_stored(stored.status_code, stored.response_body).map(Some)
}

/// Persists `outcome` in `conn` when its status code is final (`2xx`, `409`, `422`).
pub async fn save_if_final_in(
    conn: &mut SqliteConnection,
    ctx: &WriteContext<'_>,
    outcome: &IdempotentOutcome,
) -> AppResult<()> {
    if !should_store(outcome.status) {
        return Ok(());
    }
    connect_idempotency::save_in(
        conn,
        &NewIdempotencyRecord {
            establishment_id: ctx.establishment_id,
            credential_id: ctx.credential_id,
            idempotency_key: ctx.idempotency_key,
            request_hash: ctx.request_hash,
            status_code: i64::from(outcome.status.as_u16()),
            response_body: &outcome.body,
            created_at_ms: ctx.now_ms(),
            expires_at_ms: ctx.expires_at_ms(),
        },
    )
    .await
}

/// Per-key in-process mutex used to serialize concurrent `catalog.publish` calls that share a key.
#[derive(Clone, Default)]
pub struct KeyLocks {
    inner: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

pub struct KeyLockGuard {
    map: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    key: String,
    guard: Option<OwnedMutexGuard<()>>,
}

impl KeyLocks {
    pub async fn lock(&self, key: String) -> KeyLockGuard {
        let mutex = {
            let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(key.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        let guard = mutex.lock_owned().await;
        KeyLockGuard {
            map: self.inner.clone(),
            key,
            guard: Some(guard),
        }
    }
}

impl Drop for KeyLockGuard {
    fn drop(&mut self) {
        self.guard.take();
        if let Ok(mut map) = self.map.lock()
            && map
                .get(&self.key)
                .is_some_and(|entry| Arc::strong_count(entry) == 1)
        {
            map.remove(&self.key);
        }
    }
}
