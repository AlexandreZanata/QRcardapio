//! Bounded per-provider Web Push sender outside any write transaction.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use tokio::task::{self, JoinSet};
use tokio::time::{MissedTickBehavior, interval};
use uuid::Uuid;

use super::prepare::{OutgoingNotice, PreparedSend, prepare_send};
use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::notifications::{MAX_IN_FLIGHT_PER_PROVIDER, MAX_IN_FLIGHT_TOTAL, PushProvider};
use crate::error::AppResult;
use crate::infrastructure::database::queries::notification_claims::{
    self, GoneTarget, QueuedNotice,
};
use crate::infrastructure::web_push::{DeliveryResult, PushSubscription, WebPushSender};

pub use super::prepare::OutgoingNotice as Outgoing;

const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Sends that are running, by task. A slot is freed when its task ends in any way, a panic too.
#[derive(Default)]
struct Sends {
    tasks: JoinSet<()>,
    providers: HashMap<task::Id, PushProvider>,
}

impl Sends {
    fn free_slots(&self, provider: PushProvider) -> usize {
        let busy = self.providers.values().filter(|p| **p == provider).count();
        MAX_IN_FLIGHT_PER_PROVIDER.saturating_sub(busy)
    }

    fn free_total(&self) -> usize {
        MAX_IN_FLIGHT_TOTAL.saturating_sub(self.providers.len())
    }

    fn start(&mut self, provider: PushProvider, send: impl Future<Output = ()> + Send + 'static) {
        let task = self.tasks.spawn(send);
        self.providers.insert(task.id(), provider);
    }

    /// Waits for the next send to end. `false` when none is running.
    async fn finish_one(&mut self) -> bool {
        let Some(done) = self.tasks.join_next_with_id().await else {
            return false;
        };
        let id = match done {
            Ok((id, ())) => id,
            Err(error) => {
                tracing::error!(%error, "Phone notification send task failed");
                error.id()
            }
        };
        self.providers.remove(&id);
        true
    }
}

/// Long-running sender loop: keeps up to 16 sends in flight (at most 4 per push provider and
/// 3 per establishment). A slow provider never stalls the remaining providers.
pub async fn run(pool: &SqlitePool, sender: Arc<WebPushSender>, enforcement: Enforcement) {
    let catalog = crate::domain::commercial::catalog();
    run_with(pool, catalog, enforcement, move |notice, subscription| {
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
    })
    .await;
}

/// The loop of `run` with any sender. Never returns. Tests use it with a fake sender.
pub async fn run_with<F, Fut>(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    send: F,
) where
    F: Fn(OutgoingNotice, PushSubscription) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = DeliveryResult> + Send + 'static,
{
    let mut sends = Sends::default();
    let mut poll = interval(POLL_INTERVAL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = sends.finish_one(), if !sends.tasks.is_empty() => {}
            _ = poll.tick() => {}
        }
        if let Err(error) = start_due(
            pool,
            catalog,
            enforcement,
            Utc::now(),
            true,
            &mut sends,
            send.clone(),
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
    let mut sends = Sends::default();
    let count = start_due(
        pool,
        catalog,
        enforcement,
        now,
        false,
        &mut sends,
        move |notice, _subscription| {
            let send = send.clone();
            async move { send(notice).await }
        },
    )
    .await?;
    while sends.finish_one().await {}
    Ok(count)
}

async fn start_due<F, Fut>(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    now: DateTime<Utc>,
    use_live_clock_on_record: bool,
    sends: &mut Sends,
    send: F,
) -> AppResult<usize>
where
    F: Fn(OutgoingNotice, PushSubscription) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = DeliveryResult> + Send + 'static,
{
    let total_free = sends.free_total();
    if total_free == 0 {
        return Ok(0);
    }
    let provider_limits: Vec<(PushProvider, usize)> = PushProvider::ALL
        .into_iter()
        .map(|provider| (provider, sends.free_slots(provider)))
        .filter(|(_, free)| *free > 0)
        .collect();
    let open_providers: Vec<PushProvider> = provider_limits.iter().map(|(p, _)| *p).collect();
    let now_unix = now.timestamp();
    if !notification_claims::has_due(pool, now_unix, &open_providers).await? {
        return Ok(0);
    }

    let lease_token = Uuid::now_v7().to_string();
    let claimed = notification_claims::claim_batch(
        pool,
        &provider_limits,
        total_free,
        now_unix,
        &lease_token,
    )
    .await?;
    let count = claimed.len();

    for notice in claimed {
        let Some(provider) = PushProvider::parse(&notice.provider) else {
            let _ =
                notification_claims::finish_skipped(pool, &notice, &lease_token, now_unix).await;
            continue;
        };
        let pool = pool.clone();
        let catalog = catalog.clone();
        let lease_token = lease_token.clone();
        let send = send.clone();
        sends.start(provider, async move {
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
        notification_claims::finish_skipped(pool, &notice, lease_token, now_unix).await?;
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
            notification_claims::finish_skipped(pool, &notice, lease_token, finished_unix).await?;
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
            notification_claims::record_result(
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
