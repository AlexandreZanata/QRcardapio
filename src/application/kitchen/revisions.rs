//! In-process per-station and per-establishment dispatch revision tracker for KDS
//! conditional polling (`ETag`/`304`) without hitting SQLite when nothing changed.
//! Every write must advance `kitchen_stations.revision` in SQL first; memory mirrors
//! committed SQL revisions plus upcoming scheduled-ticket transition timestamps so
//! boards update as soon as a scheduled ticket enters "Mais tarde" or is released.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::error::AppResult;
use crate::infrastructure::database::queries::kitchen_dispatch;

/// Window before `release_at` during which scheduled tickets appear in "Mais tarde".
pub const UPCOMING_HORIZON_SECS: i64 = 6 * 3600;

#[derive(Default)]
struct ReleaseSchedule {
    /// Sorted unix timestamps (release_at and release_at - UPCOMING_HORIZON_SECS) strictly > watermark.
    pending: Vec<i64>,
    /// Monotonic watermark of the latest transition timestamp already reflected in the revision.
    watermark: i64,
}

impl ReleaseSchedule {
    fn watermark_at(&self, now_ts: i64) -> i64 {
        self.pending
            .iter()
            .copied()
            .filter(|&ts| ts <= now_ts)
            .max()
            .map_or(self.watermark, |due| self.watermark.max(due))
    }

    fn replace(&mut self, release_unix: &[i64], now_ts: i64) {
        let prev_due = self.watermark_at(now_ts);
        if prev_due > self.watermark {
            self.watermark = prev_due;
        }
        let mut transitions = Vec::with_capacity(release_unix.len() * 2);
        for &release_ts in release_unix {
            let horizon_ts = release_ts.saturating_sub(UPCOMING_HORIZON_SECS);
            if horizon_ts > self.watermark {
                transitions.push(horizon_ts);
            }
            if release_ts > self.watermark {
                transitions.push(release_ts);
            }
            if release_ts <= now_ts && release_ts > self.watermark {
                self.watermark = release_ts;
            } else if horizon_ts <= now_ts && horizon_ts > self.watermark {
                self.watermark = horizon_ts;
            }
        }
        transitions.retain(|&ts| ts > self.watermark);
        transitions.sort_unstable();
        transitions.dedup();
        self.pending = transitions;
    }
}

#[derive(Default)]
struct RevisionsState {
    stations: HashMap<(String, String), u64>,
    dispatch: HashMap<String, u64>,
    station_releases: HashMap<(String, String), ReleaseSchedule>,
    dispatch_releases: HashMap<String, ReleaseSchedule>,
}

#[derive(Clone)]
pub struct KitchenRevisions {
    boot: Arc<str>,
    inner: Arc<RwLock<RevisionsState>>,
}

impl Default for KitchenRevisions {
    fn default() -> Self {
        Self::new()
    }
}

impl KitchenRevisions {
    pub fn new() -> Self {
        let mut buf = [0u8; 8];
        if getrandom::fill(&mut buf).is_err() {
            buf.copy_from_slice(&uuid::Uuid::now_v7().as_bytes()[8..16]);
        }
        Self {
            boot: Arc::from(hex::encode(buf)),
            inner: Arc::new(RwLock::new(RevisionsState::default())),
        }
    }

    pub fn station_etag_prefix(&self) -> String {
        format!("krev-{}-", self.boot)
    }

    pub fn dispatch_etag_prefix(&self) -> String {
        format!("kdrev-{}-", self.boot)
    }

    pub fn station_etag(&self, revision: u64) -> String {
        format!("\"krev-{}-{revision}\"", self.boot)
    }

    pub fn dispatch_etag(&self, revision: u64) -> String {
        format!("\"kdrev-{}-{revision}\"", self.boot)
    }

    pub fn station_revision_token(
        &self,
        establishment_id: &str,
        station_id: &str,
        now_ts: i64,
    ) -> Option<String> {
        let state = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let key = (establishment_id.to_owned(), station_id.to_owned());
        let rev = *state.stations.get(&key)?;
        if rev == 0 {
            return None;
        }
        let wm = state
            .station_releases
            .get(&key)
            .map_or(0, |s| s.watermark_at(now_ts));
        Some(if wm == 0 {
            rev.to_string()
        } else {
            format!("{rev}-{wm}")
        })
    }

    pub fn station_etag_at(
        &self,
        establishment_id: &str,
        station_id: &str,
        now_ts: i64,
    ) -> Option<String> {
        let token = self.station_revision_token(establishment_id, station_id, now_ts)?;
        Some(format!("\"krev-{}-{token}\"", self.boot))
    }

    pub fn dispatch_revision_token(&self, establishment_id: &str, now_ts: i64) -> Option<String> {
        let state = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let rev = *state.dispatch.get(establishment_id)?;
        let wm = state
            .dispatch_releases
            .get(establishment_id)
            .map_or(0, |s| s.watermark_at(now_ts));
        Some(if wm == 0 {
            rev.to_string()
        } else {
            format!("{rev}-{wm}")
        })
    }

    pub fn dispatch_etag_at(&self, establishment_id: &str, now_ts: i64) -> Option<String> {
        let token = self.dispatch_revision_token(establishment_id, now_ts)?;
        Some(format!("\"kdrev-{}-{token}\"", self.boot))
    }

