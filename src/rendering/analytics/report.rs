use std::collections::BTreeMap;

use askama::Template;
use chrono::NaiveDate;

use super::charts::{self, ColumnChart, Heatmap, Series, Unit};
use super::insights::format_goal_money_input;
use super::{format_date, format_day, format_month, format_percent};
use crate::application::analytics::exports::ExportKind;
use crate::application::analytics::goals::GoalsReport;
use crate::application::analytics::reports::{Report, TOP_PRODUCTS, Totals};
use crate::domain::analytics::goals::{GoalMetric, GoalMonth};
use crate::domain::analytics::insights::ForecastDay;
use crate::domain::analytics::metrics::{Sales, change_bps, ratio_bps};
use crate::domain::analytics::period::{Compare, Period};
use crate::domain::analytics::{NO_METHOD, SourceFilter};
use crate::i18n::Locale;
use crate::infrastructure::database::queries::analytics_exports::ExportJob;
use crate::infrastructure::database::queries::analytics_reports::{ProductRow, PublicationRow};
use crate::rendering::PageMeta;

pub const PERIOD_PRESETS: [i64; 4] = [7, 30, 90, 365];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Money(i64),
    Count(i64),
    Rate(i64),
    /// A ratio without a base, such as the average ticket of zero orders.
    Missing,
}

pub struct Change {
    pub bps: i64,
    /// `good`, `bad` or `flat`. The sign carries the same information in text.
    pub tone: &'static str,
}

pub struct Kpi {
    pub label_key: &'static str,
    pub value: Metric,
    pub previous: Option<Metric>,
    pub change: Option<Change>,
}

pub struct ChannelView {
    pub code: String,
    pub sales: Sales,
    pub cancellation: Metric,
    pub rejection: Metric,
    pub refund: Metric,
}

pub struct MethodView {
    pub code: String,
    pub gross_centavos: i64,
    pub refunded_centavos: i64,
    pub share: Metric,
}

#[derive(Template)]
#[template(path = "dashboard/analytics/report.html")]
pub struct ReportTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_import: bool,
    pub period: Period,
    pub compare: Compare,
    pub source: SourceFilter,
    pub view: ReportView,
    pub exports: Vec<ExportJob>,
    pub goals: GoalsReport,
    /// Set when the goals form was refused: what was typed and why.
    pub goal_problem: Option<GoalProblem>,
    pub forecast: Vec<ForecastDay>,
}

#[derive(Default)]
pub struct GoalProblem {
    pub net_sales: String,
    pub orders: String,
    pub month_error: Option<&'static str>,
    pub net_sales_error: Option<&'static str>,
    pub orders_error: Option<&'static str>,
}

pub struct ReportView {
    pub previous_period: Option<Period>,
    pub kpis: Vec<Kpi>,
    pub sales_chart: ColumnChart,
    pub orders_chart: ColumnChart,
    pub views_chart: ColumnChart,
    pub channels: Vec<ChannelView>,
    pub highest_channel_centavos: i64,
    pub methods: Vec<MethodView>,
    pub highest_method_centavos: i64,
    pub heatmap: Heatmap,
    pub products: Vec<ProductRow>,
    pub highest_product_centavos: i64,
    pub product_count: i64,
    pub points_granted: i64,
    pub points_reversed: i64,
    pub publications: Vec<PublicationRow>,
    pub has_live: bool,
    pub has_imports: bool,
}

