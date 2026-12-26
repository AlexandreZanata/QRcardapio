//! In-process per-station and per-establishment dispatch revision tracker for KDS
//! conditional polling (`ETag`/`304`) without hitting SQLite when nothing changed.
//! Every write must advance `kitchen_stations.revision` in SQL first; memory only mirrors
//! committed SQL revisions and ETags include a random per-process boot prefix.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use sqlx::SqlitePool;

use crate::error::AppResult;
use crate::infrastructure::database::queries::kitchen_dispatch;

#[derive(Default)]
struct RevisionsState {
    stations: HashMap<(String, String), u64>,
    dispatch: HashMap<String, u64>,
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

    pub fn remove_station(&self, establishment_id: &str, station_id: &str) {
        let mut state = self.inner.write().unwrap_or_else(|e| e.into_inner());
        state
            .stations
            .remove(&(establishment_id.to_owned(), station_id.to_owned()));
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

/// Refreshes in-memory station (and derived dispatch) revisions from SQLite after
/// an outbox worker batch committed changes.
pub async fn refresh_from_db(pool: &SqlitePool, revisions: &KitchenRevisions) -> AppResult<()> {
    let rows = kitchen_dispatch::list_all_station_revisions(pool).await?;
    for (est_id, station_id, rev) in rows {
        revisions.set(&est_id, &station_id, rev);
    }
    Ok(())
}
