pub mod charts;
pub mod insights;
pub mod operations;
pub mod report;

use askama::Template;
use chrono::NaiveDate;

use super::PageMeta;
use crate::domain::analytics::goals::GoalMonth;
use crate::domain::analytics::metrics::div_round_half_up;
use crate::i18n::Locale;
use crate::infrastructure::database::queries::analytics_imports::{ImportJob, StagedRow};

/// Portuguese and Spanish read `25/12/2026`. English uses the unambiguous ISO order.
pub fn format_date(date: NaiveDate, locale: Locale) -> String {
    match locale {
        Locale::En => date.to_string(),
        Locale::PtBr | Locale::Es => date.format("%d/%m/%Y").to_string(),
    }
}

/// Axis label without the year.
pub fn format_day(date: NaiveDate, locale: Locale) -> String {
    match locale {
        Locale::En => date.format("%m-%d").to_string(),
        Locale::PtBr | Locale::Es => date.format("%d/%m").to_string(),
    }
}

/// Portuguese and Spanish read `12/2026`. English keeps the unambiguous ISO `2026-12`.
pub fn format_month(month: GoalMonth, locale: Locale) -> String {
    match locale {
        Locale::En => month.as_string(),
        Locale::PtBr | Locale::Es => format!("{:02}/{:04}", month.month(), month.year()),
    }
}

/// Basis points as a percentage with one decimal, for example `1250` as `12,5%`.
pub fn format_percent(bps: i64, locale: Locale) -> String {
    let tenths = div_round_half_up(bps, 10).unwrap_or_default();
    let mark = if locale == Locale::En { '.' } else { ',' };
    let sign = if tenths < 0 { "-" } else { "" };
    let value = tenths.unsigned_abs();
    format!("{sign}{}{mark}{}%", value / 10, value % 10)
}

/// Upload problem shown next to the form.
pub struct ImportProblem {
    pub key: &'static str,
    pub line: Option<usize>,
}

#[derive(Template)]
#[template(path = "dashboard/analytics/imports.html")]
pub struct ImportsTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub can_report: bool,
    pub problem: Option<ImportProblem>,
    pub imports: Vec<ImportJob>,
}

#[derive(Template)]
#[template(path = "dashboard/analytics/import_detail.html")]
pub struct ImportDetailTemplate {
    pub page: PageMeta,
    pub brand_name: String,
    pub has_establishment: bool,
    pub has_theme: bool,
    pub is_admin: bool,
    pub active_nav: &'static str,
    pub csrf_token: String,
    pub job: ImportJob,
    pub rows: Vec<StagedRow>,
}

macro_rules! localized_formats {
    ($($template:ty),+) => {$(
        impl $template {
            fn date(&self, date: &NaiveDate) -> String {
                format_date(*date, self.page.locale)
            }
        }
    )+};
}
localized_formats!(ImportsTemplate, ImportDetailTemplate);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_follow_the_locale() {
        let date = "2026-12-05".parse().unwrap();
        let month = GoalMonth::from_date(date);
        assert_eq!(format_date(date, Locale::PtBr), "05/12/2026");
        assert_eq!(format_date(date, Locale::En), "2026-12-05");
        assert_eq!(format_day(date, Locale::Es), "05/12");
        assert_eq!(format_month(month, Locale::PtBr), "12/2026");
        assert_eq!(format_month(month, Locale::Es), "12/2026");
        assert_eq!(format_month(month, Locale::En), "2026-12");
        assert_eq!(format_percent(1_250, Locale::PtBr), "12,5%");
        assert_eq!(format_percent(-5, Locale::En), "-0.1%");
        assert_eq!(format_percent(0, Locale::En), "0.0%");
    }
}
