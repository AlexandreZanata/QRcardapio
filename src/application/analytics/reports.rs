//! Loads one advanced report from pre-aggregated rows in a single read snapshot.

use chrono::NaiveDate;
use sqlx::SqlitePool;

use crate::domain::analytics::SourceFilter;
use crate::domain::analytics::metrics::Sales;
use crate::domain::analytics::period::{Compare, Period};
use crate::error::AppResult;
use crate::infrastructure::database::queries::analytics_reports::{
    self as queries, ChannelRow, DailyRow, ProductRow, PublicationRow, Scope, WeekdayHourRow,
};

pub const TOP_PRODUCTS: i64 = 20;
const TIMELINE_ENTRIES: i64 = 20;

/// Totals of one period with its daily series.
#[derive(Debug, Default)]
pub struct Totals {
    pub daily: Vec<DailyRow>,
    pub sales: Sales,
    pub points_granted: i64,
    pub points_reversed: i64,
    pub menu_views: i64,
}

#[derive(Debug)]
pub struct Report {
    pub current: Totals,
    pub previous: Option<(Period, Totals)>,
    pub channels: Vec<ChannelRow>,
    pub weekday_hours: Vec<WeekdayHourRow>,
    pub products: Vec<ProductRow>,
    pub publications: Vec<PublicationRow>,
    pub menu_views: Vec<(NaiveDate, i64)>,
    pub has_live: bool,
    pub has_imports: bool,
}

pub async fn load(
    pool: &SqlitePool,
    establishment_id: &str,
    period: Period,
    compare: Compare,
    source: SourceFilter,
) -> AppResult<Report> {
    let mut tx = pool.begin().await?;
    let scope = Scope {
        establishment_id,
        period,
        source,
    };
    let (has_live, has_imports) = queries::sources(&mut *tx, establishment_id).await?;
    let menu_views = queries::menu_views(&mut tx, establishment_id, period).await?;
    let current = totals(queries::daily(&mut tx, scope).await?, &menu_views);
    let previous = match period.compared(compare) {
        Some(period) => {
            let views = queries::menu_views(&mut tx, establishment_id, period).await?;
            let daily = queries::daily(&mut tx, Scope { period, ..scope }).await?;
            Some((period, totals(daily, &views)))
        }
        None => None,
    };
    Ok(Report {
        current,
        previous,
        channels: queries::channels(&mut tx, scope).await?,
        weekday_hours: queries::weekday_hours(&mut tx, scope).await?,
        products: queries::products(&mut tx, scope, TOP_PRODUCTS).await?,
        publications: queries::publications(&mut tx, establishment_id, period, TIMELINE_ENTRIES)
            .await?,
        menu_views,
        has_live,
        has_imports,
    })
}

fn totals(daily: Vec<DailyRow>, menu_views: &[(NaiveDate, i64)]) -> Totals {
    let mut totals = Totals {
        menu_views: menu_views.iter().map(|(_, views)| views).sum(),
        ..Totals::default()
    };
    for row in &daily {
        totals.sales.add(&row.sales);
        totals.points_granted += row.points_granted;
        totals.points_reversed += row.points_reversed;
    }
    totals.daily = daily;
    totals
}
