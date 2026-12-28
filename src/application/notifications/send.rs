//! Bounded per-provider Web Push sender outside any write transaction.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval};
use uuid::Uuid;

use super::prepare::{OutgoingNotice, PreparedSend, prepare_send};
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::notifications::{MAX_IN_FLIGHT_PER_PROVIDER, MAX_IN_FLIGHT_TOTAL, PushProvider};
use crate::error::AppResult;
use crate::infrastructure::database::queries::notification_queue::{
    self, GoneTarget, QueuedNotice,
};
use crate::infrastructure::web_push::{DeliveryResult, PushSubscription, WebPushSender};

pub use super::prepare::OutgoingNotice as Outgoing;

const POLL_INTERVAL: Duration = Duration::from_millis(500);

fn provider_index(p: PushProvider) -> usize {
    match p {
        PushProvider::Google => 0,
        PushProvider::Mozilla => 1,
        PushProvider::Apple => 2,
        PushProvider::Windows => 3,
    }
}

/// Long-running sender loop: keeps up to 16 sends in flight (at most 4 per push provider and
/// 3 per establishment). A slow provider never stalls the remaining providers.
pub async fn run(pool: &SqlitePool, sender: Arc<WebPushSender>, enforcement: Enforcement) {
    let catalog = crate::domain::commercial::catalog();
    let mut in_flight = [0usize; 4];
    let mut tasks: JoinSet<PushProvider> = JoinSet::new();
    let mut poll = interval(POLL_INTERVAL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                match done {
                    Ok(provider) => {
                        let idx = provider_index(provider);
                        in_flight[idx] = in_flight[idx].saturating_sub(1);
                    }
                    Err(error) => {
                        tracing::error!(%error, "Phone notification send task panicked");
                    }
                }
            }
            _ = poll.tick() => {}
        }

        let now = Utc::now();
        let sender = sender.clone();
        if let Err(error) = start_due(
            pool,
            catalog,
            enforcement,
            now,
            true,
            &mut in_flight,
            &mut tasks,
            move |notice, subscription| {
                let sender = sender.clone();
                async move {
                    let body = notice.body.to_string().into_bytes();
                    sender
                        .send_with_urgency(
                            &subscription,
                            &notice.tag,
                            body,
                            notice.ttl_seconds,
                            notice.urgency,
                        )
                        .await
                }
            },
        )
        .await
        {
            tracing::warn!(%error, "Phone notification claim cycle failed");
        }
    }
}

/// Runs one bounded claim-and-send round and waits for all claimed sends to complete.
/// Tests use this entry point with a fake sender and an injected clock.
pub async fn deliver_pending<F, Fut>(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    now: DateTime<Utc>,
    send: F,
) -> AppResult<usize>
where
    F: Fn(OutgoingNotice) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = DeliveryResult> + Send + 'static,
{
    let mut in_flight = [0usize; 4];
    let mut tasks = JoinSet::new();
    let count = start_due(
        pool,
        catalog,
        enforcement,
        now,
        false,
        &mut in_flight,
        &mut tasks,
        move |notice, _subscription| {
            let send = send.clone();
            async move { send(notice).await }
        },
    )
    .await?;
    while let Some(done) = tasks.join_next().await {
        if let Err(error) = done {
            tracing::error!(%error, "Phone notification test task failed");
        }
    }
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
async fn start_due<F, Fut>(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    now: DateTime<Utc>,
    use_live_clock_on_record: bool,
    in_flight: &mut [usize; 4],
    tasks: &mut JoinSet<PushProvider>,
    send: F,
) -> AppResult<usize>
where
    F: Fn(OutgoingNotice, PushSubscription) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = DeliveryResult> + Send + 'static,
{
    let total_busy: usize = in_flight.iter().sum();
    let total_free = MAX_IN_FLIGHT_TOTAL.saturating_sub(total_busy);
    if total_free == 0 {
        return Ok(0);
    }

    let mut open_providers = Vec::with_capacity(4);
    let mut provider_limits = Vec::with_capacity(4);
    for provider in PushProvider::ALL {
        let free = MAX_IN_FLIGHT_PER_PROVIDER.saturating_sub(in_flight[provider_index(provider)]);
        if free > 0 {
            open_providers.push(provider);
            provider_limits.push((provider, free));
        }
    }
    let now_unix = now.timestamp();
    if !notification_queue::has_due(pool, now_unix, &open_providers).await? {
        return Ok(0);
    }

    let lease_token = Uuid::now_v7().to_string();
    let claimed =
        notification_queue::claim_batch(pool, &provider_limits, total_free, now_unix, &lease_token)
            .await?;
    let count = claimed.len();

    for notice in claimed {
        let Some(provider) = PushProvider::parse(&notice.provider) else {
            let _ = notification_queue::finish_skipped(pool, &notice, &lease_token, now_unix).await;
            continue;
        };
        in_flight[provider_index(provider)] += 1;
        let pool = pool.clone();
        let catalog = catalog.clone();
        let lease_token = lease_token.clone();
        let send = send.clone();
        tasks.spawn(async move {
            let res = deliver_one(
                &pool,
                &catalog,
                enforcement,
                notice,
                &lease_token,
                now,
                use_live_clock_on_record,
                send,
            )
            .await;
            if let Err(error) = res {
                tracing::warn!(%error, "Phone notification delivery failed");
            }
            provider
        });
    }
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
async fn deliver_one<F, Fut>(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    notice: QueuedNotice,
    lease_token: &str,
    now: DateTime<Utc>,
    use_live_clock_on_record: bool,
    send: F,
) -> AppResult<()>
where
    F: Fn(OutgoingNotice, PushSubscription) -> Fut,
    Fut: Future<Output = DeliveryResult>,
{
    let now_unix = now.timestamp();
    if notice.expires_at <= now_unix {
        notification_queue::finish_skipped(pool, &notice, lease_token, now_unix).await?;
        return Ok(());
    }
    let prepared = prepare_send(pool, catalog, enforcement, &notice, now).await?;
    match prepared {
        PreparedSend::Skip => {
            let finished_unix = if use_live_clock_on_record {
                Utc::now().timestamp()
            } else {
                now_unix
            };
            notification_queue::finish_skipped(pool, &notice, lease_token, finished_unix).await?;
        }
        PreparedSend::Send {
            outgoing,
            subscription,
            gone_account_id,
        } => {
            let p256dh = subscription.public_key().to_owned();
            let auth_secret = subscription.auth_secret().to_owned();
            let result = send(outgoing, *subscription).await;
            let finished_unix = if use_live_clock_on_record {
                Utc::now().timestamp()
            } else {
                now_unix
            };
            let gone = (result == DeliveryResult::Gone).then(|| GoneTarget {
                account_id: gone_account_id.as_deref(),
                p256dh: &p256dh,
                auth_secret: &auth_secret,
            });
            notification_queue::record_result(
                pool,
                &notice,
                lease_token,
                result,
                gone,
                finished_unix,
            )
            .await?;
        }
    }
    Ok(())
}