    pub fn current(&self, establishment_id: &str, station_id: &str) -> u64 {
        let state = self.inner.read().unwrap_or_else(|e| e.into_inner());
        state
            .stations
            .get(&(establishment_id.to_owned(), station_id.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    pub fn set(&self, establishment_id: &str, station_id: &str, revision: i64) {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let key = (establishment_id.to_owned(), station_id.to_owned());
        let prev = state.stations.get(&key).copied().unwrap_or(0);
        let rev = revision.max(0) as u64;
        if rev > prev {
            state.stations.insert(key, rev);
            let dispatch = state
                .dispatch
                .entry(establishment_id.to_owned())
                .or_insert(0);
            *dispatch = dispatch.saturating_add(rev - prev);
        }
    }

    pub fn set_station_releases(
        &self,
        establishment_id: &str,
        station_id: &str,
        release_unix: &[i64],
        now_ts: i64,
    ) {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        state
            .station_releases
            .entry((establishment_id.to_owned(), station_id.to_owned()))
            .or_default()
            .replace(release_unix, now_ts);
    }

    pub fn set_dispatch_releases(&self, establishment_id: &str, release_unix: &[i64], now_ts: i64) {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        state
            .dispatch_releases
            .entry(establishment_id.to_owned())
            .or_default()
            .replace(release_unix, now_ts);
    }

    pub fn replace_all_releases(
        &self,
        per_station: &HashMap<(String, String), Vec<i64>>,
        per_est: &HashMap<String, Vec<i64>>,
        now_ts: i64,
    ) {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let station_keys: Vec<_> = state
            .station_releases
            .keys()
            .chain(per_station.keys())
            .cloned()
            .collect();
        for key in station_keys {
            let times = per_station.get(&key).map_or(&[][..], Vec::as_slice);
            state
                .station_releases
                .entry(key)
                .or_default()
                .replace(times, now_ts);
        }
        let est_keys: Vec<_> = state
            .dispatch_releases
            .keys()
            .chain(per_est.keys())
            .cloned()
            .collect();
        for key in est_keys {
            let times = per_est.get(&key).map_or(&[][..], Vec::as_slice);
            state
                .dispatch_releases
                .entry(key)
                .or_default()
                .replace(times, now_ts);
        }
    }

    pub fn remove_station(&self, establishment_id: &str, station_id: &str) {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let key = (establishment_id.to_owned(), station_id.to_owned());
        state.stations.remove(&key);
        state.station_releases.remove(&key);
        let entry = state
            .dispatch
            .entry(establishment_id.to_owned())
            .or_insert(0);
        *entry = entry.saturating_add(1);
    }

    pub fn dispatch_current(&self, establishment_id: &str) -> Option<u64> {
        let state = self.inner.read().unwrap_or_else(|e| e.into_inner());
        state.dispatch.get(establishment_id).copied()
    }

    pub fn set_dispatch(&self, establishment_id: &str, revision: i64) -> u64 {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let rev = revision.max(0) as u64;
        let entry = state
            .dispatch
            .entry(establishment_id.to_owned())
            .or_insert(rev);
        if rev > *entry {
            *entry = rev;
        }
        *entry
    }
}

pub fn parse_release_timestamps(raw: &[String]) -> Vec<i64> {
    raw.iter()
        .filter_map(|iso| DateTime::parse_from_rfc3339(iso).ok())
        .map(|dt| dt.timestamp())
        .collect()
}

/// Refreshes in-memory station, dispatch, and scheduled-ticket release revisions from SQLite
/// after an outbox worker batch committed changes.
pub async fn refresh_from_db(pool: &SqlitePool, revisions: &KitchenRevisions) -> AppResult<()> {
    refresh_from_db_at(pool, revisions, Utc::now()).await
}

/// Same as [`refresh_from_db`], using an explicit instant so tests can advance the clock cleanly.
pub async fn refresh_from_db_at(
    pool: &SqlitePool,
    revisions: &KitchenRevisions,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let rows = kitchen_dispatch::list_all_station_revisions(pool).await?;
    for (est_id, station_id, rev) in rows {
        revisions.set(&est_id, &station_id, rev);
    }
    let now_iso = crate::domain::delivery::schedule::normalize_slot_utc(now);
    let releases = kitchen_dispatch::list_all_ticket_releases(pool, &now_iso).await?;
    let mut per_station: HashMap<(String, String), Vec<i64>> = HashMap::new();
    let mut per_est: HashMap<String, Vec<i64>> = HashMap::new();
    for (est_id, station_id, iso) in releases {
        if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
            let ts = dt.timestamp();
            per_station
                .entry((est_id.clone(), station_id))
                .or_default()
                .push(ts);
            per_est.entry(est_id).or_default().push(ts);
        }
    }
    revisions.replace_all_releases(&per_station, &per_est, now.timestamp());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etag_changes_at_horizon_and_release_without_db_queries() {
        let rev = KitchenRevisions::new();
        rev.set("est", "st", 5);
        let release_ts = 1_798_300_000_i64;
        let horizon_ts = release_ts - UPCOMING_HORIZON_SECS;
        rev.set_station_releases("est", "st", &[release_ts], horizon_ts - 60);

        let before = rev.station_etag_at("est", "st", horizon_ts - 1).unwrap();
        let at_horizon = rev.station_etag_at("est", "st", horizon_ts).unwrap();
        let between = rev.station_etag_at("est", "st", release_ts - 1).unwrap();
        let at_release = rev.station_etag_at("est", "st", release_ts).unwrap();

        assert_ne!(before, at_horizon);
        assert_eq!(at_horizon, between);
        assert_ne!(at_horizon, at_release);

        // Once the DB reload refreshes releases at release_ts, the ETag stays stable.
        rev.set_station_releases("est", "st", &[release_ts], release_ts);
        let after_refresh = rev.station_etag_at("est", "st", release_ts + 10).unwrap();
        assert_eq!(at_release, after_refresh);
    }
}
