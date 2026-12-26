//! QR POS (Phase 10) integration tests: cash sessions, counter sales, refunds, table bills,
//! access rules, HTTP, and the rules of its migration (POS-01..POS-15).

#[path = "commercial/support.rs"]
mod support;

#[path = "pos/access.rs"]
mod access;
#[path = "pos/actions.rs"]
mod actions;
#[path = "pos/analytics.rs"]
mod analytics;
#[path = "pos/approval.rs"]
mod approval;
#[path = "pos/bill_refunds.rs"]
mod bill_refunds;
#[path = "pos/cash_sessions.rs"]
mod cash_sessions;
#[path = "pos/closing_report.rs"]
mod closing_report;
#[path = "pos/export.rs"]
mod export;
#[path = "pos/forms.rs"]
mod forms;
#[path = "pos/harness.rs"]
mod harness;
#[path = "pos/http.rs"]
mod http;
#[path = "pos/late_payments.rs"]
mod late_payments;
#[path = "pos/limits.rs"]
mod limits;
#[path = "pos/module_access.rs"]
mod module_access;
#[path = "pos/persistence.rs"]
mod persistence;
#[path = "pos/refund_sessions.rs"]
mod refund_sessions;
#[path = "pos/refunds.rs"]
mod refunds;
#[path = "pos/sale_replay.rs"]
mod sale_replay;
#[path = "pos/sales.rs"]
mod sales;
#[path = "pos/screens.rs"]
mod screens;
#[path = "pos/table_bills.rs"]
mod table_bills;
