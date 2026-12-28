//! Loads operational timing reports (dashboard and API) and closed POS cash session summaries.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use super::reporting_zone;
use crate::application::fleet::delivery_facts;
use crate::application::kitchen::ticket_facts;
use crate::application::pos::session_facts;
use crate::domain::analytics::operations::{CashDifferenceTotals, DurationKind, DurationSummary};
use crate::domain::analytics::period::{Compare, Period};
use crate::error::AppResult;
use crate::infrastructure::database::queries::analytics_aggregates;
use crate::infrastructure::database::queries::analytics_operations::{
    self as queries, CashSessionRow, DurationKindRow, DurationWeekdayHourRow,
};

pub const MAX_CASH_SESSIONS: i64 = 200;

#[derive(Debug, Clone)]
pub struct SubjectDuration {
    pub id: String,
    pub name: String,
    pub summary: DurationSummary,
}

#[derive(Debug)]
pub struct OperationsReport {
    pub current: BTreeMap<DurationKind, DurationSummary>,
    pub previous: Option<(Period, BTreeMap<DurationKind, DurationSummary>)>,
    pub heatmap_kind: DurationKind,
    pub heatmap: Vec<DurationWeekdayHourRow>,
    pub stations: Vec<SubjectDuration>,
    pub couriers: Vec<SubjectDuration>,
    pub cash_sessions: Vec<CashSessionSummary>,
    pub cash_differences: CashDifferenceTotals,
    pub cash_truncated: bool,
    pub time_zone: String,
}

#[derive(Debug, Clone)]
pub struct CashSessionSummary {
    pub row: CashSessionRow,
    pub register_name: String,
    pub opened_at_utc: Option<DateTime<Utc>>,
    pub closed_at_utc: Option<DateTime<Utc>>,
    pub total_difference_centavos: i64,
}

/// Public API projection: contains no courier, operator, register or cash session data.
#[derive(Debug)]
pub struct TimesApiReport {
    pub current: BTreeMap<DurationKind, DurationSummary>,
    pub stations: Vec<SubjectDuration>,
}

pub async fn load_dashboard(
    pool: &SqlitePool,
    establishment_id: &str,
    period: Period,
    compare: Compare,
    requested_heat_kind: Option<DurationKind>,
) -> AppResult<OperationsReport> {
    let mut tx = pool.begin().await?;
    let zone_name = analytics_aggregates::time_zone(&mut *tx, establishment_id).await?;
    // Confirm the zone is valid up front and keep it for formatting session timestamps.
    let _ = reporting_zone(zone_name.as_deref())?;
    let time_zone = zone_name
        .unwrap_or_else(|| crate::domain::commerce::business_hours::SUPPORTED_ZONES[0].to_owned());

    let current = map_kinds(queries::durations_by_kind(&mut tx, establishment_id, period).await?);
    let previous = match period.compared(compare) {
        Some(prev_period) => {
            let rows = queries::durations_by_kind(&mut tx, establishment_id, prev_period).await?;
            Some((prev_period, map_kinds(rows)))
        }
        None => None,
    };

    let heatmap_kind = requested_heat_kind.unwrap_or_else(|| default_heatmap_kind(&current));
    let heatmap =
        queries::duration_weekday_hours(&mut tx, establishment_id, period, heatmap_kind).await?;

    let station_rows =
        queries::durations_by_subject(&mut tx, establishment_id, period, DurationKind::TicketPrep)
            .await?;
    let courier_rows =
        queries::durations_by_subject(&mut tx, establishment_id, period, DurationKind::CourierTrip)
            .await?;
    let mut session_rows =
        queries::cash_sessions(&mut tx, establishment_id, period, MAX_CASH_SESSIONS + 1).await?;

    let station_names = if station_rows.is_empty() {
        HashMap::new()
    } else {
        ticket_facts::station_names(&mut *tx, establishment_id).await?
    };
    let courier_names = if courier_rows.is_empty() {
        HashMap::new()
    } else {
        delivery_facts::courier_names(&mut *tx, establishment_id).await?
    };
    let cash_truncated = session_rows.len() > MAX_CASH_SESSIONS as usize;
    if cash_truncated {
        session_rows.truncate(MAX_CASH_SESSIONS as usize);
    }
    let register_names = if session_rows.is_empty() {
        HashMap::new()
    } else {
        session_facts::register_names(&mut *tx, establishment_id).await?
    };

    let stations = sort_subjects(station_rows, &station_names);
    let couriers = sort_subjects(courier_rows, &courier_names);
    let (cash_sessions, cash_differences) = build_sessions(session_rows, &register_names);

    Ok(OperationsReport {
        current,
        previous,
        heatmap_kind,
        heatmap,
        stations,
        couriers,
        cash_sessions,
        cash_differences,
        cash_truncated,
        time_zone,
    })
}

