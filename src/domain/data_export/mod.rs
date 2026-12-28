//! Explicit table-and-column registry for full establishment data exports (ADR-034).
//!
//! When a future migration adds a table containing a column ending in `establishment_id`,
//! `tests/data_export.rs` fails until that table is either added to `exported_tables()`
//! (with explicit columns and any omitted sensitive columns) or added to `EXCLUDED_TABLES`
//! with a written reason.
//!
//! Classification guide for parallel stages:
//! - Export: audit entries, menu profiles, addresses, and import history.
//! - Exclude: PIN hashes, offline queue keys, automation runs, push subscriptions, and job logs.

mod analytics;
mod catalog;
mod customers;
mod excluded;
mod fleet;
mod kitchen;
mod loyalty;
mod orders;
mod payments;
mod pos;
mod profile;
mod tables;
mod team_and_contracts;

pub use excluded::EXCLUDED_TABLES;

pub const EXPORT_FORMAT: &str = "qrcardapio-establishment-export";
pub const EXPORT_VERSION: u32 = 1;
pub const EXPORT_READY_DAYS: i64 = 7;
pub const MAX_DAILY_JOBS: i64 = 2;
pub const MAX_ATTEMPTS: i64 = 3;
/// Time between the end of a failed attempt and the next one, so a full disk can recover.
pub const RETRY_PAUSE_SECONDS: i64 = 30;

pub const SECTIONS: [&str; 12] = [
    "profile",
    "catalog",
    "customers",
    "orders",
    "payments",
    "tables",
    "kitchen",
    "fleet",
    "loyalty",
    "pos",
    "analytics",
    "team_and_contracts",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableFilter {
    /// Standard `WHERE establishment_id = ?`.
    ByEstablishmentId,
    /// `establishments` table (`WHERE id = ?`).
    EstablishmentsById,
    /// `commercial_contract_items` joined via `commercial_contracts`.
    ContractItemsByEstablishment,
    /// `establishment_members` and `establishment_member_roles` with the `accounts.email` of each
    /// current member, so that the history rows in the same file can be read by person.
    MembersWithEmail,
}

#[derive(Debug, Clone, Copy)]
pub struct TableExport {
    pub section: &'static str,
    pub table: &'static str,
    pub columns: &'static [&'static str],
    pub omitted: &'static [(&'static str, &'static str)],
    pub filter: TableFilter,
}

/// Exported tables, one file per section, in alphabetical order within each section.
pub fn exported_tables() -> Vec<TableExport> {
    [
        profile::TABLES,
        catalog::TABLES,
        customers::TABLES,
        orders::TABLES,
        payments::TABLES,
        tables::TABLES,
        kitchen::TABLES,
        fleet::TABLES,
        loyalty::TABLES,
        pos::TABLES,
        analytics::TABLES,
        team_and_contracts::TABLES,
    ]
    .concat()
}

/// Lifecycle states of `data_export_jobs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataExportState {
    Queued,
    Running,
    Ready,
    Failed,
    Discarded,
    Expired,
}

impl DataExportState {
    pub const ALL: [Self; 6] = [
        Self::Queued,
        Self::Running,
        Self::Ready,
        Self::Failed,
        Self::Discarded,
        Self::Expired,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Discarded => "discarded",
            Self::Expired => "expired",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == raw)
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Queued => "data_export.state.queued",
            Self::Running => "data_export.state.running",
            Self::Ready => "data_export.state.ready",
            Self::Failed => "data_export.state.failed",
            Self::Discarded => "data_export.state.discarded",
            Self::Expired => "data_export.state.expired",
        }
    }
}

/// Builds a `SELECT json_object(...)` query for a single exported table using static identifiers.
/// Contains no `ORDER BY`, so SQLite never sorts the table in RAM (`temp_store = MEMORY`).
pub fn build_select_json_sql(spec: &TableExport) -> String {
    let alias = match spec.filter {
        TableFilter::MembersWithEmail => "m.",
        _ => "",
    };
    let mut pairs = Vec::with_capacity(spec.columns.len() + 1);
    for col in spec.columns {
        pairs.push(format!("'{col}', {alias}{col}"));
    }
    if spec.filter == TableFilter::MembersWithEmail {
        pairs.push("'email', a.email".to_owned());
    }
    let expr = pairs.join(", ");
    match spec.filter {
        TableFilter::ByEstablishmentId => {
            format!(
                "SELECT json_object({expr}) FROM {} WHERE establishment_id = ?",
                spec.table
            )
        }
        TableFilter::EstablishmentsById => {
            format!(
                "SELECT json_object({expr}) FROM {} WHERE id = ?",
                spec.table
            )
        }
        TableFilter::ContractItemsByEstablishment => {
            format!(
                "SELECT json_object({expr}) FROM {} WHERE contract_id IN (SELECT id FROM commercial_contracts WHERE establishment_id = ?)",
                spec.table
            )
        }
        TableFilter::MembersWithEmail => {
            format!(
                "SELECT json_object({expr}) FROM {} m LEFT JOIN accounts a ON a.id = m.account_id WHERE m.establishment_id = ?",
                spec.table
            )
        }
    }
}
