//! Bounded in-memory hostname -> slug map for zero-DB public custom-domain routing (ADR-018).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use chrono::{NaiveDate, Utc};
use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, resolve_capability_with_catalog};
use crate::domain::commercial::CommercialCatalog;
use crate::domain::entitlements::{Capability, OperationalStatus};
use crate::error::AppResult;
use crate::infrastructure::database::queries::{
    custom_domain_canonicals, custom_domains as queries, entitlements,
};

pub const MAX_HOST_MAP_ENTRIES: usize = 10_000;

/// Where a verified hostname leads.
#[derive(Debug, Clone)]
pub struct HostRoute {
    pub slug: String,
    /// `false` when unpublished, unentitled or suspended: the host only redirects to `/c/{slug}`.
    pub active: bool,
    /// Whether SQLite already records that this platform answers for the hostname.
    pub served: bool,
}

#[derive(Clone, Default)]
pub struct CustomDomainHostMap {
    routes: Arc<RwLock<HashMap<String, HostRoute>>>,
    /// Hostnames answered for the first time, waiting for the next refresh to be persisted.
    first_served: Arc<Mutex<HashSet<String>>>,
}

impl CustomDomainHostMap {
    pub fn route(&self, normalized_host: &str) -> Option<HostRoute> {
        self.routes.read().ok()?.get(normalized_host).cloned()
    }

    /// Slug served by this host, only while the domain is active.
    pub fn lookup(&self, normalized_host: &str) -> Option<String> {
        self.route(normalized_host)
            .filter(|route| route.active)
            .map(|route| route.slug)
    }

    /// Notes in memory that a request for this hostname reached the platform.
    pub fn note_served(&self, normalized_host: &str) {
        if let Ok(mut hosts) = self.first_served.lock() {
            hosts.insert(normalized_host.to_owned());
        }
    }

    pub fn len(&self) -> usize {
        self.routes.read().map(|map| map.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Persists the hostnames answered since the last refresh, then atomically replaces the
    /// in-memory routing map with every verified domain, marking the ones that are published,
    /// entitled and operationally active.
    pub async fn refresh(
        &self,
        pool: &SqlitePool,
        catalog: &CommercialCatalog,
        enforcement: Enforcement,
        today: NaiveDate,
    ) -> AppResult<usize> {
        let served: Vec<String> = self
            .first_served
            .lock()
            .map(|mut hosts| hosts.drain().collect())
            .unwrap_or_default();
        custom_domain_canonicals::record_served(pool, &served, &Utc::now().to_rfc3339()).await?;
        let rows = queries::list_verified_with_slugs(pool, MAX_HOST_MAP_ENTRIES as i64).await?;
        let mut allowed_est: HashMap<String, bool> = HashMap::new();
        let mut next = HashMap::new();
        let mut checked: HashSet<String> = HashSet::new();

        for row in rows {
            let eligible = if let Some(&cached) = allowed_est.get(&row.establishment_id) {
                cached
            } else if checked.insert(row.establishment_id.clone()) {
                let ok = is_establishment_domain_eligible(
                    pool,
                    catalog,
                    enforcement,
                    &row.establishment_id,
                    today,
                )
                .await?;
                allowed_est.insert(row.establishment_id.clone(), ok);
                ok
            } else {
                false
            };

            next.insert(
                row.hostname,
                HostRoute {
                    slug: row.slug,
                    active: eligible && row.is_published,
                    served: row.served,
                },
            );
        }

        let count = next.len();
        if let Ok(mut guard) = self.routes.write() {
            *guard = next;
        }
        Ok(count)
    }
}

pub async fn is_establishment_domain_eligible(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    establishment_id: &str,
    today: NaiveDate,
) -> AppResult<bool> {
    let status = entitlements::operational_status(pool, establishment_id).await?;
    if OperationalStatus::parse(&status).unwrap_or(OperationalStatus::Active)
        != OperationalStatus::Active
    {
        return Ok(false);
    }
    let decision = resolve_capability_with_catalog(
        pool,
        catalog,
        enforcement,
        establishment_id,
        Capability::BrandingCustomDomain,
        today,
    )
    .await?;
    Ok(decision.is_allowed())
}
