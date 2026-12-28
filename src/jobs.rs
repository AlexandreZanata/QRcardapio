//! Work the server repeats every minute: custom-domain routing and canonical URLs (ADR-018) and
//! the cleanup of courier positions (ADR-020).

use std::time::Duration;

use chrono::Utc;

use crate::app::AppState;
use crate::application::fleet::locations::sweep_locations;
use crate::application::publishing::reconcile_canonical_origins;
use crate::domain::billing::billing_now;

/// Runs until the task is aborted. The first run happens one minute after the start.
pub async fn run_every_minute(state: AppState) {
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    interval.tick().await;
    loop {
        interval.tick().await;
        run_once(&state).await;
    }
}

/// Each step logs its own failure, does not stop the others and is retried on the next run.
pub async fn run_once(state: &AppState) {
    refresh_custom_domains(state).await;
    match reconcile_canonical_origins(
        &state.pool,
        &state.config,
        &state.publish_locks,
        &state.commercial_catalog,
        state.billing.enforcement(),
    )
    .await
    {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "canonical URLs of live menus updated"),
        Err(error) => tracing::warn!(%error, "canonical URL update failed"),
    }
    if let Err(error) = sweep_locations(
        &state.pool,
        &state.courier_locations,
        Utc::now().timestamp(),
    )
    .await
    {
        tracing::warn!(%error, "courier location sweep failed");
    }
    if let Err(error) =
        crate::application::notifications::sweep::run_once(&state.pool, Utc::now()).await
    {
        tracing::warn!(%error, "phone notification sweep failed");
    }
}

pub async fn refresh_custom_domains(state: &AppState) {
    if let Err(error) = state
        .custom_domains
        .refresh(
            &state.pool,
            &state.commercial_catalog,
            state.billing.enforcement(),
            billing_now().date_naive(),
        )
        .await
    {
        tracing::warn!(%error, "custom domain host map refresh failed");
    }
}
