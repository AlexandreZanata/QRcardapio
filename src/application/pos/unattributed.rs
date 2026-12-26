//! What no cash session took, as one closing report lists it.

use chrono::DateTime;
use sqlx::SqlitePool;

use crate::application::entitlements::{Enforcement, EstablishmentCoverage};
use crate::domain::billing::billing_date;
use crate::domain::commercial::{CommercialCatalog, GrantPolicy};
use crate::domain::entitlements::Capability;
use crate::error::AppResult;
use crate::infrastructure::database::queries::pos_sessions::PosCashSession;
use crate::infrastructure::database::queries::pos_table_bills::TableBillAttribution;
use crate::infrastructure::database::queries::pos_unattributed::{self, OrderAmount};

pub(super) struct Unattributed {
    pub bills: Vec<TableBillAttribution>,
    pub payments: Vec<OrderAmount>,
    pub refunds: Vec<OrderAmount>,
}

/// Bills are attributed also where only QR Tables is used, so what was recorded before the
/// session opened is listed only for the days on which the establishment held the module.
/// Without this, the first report after a pause would list the whole pause.
pub(super) async fn load(
    pool: &SqlitePool,
    catalog: &CommercialCatalog,
    enforcement: Enforcement,
    session: &PosCashSession,
) -> AppResult<Unattributed> {
    let (est_id, id) = (session.establishment_id.as_str(), session.id.as_str());
    let mut found = Unattributed {
        bills: pos_unattributed::list_bills(pool, est_id, id).await?,
        payments: pos_unattributed::list_payments(pool, est_id, id).await?,
        refunds: pos_unattributed::list_refunds(pool, est_id, id).await?,
    };
    let capability = Capability::PosCashRegisterManage;
    let environment = match enforcement {
        Enforcement::Enforced { environment } => Some(environment),
        // Without billing, a module that needs no explicit grant is always held.
        Enforcement::NotEnforced
            if catalog.capability_lifecycle(capability).grants() == GrantPolicy::Always =>
        {
            return Ok(found);
        }
        Enforcement::NotEnforced => None,
    };
    let coverage = EstablishmentCoverage::load_history(pool, catalog, environment, est_id).await?;
    let listed = |recorded_at: &str| {
        recorded_at >= session.opened_at.as_str()
            || DateTime::parse_from_rfc3339(recorded_at).is_ok_and(|at| {
                let day = billing_date(at.to_utc());
                coverage
                    .decide_with_catalog(catalog, capability, day)
                    .is_allowed()
            })
    };
    found.bills.retain(|bill| listed(&bill.attributed_at));
    found.payments.retain(|entry| listed(&entry.recorded_at));
    found.refunds.retain(|entry| listed(&entry.recorded_at));
    Ok(found)
}
