//! Static menu publication triggered through QR Connect `POST /api/v1/catalog/publish`.

use axum::http::StatusCode;
use serde_json::json;
use sqlx::SqlitePool;

use super::idempotency::{IdempotentOutcome, KeyLocks, WriteContext, check_in, save_if_final_in};
use crate::application::custom_domains::active_canonical_origin;
use crate::application::entitlements::{Enforcement, authorize_with_catalog};
use crate::application::publishing::{PublishLocks, publish_establishment_with_canonical};
use crate::config::Config;
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::connect_idempotency;
use crate::infrastructure::security::constant_time_eq;

/// Publishes the entire draft menu (including dashboard changes). File publishing cannot share a
/// SQLite transaction with the idempotency record; repeating a publication is harmless.
#[allow(clippy::too_many_arguments)]
pub async fn publish_catalog(
    pool: &SqlitePool,
    config: &Config,
    publish_locks: &PublishLocks,
    key_locks: &KeyLocks,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    check_publish_limit: impl FnOnce() -> Result<(), std::time::Duration>,
    ctx: &WriteContext<'_>,
) -> AppResult<Result<IdempotentOutcome, std::time::Duration>> {
    let lock_key = format!("{}:{}", ctx.credential_id, ctx.idempotency_key);
    let _guard = key_locks.lock(lock_key).await;

    if let Some(stored) = connect_idempotency::find_live(
        pool,
        ctx.establishment_id,
        ctx.credential_id,
        ctx.idempotency_key,
        ctx.now_ms(),
    )
    .await?
    {
        if !constant_time_eq(&stored.request_hash, ctx.request_hash) {
            return Err(AppError::Validation("connect.error.idempotency_mismatch"));
        }
        return Ok(Ok(IdempotentOutcome::from_stored(
            stored.status_code,
            stored.response_body,
        )?));
    }

    if let Err(wait) = check_publish_limit() {
        return Ok(Err(wait));
    }

    authorize_with_catalog(
        pool,
        catalog,
        enforcement,
        ctx.establishment_id,
        MemberRole::Owner,
        Operation::PublishMenu,
        billing_date(ctx.now),
    )
    .await?
    .map_err(|denial| denial.into_error())?;

    let canonical_origin =
        active_canonical_origin(pool, catalog, enforcement, ctx.establishment_id).await?;
    let published = publish_establishment_with_canonical(
        pool,
        config,
        publish_locks,
        crate::domain::audit::AuditScope::with_actor(
            ctx.establishment_id,
            crate::domain::audit::Actor::integration(),
        ),
        canonical_origin.as_deref(),
    )
    .await?;

    let body = json!({
        "published": true,
        "version": published.version,
        "html_bytes": published.html_bytes,
        "asset_count": published.asset_count,
        "duration_ms": published.duration_ms,
    })
    .to_string();
    let outcome = IdempotentOutcome::json(StatusCode::OK, body);
    let outcome = save_publish_outcome(pool, ctx, outcome).await?;
    Ok(Ok(outcome))
}

/// Re-checks idempotency inside `BEGIN IMMEDIATE` so a concurrent write on another route using
/// the same key yields `422` (mismatch) or replays instead of failing with a unique violation.
async fn save_publish_outcome(
    pool: &SqlitePool,
    ctx: &WriteContext<'_>,
    outcome: IdempotentOutcome,
) -> AppResult<IdempotentOutcome> {
    let mut tx = begin_immediate(pool).await?;
    if let Some(replayed) = check_in(&mut tx, ctx).await? {
        tx.commit().await?;
        return Ok(replayed);
    }
    save_if_final_in(&mut tx, ctx, &outcome).await?;
    tx.commit().await?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use tempfile::TempDir;

    use super::*;
    use crate::config::DbSynchronous;
    use crate::i18n::Locale;
    use crate::infrastructure::database::queries::connect_idempotency::NewIdempotencyRecord;
    use crate::infrastructure::database::{MIGRATOR, open_pool_at};

    #[tokio::test]
    async fn save_publish_outcome_returns_422_or_replay_when_key_already_exists() {
        let dir = TempDir::new().unwrap();
        let pool = open_pool_at(&dir.path().join("pub.sqlite"), 2, DbSynchronous::Full)
            .await
            .unwrap();
        MIGRATOR.run(&pool).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO establishments (id, slug, name, created_at, updated_at)
             VALUES ('e1', 'e1', 'E1', '2026-12-26', '2026-12-26');
             INSERT INTO connect_credentials (id, establishment_id, label, prefix, secret_hash, last4, created_at)
             VALUES ('c1', 'e1', 'L', 'qrc_test12345678', '0000000000000000000000000000000000000000000000000000000000000000', '1234', '2026-12-26');",
        )
        .execute(&pool)
        .await
        .unwrap();

        let now = Utc::now();
        let other_hash = "1".repeat(64);
        let pub_hash = "2".repeat(64);
        connect_idempotency::save(
            &pool,
            &NewIdempotencyRecord {
                establishment_id: "e1",
                credential_id: "c1",
                idempotency_key: "shared-k",
                request_hash: &other_hash,
                status_code: 201,
                response_body: r#"{"id":"p1"}"#,
                created_at_ms: now.timestamp_millis(),
                expires_at_ms: (now + chrono::Duration::days(7)).timestamp_millis(),
            },
        )
        .await
        .unwrap();

        let ctx_mismatch = WriteContext {
            establishment_id: "e1",
            credential_id: "c1",
            idempotency_key: "shared-k",
            request_hash: &pub_hash,
            locale: Locale::PtBr,
            request_id: "req-1",
            now,
        };
        let err = save_publish_outcome(
            &pool,
            &ctx_mismatch,
            IdempotentOutcome::json(StatusCode::OK, r#"{"published":true}"#.into()),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err.i18n_key(), "connect.error.idempotency_mismatch");

        let ctx_same = WriteContext {
            request_hash: &other_hash,
            ..ctx_mismatch
        };
        let replayed = save_publish_outcome(
            &pool,
            &ctx_same,
            IdempotentOutcome::json(StatusCode::OK, r#"{"published":true}"#.into()),
        )
        .await
        .unwrap();
        assert!(replayed.replayed);
        assert_eq!(replayed.status, StatusCode::CREATED);
        assert_eq!(replayed.body, r#"{"id":"p1"}"#);
    }
}