/// API read: loads only the 4 duration summaries and station breakdown.
pub async fn load_api(
    pool: &SqlitePool,
    establishment_id: &str,
    period: Period,
) -> AppResult<TimesApiReport> {
    let mut tx = pool.begin().await?;
    let current = map_kinds(queries::durations_by_kind(&mut tx, establishment_id, period).await?);
    let station_rows =
        queries::durations_by_subject(&mut tx, establishment_id, period, DurationKind::TicketPrep)
            .await?;
    let station_names = if station_rows.is_empty() {
        HashMap::new()
    } else {
        ticket_facts::station_names(&mut *tx, establishment_id).await?
    };
    let stations = sort_subjects(station_rows, &station_names);
    Ok(TimesApiReport { current, stations })
}

fn default_heatmap_kind(current: &BTreeMap<DurationKind, DurationSummary>) -> DurationKind {
    if current
        .get(&DurationKind::OrderPrep)
        .is_some_and(|s| s.samples > 0)
    {
        DurationKind::OrderPrep
    } else if current
        .get(&DurationKind::TicketPrep)
        .is_some_and(|s| s.samples > 0)
    {
        DurationKind::TicketPrep
    } else if current
        .get(&DurationKind::OrderDelivery)
        .is_some_and(|s| s.samples > 0)
    {
        DurationKind::OrderDelivery
    } else if current
        .get(&DurationKind::CourierTrip)
        .is_some_and(|s| s.samples > 0)
    {
        DurationKind::CourierTrip
    } else {
        DurationKind::OrderPrep
    }
}

fn map_kinds(rows: Vec<DurationKindRow>) -> BTreeMap<DurationKind, DurationSummary> {
    let mut map = BTreeMap::new();
    for kind in DurationKind::ALL {
        map.insert(kind, DurationSummary::default());
    }
    for row in rows {
        if let Some(kind) = DurationKind::parse(&row.kind) {
            map.insert(kind, row.summary());
        }
    }
    map
}

fn sort_subjects(
    rows: Vec<queries::DurationSubjectRow>,
    names: &HashMap<String, String>,
) -> Vec<SubjectDuration> {
    let mut items: Vec<SubjectDuration> = rows
        .into_iter()
        .map(|row| {
            let name = names.get(&row.subject_id).cloned().unwrap_or_default();
            let summary = row.summary();
            SubjectDuration {
                id: row.subject_id,
                name,
                summary,
            }
        })
        .collect();
    items.sort_by(|a, b| {
        b.summary
            .average_seconds()
            .cmp(&a.summary.average_seconds())
            .then_with(|| b.summary.samples.cmp(&a.summary.samples))
            .then_with(|| a.name.cmp(&b.name))
    });
    items
}

fn build_sessions(
    rows: Vec<CashSessionRow>,
    register_names: &HashMap<String, String>,
) -> (Vec<CashSessionSummary>, CashDifferenceTotals) {
    let mut totals = CashDifferenceTotals::default();
    let mut sessions: Vec<CashSessionSummary> = rows
        .into_iter()
        .map(|row| {
            totals.add(
                row.difference_cash_centavos,
                row.difference_pix_centavos,
                row.difference_card_centavos,
            );
            let total_difference_centavos = row
                .difference_cash_centavos
                .saturating_add(row.difference_pix_centavos)
                .saturating_add(row.difference_card_centavos);
            let register_name = register_names
                .get(&row.cash_register_id)
                .cloned()
                .unwrap_or_default();
            let opened_at_utc = parse_rfc3339(&row.opened_at);
            let closed_at_utc = parse_rfc3339(&row.closed_at);
            CashSessionSummary {
                row,
                register_name,
                opened_at_utc,
                closed_at_utc,
                total_difference_centavos,
            }
        })
        .collect();
    // Sort by parsed instant rather than text so mixed `Z` and `+00:00` offsets order cleanly.
    sessions.sort_by(|a, b| {
        b.closed_at_utc
            .cmp(&a.closed_at_utc)
            .then_with(|| b.row.cash_session_id.cmp(&a.row.cash_session_id))
    });
    (sessions, totals)
}

fn parse_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}
