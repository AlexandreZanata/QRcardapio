//! Background runner that executes queued QR Connect automation runs safely.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{Acquire, SqliteConnection, SqlitePool};
use tokio::time::{MissedTickBehavior, interval};

use super::recipes::{RecipeOutcome, execute_recipe_in};
use crate::application::entitlements::{
    Enforcement, authorize_existing_with_catalog, resolve_capability_with_catalog,
};
use crate::domain::billing::billing_date;
use crate::domain::commerce::order::OrderChannel;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::automations::{
    AutomationRecipe, MAX_RUN_ATTEMPTS, RunReason, RunStatus, STALENESS_WINDOW_MS,
    is_auto_acceptable_order, is_auto_completable_pickup, retry_backoff_ms,
};
use crate::domain::entitlements::{Capability, MemberRole, Operation, OperationalStatus};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::commerce_writes;
use crate::infrastructure::database::queries::{
    connect_automations::{self, DueRunCandidate},
    entitlements as ent_queries, orders,
};
use crate::infrastructure::events::dispatcher::notify_committed;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const BATCH_SIZE: i64 = 16;

#[derive(Clone)]
pub struct RunnerCtx {
    pub catalog: Arc<CommercialCatalog>,
    pub enforcement: Enforcement,
    pub webhook_key_present: bool,
}

pub async fn run(pool: &SqlitePool, ctx: RunnerCtx) {
    let mut tick = interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if let Err(error) = run_due(pool, &ctx, Utc::now).await {
            tracing::warn!(%error, "QR Connect automation runner cycle failed");
        }
    }
}

/// Executes one batch of due automation runs. Runs a read-only query first so an idle server
/// never takes the SQLite write lock. `clock` is called after `commerce_writes::begin`.
pub async fn run_due(
    pool: &SqlitePool,
    ctx: &RunnerCtx,
    clock: impl Fn() -> DateTime<Utc>,
) -> AppResult<usize> {
    let candidates =
        connect_automations::due_runs(pool, clock().timestamp_millis(), BATCH_SIZE).await?;
    if candidates.is_empty() {
        return Ok(0);
    }
    let mut processed = 0;
    for candidate in candidates {
        match execute_one(pool, ctx, &candidate, &clock).await {
            Ok(true) => processed += 1,
            Ok(false) => (),
            Err(error) => {
                tracing::warn!(
                    run_id = %candidate.id,
                    %error,
                    "QR Connect automation run failed; scheduling retry"
                );
                if let Err(record_err) = record_failure(pool, &candidate, &clock).await {
                    tracing::warn!(
                        run_id = %candidate.id,
                        error = %record_err,
                        "Failed to record QR Connect automation failure"
                    );
                }
            }
        }
    }
    Ok(processed)
}

async fn check_access_before_tx(
    pool: &SqlitePool,
    ctx: &RunnerCtx,
    est_id: &str,
    recipe: AutomationRecipe,
    order_id: &str,
    now: DateTime<Utc>,
) -> AppResult<Option<RunReason>> {
    let op_status = ent_queries::operational_status(pool, est_id).await?;
    if OperationalStatus::parse(&op_status) != Some(OperationalStatus::Active) {
        return Ok(Some(RunReason::AccessDenied));
    }
    let today = billing_date(now);
    let connect_ok = resolve_capability_with_catalog(
        pool,
        &ctx.catalog,
        ctx.enforcement,
        est_id,
        Capability::ConnectApiUse,
        today,
    )
    .await?
    .is_allowed();
    if !connect_ok {
        return Ok(Some(RunReason::AccessDenied));
    }
    if recipe.requires_webhook_manage() {
        let wh_ok = resolve_capability_with_catalog(
            pool,
            &ctx.catalog,
            ctx.enforcement,
            est_id,
            Capability::ConnectWebhookManage,
            today,
        )
        .await?
        .is_allowed();
        return Ok((!wh_ok).then_some(RunReason::AccessDenied));
    }
    let Some(order) = orders::get(pool, est_id, order_id).await? else {
        return Ok(Some(RunReason::OrderChanged));
    };
    let supported = match recipe {
        AutomationRecipe::AcceptUpTo => is_auto_acceptable_order(&order),
        AutomationRecipe::CompletePickupOnPayment => is_auto_completable_pickup(&order),
        AutomationRecipe::WebhookAbove => true,
    };
    if !supported {
        return Ok(Some(RunReason::UnsupportedChannel));
    }
    let op = if order.channel == OrderChannel::External {
        Operation::ConnectOrderProgress
    } else {
        Operation::DeliveryOrderProgress
    };
    let auth = authorize_existing_with_catalog(
        pool,
        &ctx.catalog,
        ctx.enforcement,
        est_id,
        MemberRole::Owner,
        op,
        order.business_date,
        today,
    )
    .await?;
    Ok(auth.err().map(|_| RunReason::AccessDenied))
}

async fn skip_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    run_id: &str,
    reason: RunReason,
    attempts: i64,
    now_str: &str,
) -> AppResult<bool> {
    connect_automations::finish_run_in(
        conn,
        est_id,
        run_id,
        RunStatus::Skipped.as_str(),
        Some(reason.as_str()),
        attempts,
        now_str,
    )
    .await?;
    Ok(true)
}

