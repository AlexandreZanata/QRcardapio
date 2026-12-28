//! View models and human-friendly formatting for the QR Analytics operations & cash report.

use askama::Template;
use chrono::{DateTime, NaiveDate, Utc};

use super::report::PERIOD_PRESETS;
use super::{format_date, format_percent};
use crate::application::analytics::operations_reports::{OperationsReport, SubjectDuration};
use crate::domain::analytics::metrics::{change_bps, div_round_half_up};
use crate::domain::analytics::operations::{CashDifferenceTotals, DurationKind, DurationSummary};
use crate::domain::analytics::period::{Compare, Period};
use crate::domain::commerce::business_hours::{SUPPORTED_ZONES, zone};
use crate::i18n::Locale;
use crate::rendering::PageMeta;

/// Formats seconds in minutes and hours for restaurant owners (`< 1 min`, `18 min`, `1 h 05`).
pub fn format_duration(seconds: i64) -> String {
    if seconds < 0 {
        return String::from("—");
    }
    let minutes = div_round_half_up(seconds, 60).unwrap_or(0);
    if minutes <= 0 {
        String::from("< 1 min")
    } else if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {:02}", minutes / 60, minutes % 60)
    }
}

fn local_datetime(instant: DateTime<Utc>, zone_name: &str) -> Option<jiff::civil::DateTime> {
    let tz = zone(zone_name).or_else(|| zone(SUPPORTED_ZONES[0]))?;
    let ts = jiff::Timestamp::from_second(instant.timestamp()).ok()?;
    Some(tz.to_datetime(ts))
}

/// Formats a UTC instant in the establishment's local time zone (`YYYY-MM-DDTHH:MM`).
pub fn format_local_datetime_iso(
    instant: Option<DateTime<Utc>>,
    zone_name: &str,
) -> Option<String> {
    let local = local_datetime(instant?, zone_name)?;
    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}",
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute(),
    ))
}

/// Formats a UTC instant in the establishment's local time zone (`dd/mm/yyyy HH:MM` or ISO).
pub fn format_local_datetime(
    instant: Option<DateTime<Utc>>,
    zone_name: &str,
    locale: Locale,
) -> String {
    let Some(instant) = instant else {
        return String::from("—");
    };
    let Some(local) = local_datetime(instant, zone_name) else {
        return instant.format("%Y-%m-%d %H:%M").to_string();
    };
    let (y, m, d, hh, mm) = (
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute(),
    );
    match locale {
        Locale::En => format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}"),
        Locale::PtBr | Locale::Es => format!("{d:02}/{m:02}/{y:04} {hh:02}:{mm:02}"),
    }
}

pub struct DurationBandView {
    pub label_key: &'static str,
    pub count: i64,
    pub share_bps: Option<i64>,
}

