//! Read and retention helpers for the per-establishment audit log.

use chrono::Utc;
use sqlx::SqlitePool;

use crate::domain::audit::{AuditAction, AuditCursor};
use crate::domain::commerce::business_hours::zone;
use crate::error::AppResult;
use crate::infrastructure::database::queries::audit::{
    self, AuditActorOption, AuditEntryRow, AuditQuery,
};
use crate::infrastructure::database::queries::business_hours;

pub struct AuditPageFilter<'a> {
    pub action: Option<&'a str>,
    pub person: Option<&'a str>,
    pub before: Option<&'a str>,
}

pub struct AuditPageData {
    pub rows: Vec<AuditEntryRow>,
    pub next_cursor: Option<AuditCursor>,
    pub actors: Vec<AuditActorOption>,
    pub selected_action: Option<AuditAction>,
    pub selected_person: Option<String>,
    pub time_zone: String,
}

/// Loads one keyset page of audit entries from the last 180 days.
/// Unknown filter values (`type`, `person`, `before`) are safely ignored instead of failing.
pub async fn load_page(
    pool: &SqlitePool,
    est_id: &str,
    filter: AuditPageFilter<'_>,
) -> AppResult<AuditPageData> {
    let now_ms = Utc::now().timestamp_millis();
    let cutoff_ms = audit::retention_cutoff_ms(now_ms);
    let selected_action = filter.action.and_then(AuditAction::parse);
    let cursor = filter.before.and_then(AuditCursor::parse);

    let actors = audit::list_actors(pool, est_id, cutoff_ms).await?;
    let selected_person = match filter.person.map(str::trim).filter(|s| !s.is_empty()) {
        Some(person_id) if actors.iter().any(|a| a.account_id == person_id) => {
            Some(person_id.to_owned())
        }
        Some(person_id)
            if audit::actor_exists_for_est(pool, est_id, person_id, cutoff_ms).await? =>
        {
            Some(person_id.to_owned())
        }
        _ => None,
    };

    let (rows, next_cursor) = audit::list_page(
        pool,
        est_id,
        &AuditQuery {
            action: selected_action,
            actor_account_id: selected_person.as_deref(),
            cursor: cursor.as_ref(),
            cutoff_ms,
        },
    )
    .await?;

    let schedule = business_hours::load(pool, est_id).await?;
    let time_zone = if zone(&schedule.settings.time_zone).is_some() {
        schedule.settings.time_zone
    } else {
        "America/Sao_Paulo".to_owned()
    };

    Ok(AuditPageData {
        rows,
        next_cursor,
        actors,
        selected_action,
        selected_person,
        time_zone,
    })
}

pub async fn prune_expired(pool: &SqlitePool) -> AppResult<u64> {
    audit::prune_expired(pool, Utc::now().timestamp_millis()).await
}
