//! Ephemeral in-memory courier last-position store and privacy-guarded use cases (ADR-020).
//!
//! Coordinates never enter SQLite, WAL files, backups, exports, outbox events, or logs.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use serde::Serialize;
use sqlx::SqlitePool;

use crate::domain::fleet::location::{CourierCoordinates, LOCATION_TTL_SECS, MAX_STORED_LOCATIONS};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::queries::fleet_locations as queries;

#[derive(Debug, Clone)]
struct StoredPosition {
    courier_id: String,
    coords: CourierCoordinates,
    recorded_at_unix: i64,
    expires_at_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CourierLocationView {
    pub delivery_id: String,
    pub courier_id: String,
    pub latitude_e6: i32,
    pub longitude_e6: i32,
    pub accuracy_m: u32,
    pub recorded_at_unix: i64,
    pub expires_at_unix: i64,
}

impl CourierLocationView {
    pub fn display_text(&self) -> String {
        format!(
            "{}, {} (±{} m)",
            CourierCoordinates::format_decimal_e6(self.latitude_e6),
            CourierCoordinates::format_decimal_e6(self.longitude_e6),
            self.accuracy_m
        )
    }
}

/// Bounded in-memory map keyed by `(establishment_id, delivery_id)`. Keeps ONLY the last position.
#[derive(Clone, Default)]
pub struct CourierLocationStore(Arc<Mutex<HashMap<(String, String), StoredPosition>>>);

impl CourierLocationStore {
    pub fn set(
        &self,
        establishment_id: &str,
        delivery_id: &str,
        courier_id: &str,
        coords: CourierCoordinates,
        now_unix: i64,
    ) {
        let Ok(mut map) = self.0.lock() else {
            return;
        };
        map.retain(|_, pos| pos.expires_at_unix > now_unix);
        let key = (establishment_id.to_owned(), delivery_id.to_owned());
        if !map.contains_key(&key)
            && map.len() >= MAX_STORED_LOCATIONS
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, pos)| pos.recorded_at_unix)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(
            key,
            StoredPosition {
                courier_id: courier_id.to_owned(),
                coords,
                recorded_at_unix: now_unix,
                expires_at_unix: now_unix.saturating_add(LOCATION_TTL_SECS),
            },
        );
    }

    pub fn remove_delivery(&self, establishment_id: &str, delivery_id: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(&(establishment_id.to_owned(), delivery_id.to_owned()));
        }
    }

    pub fn remove_courier(&self, establishment_id: &str, courier_id: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.retain(|(est, _), pos| !(est == establishment_id && pos.courier_id == courier_id));
        }
    }

    pub fn prune_expired(&self, now_unix: i64) -> usize {
        let Ok(mut map) = self.0.lock() else {
            return 0;
        };
        let before = map.len();
        map.retain(|_, pos| pos.expires_at_unix > now_unix);
        before.saturating_sub(map.len())
    }

    /// Read-only lookup for a single `(establishment_id, delivery_id, courier_id)` triple.
    /// Never evicts other deliveries' positions.
    pub fn peek(
        &self,
        establishment_id: &str,
        delivery_id: &str,
        courier_id: &str,
        now_unix: i64,
    ) -> Option<CourierLocationView> {
        let map = self.0.lock().ok()?;
        let pos = map.get(&(establishment_id.to_owned(), delivery_id.to_owned()))?;
        if pos.expires_at_unix <= now_unix || pos.courier_id != courier_id {
            return None;
        }
        Some(CourierLocationView {
            delivery_id: delivery_id.to_owned(),
            courier_id: pos.courier_id.clone(),
            latitude_e6: pos.coords.latitude_e6,
            longitude_e6: pos.coords.longitude_e6,
            accuracy_m: pos.coords.accuracy_m,
            recorded_at_unix: pos.recorded_at_unix,
            expires_at_unix: pos.expires_at_unix,
        })
    }

    fn establishments(&self) -> HashSet<String> {
        self.0
            .lock()
            .map(|map| map.keys().map(|(est, _)| est.clone()).collect())
            .unwrap_or_default()
    }

    /// Returns only entries for `establishment_id` that are non-expired AND match an eligible
    /// `(delivery_id, courier_id)` pair; evicts stale entries immediately.
    pub fn snapshot_eligible(
        &self,
        establishment_id: &str,
        eligible: &HashSet<(String, String)>,
        now_unix: i64,
    ) -> HashMap<String, CourierLocationView> {
        let Ok(mut map) = self.0.lock() else {
            return HashMap::new();
        };
        map.retain(|(est, delivery_id), pos| {
            if pos.expires_at_unix <= now_unix {
                return false;
            }
            if est == establishment_id {
                eligible.contains(&(delivery_id.clone(), pos.courier_id.clone()))
            } else {
                true
            }
        });
        map.iter()
            .filter(|((est, _), _)| est == establishment_id)
            .map(|((_, delivery_id), pos)| {
                (
                    delivery_id.clone(),
                    CourierLocationView {
                        delivery_id: delivery_id.clone(),
                        courier_id: pos.courier_id.clone(),
                        latitude_e6: pos.coords.latitude_e6,
                        longitude_e6: pos.coords.longitude_e6,
                        accuracy_m: pos.coords.accuracy_m,
                        recorded_at_unix: pos.recorded_at_unix,
                        expires_at_unix: pos.expires_at_unix,
                    },
                )
            })
            .collect()
    }
}