pub struct DurationKpiView {
    pub kind: DurationKind,
    pub label_key: &'static str,
    pub summary: DurationSummary,
    pub avg_seconds: Option<i64>,
    pub prev_avg_seconds: Option<i64>,
    pub change_bps: Option<i64>,
    /// `good` when faster, `bad` when slower, `flat` when equal.
    pub change_tone: &'static str,
    pub bands: Vec<DurationBandView>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DurationHeatCell {
    pub samples: i64,
    pub avg_seconds: i64,
    pub level: i64,
    pub low_sample: bool,
}

/// Fewest hour columns shown, so a single busy hour still reads as part of a day.
const MIN_HEAT_HOURS: usize = 8;

pub struct DurationHeatmap {
    pub rows: Vec<Vec<DurationHeatCell>>,
    /// Hours of the day shown as columns: from the first to the last one with a record.
    pub hours: Vec<usize>,
}

/// Widens `first..=last` to at least `MIN_HEAT_HOURS`, later hours first, within the day.
fn hour_columns(rows: &[Vec<DurationHeatCell>]) -> Vec<usize> {
    let used = |hour: usize| rows.iter().any(|row| row[hour].samples > 0);
    let Some(first) = (0..24).find(|&h| used(h)) else {
        return Vec::new();
    };
    let last = (0..24).rfind(|&h| used(h)).unwrap_or(first);
    let end = last.max(first + MIN_HEAT_HOURS - 1).min(23);
    let start = first.min(end + 1 - MIN_HEAT_HOURS);
    (start..=end).collect()
}

impl DurationHeatmap {
    /// Input rows are `(Sunday-first weekday, hour, samples, total_seconds)`.
    pub fn new(cells: impl IntoIterator<Item = (i64, i64, i64, i64)>) -> Self {
        let mut totals = vec![vec![(0_i64, 0_i64); 24]; 7];
        for (sunday_first, hour, samples, total_seconds) in cells {
            let weekday = usize::try_from((sunday_first + 6).rem_euclid(7)).unwrap_or(0);
            if let Some(cell) = usize::try_from(hour)
                .ok()
                .and_then(|h| totals[weekday].get_mut(h))
            {
                cell.0 = cell.0.saturating_add(samples);
                cell.1 = cell.1.saturating_add(total_seconds);
            }
        }
        let mut rows = vec![vec![DurationHeatCell::default(); 24]; 7];
        let mut slowest = 0_i64;
        for w in 0..7 {
            for h in 0..24 {
                let (samples, total_seconds) = totals[w][h];
                if samples > 0 {
                    let avg = div_round_half_up(total_seconds, samples).unwrap_or(0);
                    slowest = slowest.max(avg);
                    rows[w][h] = DurationHeatCell {
                        samples,
                        avg_seconds: avg,
                        level: 0,
                        low_sample: samples
                            < crate::domain::analytics::operations::MIN_SAMPLE_COUNT,
                    };
                }
            }
        }
        if slowest > 0 {
            for cell in rows.iter_mut().flatten() {
                if cell.samples > 0 {
                    let level = (i128::from(cell.avg_seconds) * 5 + i128::from(slowest) - 1)
                        / i128::from(slowest);
                    cell.level = i64::try_from(level).unwrap_or(5).clamp(1, 5);
                }
            }
        }
        let hours = hour_columns(&rows);
        Self { rows, hours }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.iter().flatten().all(|c| c.samples == 0)
    }
}

pub struct SubjectDurationView {
    pub name: String,
    pub has_name: bool,
    pub summary: DurationSummary,
    pub avg_seconds: i64,
}

pub struct CashSessionView {
    pub cash_session_id: String,
    pub register_name: String,
    pub has_register_name: bool,
    pub opened_iso: Option<String>,
    pub opened_display: String,
    pub closed_iso: Option<String>,
    pub closed_display: String,
    pub sales_count: i64,
    pub gross_centavos: i64,
    pub discount_centavos: i64,
    pub refunds_centavos: i64,
    pub expected_cash_centavos: i64,
    pub counted_cash_centavos: i64,
    pub difference_cash_centavos: i64,
    pub expected_pix_centavos: i64,
    pub counted_pix_centavos: i64,
    pub difference_pix_centavos: i64,
    pub expected_card_centavos: i64,
    pub counted_card_centavos: i64,
    pub difference_card_centavos: i64,
    pub total_difference_centavos: i64,
}

pub struct OperationsView {
    pub previous_period: Option<Period>,
    pub kpis: Vec<DurationKpiView>,
    pub heatmap_kind: DurationKind,
    pub heatmap: DurationHeatmap,
    pub stations: Vec<SubjectDurationView>,
    pub couriers: Vec<SubjectDurationView>,
    pub cash_sessions: Vec<CashSessionView>,
    pub cash_differences: CashDifferenceTotals,
    pub cash_truncated: bool,
}

impl OperationsView {
    pub fn new(report: OperationsReport, locale: Locale) -> Self {
        let prev_map = report.previous.as_ref().map(|(_, map)| map);
        let kpis = DurationKind::ALL
            .into_iter()
            .map(|kind| {
                let summary = report.current.get(&kind).copied().unwrap_or_default();
                let avg_seconds = summary.average_seconds();
                let prev_avg_seconds = prev_map
                    .and_then(|map| map.get(&kind))
                    .and_then(DurationSummary::average_seconds);
                let delta = match (avg_seconds, prev_avg_seconds) {
                    (Some(cur), Some(prev)) => change_bps(cur, prev),
                    _ => None,
                };
                // Lower duration is good news.
                let change_tone = match delta {
                    Some(0) | None => "flat",
                    Some(d) if d < 0 => "good",
                    Some(_) => "bad",
                };
                let bands: Vec<DurationBandView> = summary
                    .bands()
                    .into_iter()
                    .map(|(label_key, count, share_bps)| DurationBandView {
                        label_key,
                        count,
                        share_bps,
                    })
                    .collect();
                DurationKpiView {
                    kind,
                    label_key: kind.label_key(),
                    summary,
                    avg_seconds,
                    prev_avg_seconds,
                    change_bps: delta,
                    change_tone,
                    bands,
                }
            })
            .collect();

        let heatmap = DurationHeatmap::new(report.heatmap.iter().map(|row| {
            (
                row.sunday_first_weekday,
                row.hour,
                row.samples,
                row.total_seconds,
            )
        }));

        let map_subjects = |items: Vec<SubjectDuration>| {
            items
                .into_iter()
                .map(|item| {
                    let has_name = !item.name.trim().is_empty();
                    SubjectDurationView {
                        name: item.name,
                        has_name,
                        avg_seconds: item.summary.average_seconds().unwrap_or(0),
                        summary: item.summary,
                    }
                })
                .collect()
        };

        let cash_sessions = report
            .cash_sessions
            .into_iter()
            .map(|s| {
                let has_register_name = !s.register_name.trim().is_empty();
                CashSessionView {
                    cash_session_id: s.row.cash_session_id,
                    register_name: s.register_name,
                    has_register_name,
                    opened_iso: format_local_datetime_iso(s.opened_at_utc, &report.time_zone),
                    opened_display: format_local_datetime(
                        s.opened_at_utc,
                        &report.time_zone,
                        locale,
                    ),
                    closed_iso: format_local_datetime_iso(s.closed_at_utc, &report.time_zone),
                    closed_display: format_local_datetime(
                        s.closed_at_utc,
                        &report.time_zone,
                        locale,
                    ),
                    sales_count: s.row.sales_count,
                    gross_centavos: s.row.gross_sales_centavos,
                    discount_centavos: s.row.discount_total_centavos,
                    refunds_centavos: s.row.refunds_total_centavos,
                    expected_cash_centavos: s.row.expected_cash_centavos,
                    counted_cash_centavos: s.row.counted_cash_centavos,
                    difference_cash_centavos: s.row.difference_cash_centavos,
                    expected_pix_centavos: s.row.expected_pix_centavos,
                    counted_pix_centavos: s.row.counted_pix_centavos,
                    difference_pix_centavos: s.row.difference_pix_centavos,
                    expected_card_centavos: s.row.expected_card_centavos,
                    counted_card_centavos: s.row.counted_card_centavos,
                    difference_card_centavos: s.row.difference_card_centavos,
                    total_difference_centavos: s.total_difference_centavos,
                }
            })
            .collect();

        Self {
            previous_period: report.previous.map(|(p, _)| p),
            kpis,
            heatmap_kind: report.heatmap_kind,
            heatmap,
            stations: map_subjects(report.stations),
            couriers: map_subjects(report.couriers),
            cash_sessions,
            cash_differences: report.cash_differences,
            cash_truncated: report.cash_truncated,
        }
    }
}

#[derive(Template)]
#[template(path = "dashboard/analytics/operations.html")]
pub struct OperationsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub period: Period,
    pub compare: Compare,
    pub can_export_csv: bool,
    pub can_open_pos_report: bool,
    pub view: OperationsView,
}

