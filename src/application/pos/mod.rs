//! QR POS application services (Phase 10).

pub mod access;
pub mod closing;
pub mod consumers;
pub mod discarded_sales;
pub mod export;
pub mod late_payments;
pub mod movements;
pub mod pin;
mod pin_failures;
pub mod receipts;
pub mod sale_cancellation;
mod sale_pricing;
pub mod sale_progress;
mod sale_records;
pub mod sale_refunds;
mod sale_replay;
pub mod sales;
pub mod session_facts;
pub mod sessions;
pub mod setup;
pub mod stock;
pub mod tender_facts;
mod unattributed;

pub const COUNTER_CATALOG_CHANNEL: &str = "counter";
