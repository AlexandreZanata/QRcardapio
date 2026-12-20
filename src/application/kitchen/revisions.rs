//! In-process per-station revision tracker for KDS conditional polling (`ETag`/`304`)
//! without hitting SQLite when a station board has not changed.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[derive(Clone, Default)]
pub struct KitchenRevisions {
    inner: Arc<RwLock<HashMap<(String, String), u64>>>,
}

impl KitchenRevisions {
    pub fn current(&self, establishment_id: &str, station_id: &str) -> u64 {
        let map = self.inner.read().unwrap_or_else(|e| e.into_inner());
        map.get(&(establishment_id.to_owned(), station_id.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    pub fn set(&self, establishment_id: &str, station_id: &str, revision: i64) {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry((establishment_id.to_owned(), station_id.to_owned()))
            .or_insert(0);
        let rev = revision.max(0) as u64;
        if rev > *entry {
            *entry = rev;
        }
    }

    pub fn bump(&self, establishment_id: &str, station_id: &str) -> u64 {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry((establishment_id.to_owned(), station_id.to_owned()))
            .or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }
}
