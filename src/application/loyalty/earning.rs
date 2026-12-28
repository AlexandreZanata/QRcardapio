//! Points of one order before any tier bonus. The automatic credit and the estimate the customer
//! sees both come from here, so the points shown and the points credited always agree.

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, Transaction};

use super::growth::local_date_for_business_tz;
use crate::domain::loyalty::{DEFAULT_TIMEZONE, compute_earned_points};
use crate::error::AppResult;
use crate::infrastructure::database::queries::analytics_aggregates;
use crate::infrastructure::database::queries::loyalty_programs::{
    self, LoyaltyCampaignRow, LoyaltyProgramRow,
};

pub(super) struct OrderEarning {
    pub campaign: Option<LoyaltyCampaignRow>,
    pub points: i64,
}

/// `completed_at` is the moment the order was completed (now, while it is still open). Its date and
/// weekday on the establishment's clock choose the campaign. The dates of the ledger (entitlement
/// and expiry) keep following `program.timezone`.
pub(super) async fn order_earning_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    program: &LoyaltyProgramRow,
    eligible_centavos: i64,
    completed_at: DateTime<Utc>,
) -> AppResult<OrderEarning> {
    let time_zone = analytics_aggregates::time_zone(&mut **tx, establishment_id)
        .await?
        .unwrap_or_else(|| DEFAULT_TIMEZONE.to_owned());
    let local_date = local_date_for_business_tz(completed_at, &time_zone);
    let campaign =
        loyalty_programs::active_campaign_on(&mut **tx, establishment_id, local_date).await?;
    let points = compute_earned_points(
        eligible_centavos,
        program.points_per_real,
        program.min_eligible_centavos,
        campaign.as_ref().and_then(LoyaltyCampaignRow::as_boost),
    );
    Ok(OrderEarning { campaign, points })
}