impl ReportView {
    pub fn new(period: Period, report: Report) -> Self {
        let previous = report.previous.as_ref();
        let chart = |id, title_key, unit, value: fn(&Sales) -> i64| {
            let compared = previous.map(|(period, totals)| (*period, series(totals, value)));
            ColumnChart::new(
                id,
                title_key,
                unit,
                (period, &series(&report.current, value)),
                compared.as_ref().map(|(period, values)| (*period, values)),
            )
        };
        let (channels, methods) = mix(&report);
        Self {
            previous_period: previous.map(|(period, _)| *period),
            kpis: kpis(&report.current, previous.map(|(_, totals)| totals)),
            sales_chart: chart("sales", "analytics.chart.sales", Unit::Money, |sales| {
                sales.gross_centavos
            }),
            orders_chart: chart("orders", "analytics.chart.orders", Unit::Count, |sales| {
                sales.orders_created
            }),
            views_chart: ColumnChart::new(
                "views",
                "analytics.chart.views",
                Unit::Count,
                (period, &report.menu_views.iter().copied().collect()),
                None,
            ),
            highest_channel_centavos: highest(channels.iter().map(|row| row.sales.gross_centavos)),
            channels,
            highest_method_centavos: highest(methods.iter().map(|row| row.gross_centavos)),
            methods,
            heatmap: Heatmap::new(
                report
                    .weekday_hours
                    .iter()
                    .map(|row| (row.sunday_first_weekday, row.hour, row.orders_created)),
            ),
            highest_product_centavos: highest(report.products.iter().map(|row| row.gross_centavos)),
            product_count: report.products.first().map_or(0, |row| row.products),
            products: report.products,
            points_granted: report.current.points_granted,
            points_reversed: report.current.points_reversed,
            publications: report.publications,
            has_live: report.has_live,
            has_imports: report.has_imports,
        }
    }

    pub fn has_more_products(&self) -> bool {
        self.product_count > TOP_PRODUCTS
    }

    pub fn points_net(&self) -> i64 {
        self.points_granted - self.points_reversed
    }
}

impl ReportTemplate {
    fn date(&self, date: &NaiveDate) -> String {
        format_date(*date, self.page.locale)
    }

    fn day(&self, date: &NaiveDate) -> String {
        format_day(*date, self.page.locale)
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
            "/dashboard/analytics?days={days}&compare={}&source={}",
            self.compare.as_str(),
            self.source.as_str()
        )
    }

    fn goal_month(&self) -> String {
        self.goals.month.as_string()
    }

    fn goal_month_display(&self) -> String {
        format_month(self.goals.month, self.page.locale)
    }

    fn month(&self, month: &GoalMonth) -> String {
        format_month(*month, self.page.locale)
    }

    fn goal_net_placeholder(&self) -> &'static str {
        if self.page.locale == Locale::En {
            "10000.00"
        } else {
            "10000,00"
        }
    }

    fn goal_net_input(&self) -> String {
        if let Some(problem) = &self.goal_problem {
            return problem.net_sales.clone();
        }
        self.goals.current[0]
            .target
            .map(|c| format_goal_money_input(c, self.page.locale))
            .unwrap_or_default()
    }

    fn goal_orders_input(&self) -> String {
        if let Some(problem) = &self.goal_problem {
            return problem.orders.clone();
        }
        self.goals.current[1]
            .target
            .map(|n| n.to_string())
            .unwrap_or_default()
    }

    fn goal_month_error(&self) -> Option<&'static str> {
        self.goal_problem.as_ref().and_then(|p| p.month_error)
    }

    fn goal_net_error(&self) -> Option<&'static str> {
        self.goal_problem.as_ref().and_then(|p| p.net_sales_error)
    }

    fn goal_orders_error(&self) -> Option<&'static str> {
        self.goal_problem.as_ref().and_then(|p| p.orders_error)
    }

    fn is_net_goal(&self, metric: &GoalMetric) -> bool {
        *metric == GoalMetric::NetSales
    }
}

fn series(totals: &Totals, value: fn(&Sales) -> i64) -> Series {
    totals
        .daily
        .iter()
        .map(|row| (row.local_date, value(&row.sales)))
        .collect()
}

/// `progress` needs a positive maximum even when every value is zero.
fn highest(values: impl Iterator<Item = i64>) -> i64 {
    values.max().unwrap_or(0).max(1)
}

fn rate(bps: Option<i64>) -> Metric {
    bps.map_or(Metric::Missing, Metric::Rate)
}

