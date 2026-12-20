//! QR Tables application layer: controlled sessions, rotating join codes, in-venue ordering,
//! waiter calls, bill splits, item transfers, and party transfers.

pub mod access;
pub mod orders;
pub mod sessions;

pub const TABLE_CATALOG_CHANNEL: &str = "table";
pub const TABLE_COOKIE_NAME: &str = "qr_table_session";
