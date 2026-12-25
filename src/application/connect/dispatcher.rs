//! Sends queued QR Connect webhook deliveries over HTTP, outside any database transaction.

use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use tokio::task::{JoinError, JoinSet};
use tokio::time::{MissedTickBehavior, interval};
use uuid::Uuid;

use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::domain::billing::billing_date;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::connect::{MAX_DELIVERY_ATTEMPTS, webhook_retry_backoff_ms};
use crate::domain::entitlements::Capability;
use crate::error::AppResult;
use crate::infrastructure::connect::webhook_sender::OutboundWebhook;
use crate::infrastructure::connect::{WebhookDeliveryOutcome, WebhookSender};
use crate::infrastructure::database::queries::connect_deliveries;
use crate::infrastructure::database::queries::connect_delivery_claims::{
    ClaimedDelivery, claim_due_batch, has_claimable, release_paused,
};

const MAX_CONCURRENT_SENDS: usize = 8;
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Longer than one send: 3 s of DNS plus the 10 s request deadline.
const LEASE_DURATION_MS: i64 = 30_000;
const PAUSED_RETRY_MS: i64 = 300_000;

/// Keeps up to `MAX_CONCURRENT_SENDS` deliveries running. Each one frees its slot when it ends and
/// starts the next claim, so a slow endpoint never holds back the others.
pub async fn run(
    pool: &SqlitePool,
    sender: &WebhookSender,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
) {
    let mut sends = JoinSet::new();
    let mut poll = interval(POLL_INTERVAL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Some(ended) = sends.join_next() => report_panic(ended),
            _ = poll.tick() => {}
        }
        let now = Utc::now();
        if let Err(error) = start_due(
            pool,
            sender,
            commercial_catalog,
            enforcement,
            now,
            &mut sends,
        )
        .await
        {
            tracing::warn!(%error, "QR Connect webhook claim failed");
        }
    }
}

/// Sends the deliveries due at `now` and waits for all of them. Tests use it to control time.
pub async fn deliver_pending_with_catalog(
    pool: &SqlitePool,
    sender: &WebhookSender,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    now: DateTime<Utc>,
) -> AppResult<usize> {
    let mut sends = JoinSet::new();
    let claimed = start_due(
        pool,
        sender,
        commercial_catalog,
        enforcement,
        now,
        &mut sends,
    )
    .await?;
    while let Some(ended) = sends.join_next().await {
        report_panic(ended);
    }
    Ok(claimed)
}

/// Claims due deliveries for the free slots and starts one task for each allowed delivery.
async fn start_due(
    pool: &SqlitePool,
    sender: &WebhookSender,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    now: DateTime<Utc>,
    sends: &mut JoinSet<()>,
) -> AppResult<usize> {
    let now_ms = now.timestamp_millis();
    let free = MAX_CONCURRENT_SENDS.saturating_sub(sends.len());
    if free == 0 || !has_claimable(pool, now_ms).await? {
        return Ok(0);
    }
    let lease_token = Uuid::now_v7().to_string();
    let claimed =
        claim_due_batch(pool, now_ms, &lease_token, LEASE_DURATION_MS, free as i64).await?;
    let count = claimed.len();
    for item in claimed {
        // A failure here leaves the row leased. It is claimed again when the lease ends.
        match may_send(pool, commercial_catalog, enforcement, &item, now).await {
            Ok(true) => {
                sends.spawn(deliver(
                    pool.clone(),
                    sender.clone(),
                    item,
                    lease_token.clone(),
                    now,
                ));
            }
            Ok(false) => {
                let retry_at_ms = now_ms.saturating_add(PAUSED_RETRY_MS);
                release_paused(
                    pool,
                    &item.establishment_id,
                    &item.id,
                    &lease_token,
                    retry_at_ms,
                )
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, delivery_id = %item.id, "QR Connect webhook pause failed");
                });
            }
            Err(error) => {
                tracing::warn!(%error, delivery_id = %item.id, "QR Connect webhook access check failed");
            }
        }
    }
    Ok(count)
}

async fn may_send(
    pool: &SqlitePool,
    commercial_catalog: &CommercialCatalog,
    enforcement: Enforcement,
    item: &ClaimedDelivery,
    now: DateTime<Utc>,
) -> AppResult<bool> {
    let decision = resolve_capability_with_catalog(
        pool,
        commercial_catalog,
        enforcement,
        &item.establishment_id,
        Capability::ConnectWebhookManage,
        billing_date(now),
    )
    .await?;
    Ok(decision.is_allowed())
}

async fn deliver(
    pool: SqlitePool,
    sender: WebhookSender,
    item: ClaimedDelivery,
    lease_token: String,
    now: DateTime<Utc>,
) {
    let previous_secret_version = item.previous_secret_version.filter(|_| {
        item.previous_secret_expires_at_ms
            .is_some_and(|expires_at| expires_at > now.timestamp_millis())
    });
    let outcome = sender
        .send(OutboundWebhook {
            delivery_id: &item.id,
            event_type: &item.event_type,
            url: &item.url,
            establishment_id: &item.establishment_id,
            endpoint_id: &item.endpoint_id,
            secret_version: item.secret_version,
            previous_secret_version,
            timestamp: now.timestamp(),
            body: item.envelope_json.as_bytes(),
        })
        .await;
    // Backoff and delivery time count from this response, not from the claim.
    if let Err(error) = record(&pool, &item, &lease_token, outcome, Utc::now()).await {
        tracing::warn!(%error, delivery_id = %item.id, "QR Connect webhook result was not saved");
    }
}

async fn record(
    pool: &SqlitePool,
    item: &ClaimedDelivery,
    lease_token: &str,
    outcome: WebhookDeliveryOutcome,
    finished_at: DateTime<Utc>,
) -> AppResult<()> {
    let finished_ms = finished_at.timestamp_millis();
    let finished = finished_at.to_rfc3339();
    let (dead_letter, next_at_ms, status_code, error_code) = match outcome {
        WebhookDeliveryOutcome::Delivered { status_code } => {
            return connect_deliveries::mark_delivered(
                pool,
                &item.establishment_id,
                &item.endpoint_id,
                &item.id,
                lease_token,
                status_code,
                &finished,
            )
            .await;
        }
        WebhookDeliveryOutcome::SsrfBlocked { error_code } => (true, finished_ms, None, error_code),
        WebhookDeliveryOutcome::RetryableFailure {
            status_code,
            error_code,
        } => {
            let attempts = item.attempts.saturating_add(1);
            let next_at_ms =
                finished_ms.saturating_add(webhook_retry_backoff_ms(item.event_seq, attempts));
            let dead_letter =
                attempts >= MAX_DELIVERY_ATTEMPTS || next_at_ms >= item.first_attempt_deadline_ms;
            (dead_letter, next_at_ms, status_code, error_code)
        }
    };
    connect_deliveries::mark_failed(
        pool,
        &item.establishment_id,
        &item.endpoint_id,
        &item.id,
        lease_token,
        dead_letter,
        next_at_ms,
        status_code,
        error_code,
        &finished,
    )
    .await
}

fn report_panic(ended: Result<(), JoinError>) {
    if let Err(error) = ended {
        tracing::error!(%error, "QR Connect webhook send task failed");
    }
}