pub async fn is_opted_in(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<bool> {
    queries::is_opted_in(pool, establishment_id, courier_id).await
}

pub async fn set_consent(
    pool: &SqlitePool,
    store: &CourierLocationStore,
    establishment_id: &str,
    courier_id: &str,
    opted_in: bool,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    queries::set_opted_in(pool, establishment_id, courier_id, opted_in, &now_iso).await?;
    if !opted_in {
        store.remove_courier(establishment_id, courier_id);
    }
    Ok(())
}

pub async fn is_customer_opted_in(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    queries::is_customer_opted_in(pool, establishment_id, courier_id, account_id).await
}

pub async fn set_customer_consent(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    account_id: &str,
    opted_in: bool,
) -> AppResult<()> {
    let now_iso = Utc::now().to_rfc3339();
    queries::set_customer_opted_in(
        pool,
        establishment_id,
        courier_id,
        account_id,
        opted_in,
        &now_iso,
    )
    .await
}

/// Keeps the courier's last position for every delivery assigned to them right now. The server
/// picks the deliveries, so a page left open by a previous courier cannot touch another entry.
pub async fn record_position(
    pool: &SqlitePool,
    store: &CourierLocationStore,
    establishment_id: &str,
    courier_id: &str,
    coords: CourierCoordinates,
    now_unix: i64,
) -> AppResult<()> {
    if !queries::is_opted_in(pool, establishment_id, courier_id).await? {
        store.remove_courier(establishment_id, courier_id);
        return Err(AppError::Forbidden(
            "courier_location.error.opt_in_required",
        ));
    }
    let active =
        queries::list_active_delivery_ids_for_courier(pool, establishment_id, courier_id).await?;
    if active.is_empty() {
        store.remove_courier(establishment_id, courier_id);
        return Err(AppError::NotFound(
            "courier_location.error.no_active_delivery",
        ));
    }
    for delivery_id in &active {
        store.set(establishment_id, delivery_id, courier_id, coords, now_unix);
    }
    Ok(())
}

/// Periodic cleanup: drops expired positions and those whose delivery ended or courier opted out
/// through a path that does not hold the store (outbox consumers), even if nobody opens the board.
pub async fn sweep_locations(
    pool: &SqlitePool,
    store: &CourierLocationStore,
    now_unix: i64,
) -> AppResult<()> {
    store.prune_expired(now_unix);
    for establishment_id in store.establishments() {
        active_locations_for_board(pool, store, &establishment_id, now_unix).await?;
    }
    Ok(())
}

pub async fn active_locations_for_board(
    pool: &SqlitePool,
    store: &CourierLocationStore,
    establishment_id: &str,
    now_unix: i64,
) -> AppResult<HashMap<String, CourierLocationView>> {
    let eligible: HashSet<(String, String)> =
        queries::list_eligible_active_deliveries(pool, establishment_id)
            .await?
            .into_iter()
            .collect();
    Ok(store.snapshot_eligible(establishment_id, &eligible, now_unix))
}