impl OperationsTemplate {
    fn date(&self, date: &NaiveDate) -> String {
        format_date(*date, self.page.locale)
    }

    fn duration(&self, seconds: &i64) -> String {
        format_duration(*seconds)
    }

    fn percent(&self, bps: &i64) -> String {
        format_percent(*bps, self.page.locale)
    }

    fn signed_percent(&self, bps: &i64) -> String {
        let plus = if *bps > 0 { "+" } else { "" };
        format!("{plus}{}", self.percent(bps))
    }

    fn preset_url(&self, days: &i64) -> String {
        format!(
            "/dashboard/analytics/operations?days={days}&compare={}&kind={}",
            self.compare.as_str(),
            self.view.heatmap_kind.as_str()
        )
    }

    fn heatmap_url(&self, kind: &DurationKind) -> String {
        format!(
            "/dashboard/analytics/operations?from={}&to={}&compare={}&kind={}",
            self.period.from,
            self.period.to,
            self.compare.as_str(),
            kind.as_str()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_durations_in_minutes_and_hours() {
        assert_eq!(format_duration(0), "< 1 min");
        assert_eq!(format_duration(29), "< 1 min");
        assert_eq!(format_duration(30), "1 min");
        assert_eq!(format_duration(18 * 60), "18 min");
        assert_eq!(format_duration(65 * 60), "1 h 05");
        assert_eq!(format_duration(-1), "—");
    }

    #[test]
    fn formats_local_datetime_in_establishment_zone() {
        let utc: DateTime<Utc> = "2026-12-26T02:30:00Z".parse().unwrap();
        assert_eq!(
            format_local_datetime(Some(utc), "America/Sao_Paulo", Locale::PtBr),
            "25/12/2026 23:30"
        );
        assert_eq!(
            format_local_datetime_iso(Some(utc), "America/Sao_Paulo"),
            Some("2026-12-25T23:30".into())
        );
        assert_eq!(
            format_local_datetime(Some(utc), "America/Noronha", Locale::En),
            "2026-12-26 00:30"
        );
    }

    #[test]
    fn duration_heatmap_scales_by_average_not_sum() {
        let map = DurationHeatmap::new([(1, 12, 10, 6_000), (1, 13, 1, 1_200)]);
        // 12h avg = 600s, 13h avg = 1200s (slowest -> level 5)
        assert_eq!(map.rows[0][12].avg_seconds, 600);
        assert_eq!(map.rows[0][12].level, 3);
        assert!(!map.rows[0][12].low_sample);
        assert_eq!(map.rows[0][13].avg_seconds, 1_200);
        assert_eq!(map.rows[0][13].level, 5);
        assert!(map.rows[0][13].low_sample);
    }

    #[test]
    fn heatmap_shows_only_the_hours_with_data_and_at_least_eight() {
        let hours =
            |cells: &[i64]| DurationHeatmap::new(cells.iter().map(|&h| (1, h, 1, 60))).hours;
        assert_eq!(hours(&[]), Vec::<usize>::new());
        assert_eq!(hours(&[11, 22]), (11..=22).collect::<Vec<_>>());
        assert_eq!(hours(&[12]), (12..=19).collect::<Vec<_>>());
        assert_eq!(hours(&[22]), (16..=23).collect::<Vec<_>>());
        assert_eq!(hours(&[0]), (0..=7).collect::<Vec<_>>());
        assert_eq!(hours(&[0, 23]).len(), 24);
    }
}
