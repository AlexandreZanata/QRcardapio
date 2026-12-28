//! Daily producer of `SubscriptionExpired` facts. Never suspends, unpublishes, or alters access.

use chrono::NaiveDate;
use serde_json::json;
use sqlx::SqlitePool;

use crate::application::entitlements::Enforcement;
use crate::domain::commercial::CommercialCatalog;
use crate::domain::events::{EventType, NewEvent};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;
use crate::infrastructure::database::queries::{domain_events, subscription_expiry};

/// Emits `SubscriptionExpired` once per contract whose paid coverage (plus the grace, at least one
/// day, while the subscription renews) ended within the last 7 days without a replacement covering
/// the same day or later.
/// Failures on individual contracts are logged and skipped so other contracts continue.
pub async fn emit_expired_subscriptions(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    today: NaiveDate,
) -> AppResult<usize> {
    let Enforcement::Enforced { environment } = enforcement else {
        return Ok(0);
    };
    let grace_days = catalog.payment_grace_days;
    let candidates =
        subscription_expiry::list_expired_candidates(pool, environment, today, grace_days).await?;
    let mut emitted = 0usize;

    for candidate in candidates {
        // Check on the pool first so daily runs with nothing new open no write transactions.
        match subscription_expiry::has_event_at_or_after(
            pool,
            &candidate.contract_id,
            candidate.ended_on,
        )
        .await
        {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, contract_id = %candidate.contract_id, "subscription expiry check failed");
                continue;
            }
        }

        let res: AppResult<bool> = async {
            let mut tx = begin_immediate(pool).await?;
            let Some(live) = subscription_expiry::recheck_candidate_in(
                &mut tx,
                environment,
                &candidate.contract_id,
                today,
                grace_days,
            )
            .await?
            else {
                tx.commit().await?;
                return Ok(false);
            };
            if subscription_expiry::has_event_at_or_after_in(
                &mut tx,
                &live.contract_id,
                live.ended_on,
            )
            .await?
            {
                tx.commit().await?;
                return Ok(false);
            }
            let event = NewEvent::new(
                EventType::SubscriptionExpired,
                &live.establishment_id,
                &live.contract_id,
                json!({
                    "contract_id": live.contract_id,
                    "ended_on": live.ended_on.to_string(),
                }),
            )
            .deduplicated(format!(
                "SubscriptionExpired:{}:{}",
                live.contract_id, live.ended_on
            ));
            let inserted = domain_events::append(&mut tx, &event).await?;
            tx.commit().await?;
            Ok(inserted)
        }
        .await;

        match res {
            Ok(true) => emitted += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, contract_id = %candidate.contract_id, "subscription expiry emit failed");
            }
        }
    }
    Ok(emitted)
}