/// Orders are counted under the `none` method, payments under their own.
fn mix(report: &Report) -> (Vec<ChannelView>, Vec<MethodView>) {
    let mut channels: BTreeMap<&str, Sales> = BTreeMap::new();
    let mut methods: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for row in &report.channels {
        channels.entry(&row.channel).or_default().add(&row.sales);
        if row.payment_method != NO_METHOD {
            let (gross, refunded) = methods.entry(&row.payment_method).or_default();
            *gross += row.sales.gross_centavos;
            *refunded += row.sales.refunded_centavos;
        }
    }
    let collected = methods.values().map(|(gross, _)| gross).sum();
    let mut channels: Vec<ChannelView> = channels
        .into_iter()
        .map(|(code, sales)| ChannelView {
            code: code.to_owned(),
            cancellation: rate(sales.cancellation_bps()),
            rejection: rate(sales.rejection_bps()),
            refund: rate(sales.refund_bps()),
            sales,
        })
        .collect();
    channels.sort_by_key(|row| std::cmp::Reverse(row.sales.gross_centavos));
    let mut methods: Vec<MethodView> = methods
        .into_iter()
        .map(|(code, (gross_centavos, refunded_centavos))| MethodView {
            code: code.to_owned(),
            gross_centavos,
            refunded_centavos,
            share: rate(ratio_bps(gross_centavos, collected)),
        })
        .collect();
    methods.sort_by_key(|row| std::cmp::Reverse(row.gross_centavos));
    (channels, methods)
}

fn kpis(current: &Totals, previous: Option<&Totals>) -> Vec<Kpi> {
    type Read = fn(&Totals) -> Metric;
    // The last field tells whether growth is good news.
    let rows: [(&'static str, Read, Option<bool>); 9] = [
        (
            "analytics.metric.gross",
            |t| Metric::Money(t.sales.gross_centavos),
            Some(true),
        ),
        (
            "analytics.metric.refunds",
            |t| Metric::Money(t.sales.refunded_centavos),
            Some(false),
        ),
        (
            "analytics.metric.net",
            |t| Metric::Money(t.sales.net_centavos()),
            Some(true),
        ),
        (
            "analytics.metric.orders",
            |t| Metric::Count(t.sales.orders_created),
            Some(true),
        ),
        (
            "analytics.metric.completed",
            |t| Metric::Count(t.sales.orders_completed),
            Some(true),
        ),
        (
            "analytics.metric.average_ticket",
            |t| {
                t.sales
                    .average_ticket_centavos()
                    .map_or(Metric::Missing, Metric::Money)
            },
            Some(true),
        ),
        (
            "analytics.metric.cancellation_rate",
            |t| rate(t.sales.cancellation_bps()),
            None,
        ),
        (
            "analytics.metric.rejection_rate",
            |t| rate(t.sales.rejection_bps()),
            None,
        ),
        (
            "analytics.metric.menu_views",
            |t| Metric::Count(t.menu_views),
            Some(true),
        ),
    ];
    rows.into_iter()
        .map(|(label_key, read, growth_is_good)| {
            let value = read(current);
            let previous = previous.map(read);
            Kpi {
                label_key,
                change: growth_is_good.and_then(|good| change(value, previous?, good)),
                value,
                previous,
            }
        })
        .collect()
}

/// Rates compare by their values: a percentage of a percentage would mislead.
fn change(current: Metric, previous: Metric, growth_is_good: bool) -> Option<Change> {
    let bps = match (current, previous) {
        (Metric::Money(now), Metric::Money(before))
        | (Metric::Count(now), Metric::Count(before)) => change_bps(now, before)?,
        _ => return None,
    };
    let tone = match bps {
        0 => "flat",
        _ if (bps > 0) == growth_is_good => "good",
        _ => "bad",
    };
    Some(Change { bps, tone })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_follow_the_meaning_of_the_metric() {
        let refunds = change(Metric::Money(200), Metric::Money(100), false).unwrap();
        assert_eq!((refunds.bps, refunds.tone), (10_000, "bad"));
        let sales = change(Metric::Money(200), Metric::Money(100), true).unwrap();
        assert_eq!(sales.tone, "good");
        assert!(change(Metric::Count(5), Metric::Count(0), true).is_none());
        assert!(change(Metric::Missing, Metric::Money(1), true).is_none());
    }
}