async fn execute_one(
    pool: &SqlitePool,
    ctx: &RunnerCtx,
    candidate: &DueRunCandidate,
    clock: &impl Fn() -> DateTime<Utc>,
) -> AppResult<bool> {
    let mut read_conn = pool.acquire().await?;
    let Some(pre_run) = connect_automations::load_run_in(
        &mut read_conn,
        &candidate.establishment_id,
        &candidate.id,
    )
    .await?
    else {
        return Ok(false);
    };
    drop(read_conn);
    if pre_run.status != RunStatus::Pending.as_str() {
        return Ok(false);
    }
    let pre_auto = connect_automations::find_for_est(
        pool,
        &candidate.establishment_id,
        &candidate.automation_id,
    )
    .await?;
    let pre_denied = match pre_auto
        .as_ref()
        .filter(|a| a.enabled == 1)
        .and_then(|a| AutomationRecipe::parse(&a.recipe))
    {
        Some(recipe) => {
            check_access_before_tx(
                pool,
                ctx,
                &candidate.establishment_id,
                recipe,
                &pre_run.order_id,
                clock(),
            )
            .await?
        }
        None => Some(RunReason::AutomationOff),
    };

    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let now = clock();
    let now_ms = now.timestamp_millis();
    let now_str = now.to_rfc3339();
    let Some(run) =
        connect_automations::load_run_in(&mut tx, &candidate.establishment_id, &candidate.id)
            .await?
    else {
        tx.commit().await?;
        return Ok(false);
    };
    if run.status != RunStatus::Pending.as_str() {
        tx.commit().await?;
        return Ok(false);
    }
    let attempts = run.attempts.saturating_add(1);
    let automation =
        connect_automations::load_automation_in(&mut tx, &run.establishment_id, &run.automation_id)
            .await?;
    let skip_reason = match automation
        .as_ref()
        .filter(|a| a.enabled == 1)
        .and_then(|a| AutomationRecipe::parse(&a.recipe).map(|r| (a, r)))
    {
        None => Some(RunReason::AutomationOff),
        Some(_) if now_ms.saturating_sub(run.occurred_at_ms) > STALENESS_WINDOW_MS => {
            Some(RunReason::Stale)
        }
        Some(_) => pre_denied,
    };
    if let Some(reason) = skip_reason {
        let done = skip_in(
            &mut tx,
            &run.establishment_id,
            &run.id,
            reason,
            attempts,
            &now_str,
        )
        .await?;
        tx.commit().await?;
        return Ok(done);
    }
    let Some(automation) = automation else {
        tx.commit().await?;
        return Ok(false);
    };
    let Some(recipe) = AutomationRecipe::parse(&automation.recipe) else {
        tx.commit().await?;
        return Ok(false);
    };

    let mut sp = tx.begin().await?;
    match execute_recipe_in(
        &mut sp,
        &run,
        &automation,
        recipe,
        ctx.webhook_key_present,
        now,
    )
    .await
    {
        Ok(RecipeOutcome::Succeeded { notify_outbox }) => {
            sp.commit().await?;
            connect_automations::finish_run_in(
                &mut tx,
                &run.establishment_id,
                &run.id,
                RunStatus::Succeeded.as_str(),
                None,
                attempts,
                &now_str,
            )
            .await?;
            tx.commit().await?;
            if notify_outbox {
                notify_committed();
            }
            Ok(true)
        }
        Ok(RecipeOutcome::Skipped(reason)) => {
            sp.rollback().await?;
            skip_in(
                &mut tx,
                &run.establishment_id,
                &run.id,
                reason,
                attempts,
                &now_str,
            )
            .await?;
            tx.commit().await?;
            Ok(true)
        }
        Err(AppError::Conflict(_) | AppError::NotFound(_)) => {
            sp.rollback().await?;
            skip_in(
                &mut tx,
                &run.establishment_id,
                &run.id,
                RunReason::OrderChanged,
                attempts,
                &now_str,
            )
            .await?;
            tx.commit().await?;
            Ok(true)
        }
        Err(err) => {
            sp.rollback().await?;
            Err(err)
        }
    }
}

async fn record_failure(
    pool: &SqlitePool,
    candidate: &DueRunCandidate,
    clock: &impl Fn() -> DateTime<Utc>,
) -> AppResult<()> {
    let (_turn, mut tx) = commerce_writes::begin(pool).await?;
    let now = clock();
    let Some(run) =
        connect_automations::load_run_in(&mut tx, &candidate.establishment_id, &candidate.id)
            .await?
    else {
        tx.commit().await?;
        return Ok(());
    };
    if run.status != RunStatus::Pending.as_str() {
        tx.commit().await?;
        return Ok(());
    }
    let attempts = run.attempts.saturating_add(1);
    if attempts >= MAX_RUN_ATTEMPTS {
        connect_automations::finish_run_in(
            &mut tx,
            &run.establishment_id,
            &run.id,
            RunStatus::Failed.as_str(),
            Some(RunReason::InternalError.as_str()),
            attempts,
            &now.to_rfc3339(),
        )
        .await?;
    } else {
        let next_at = now
            .timestamp_millis()
            .saturating_add(retry_backoff_ms(attempts));
        connect_automations::retry_run_in(
            &mut tx,
            &run.establishment_id,
            &run.id,
            attempts,
            next_at,
            RunReason::InternalError.as_str(),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
