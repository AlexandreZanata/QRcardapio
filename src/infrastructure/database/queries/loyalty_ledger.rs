//! Append-only queries for QR Loyalty ledger entries and FEFO lot allocations.

use chrono::NaiveDate;
use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::domain::loyalty::OpenCreditLot;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LedgerEntryRow {
    pub id: String,
    pub establishment_id: String,
    pub wallet_id: String,
    pub seq: i64,
    pub kind: String,
    pub points: i64,
    pub source_event_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub source_order_id: Option<String>,
    pub reverses_entry_id: Option<String>,
    pub redemption_id: Option<String>,
    pub campaign_id: Option<String>,
    pub rule_version: Option<i64>,
    pub expires_on: Option<String>,
    pub reason: String,
    pub created_by: Option<String>,
    pub occurred_at: String,
}

pub struct NewLedgerEntry<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub wallet_id: &'a str,
    pub seq: i64,
    pub kind: &'a str,
    pub points: i64,
    pub source_event_id: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub source_order_id: Option<&'a str>,
    pub reverses_entry_id: Option<&'a str>,
    pub redemption_id: Option<&'a str>,
    pub campaign_id: Option<&'a str>,
    pub rule_version: Option<i64>,
    pub expires_on: Option<&'a str>,
    pub reason: &'a str,
    pub created_by: Option<&'a str>,
    pub occurred_at: &'a str,
}

pub async fn insert_entry_in(
    tx: &mut Transaction<'_, Sqlite>,
    entry: NewLedgerEntry<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_ledger_entries (
            id, establishment_id, wallet_id, seq, kind, points,
            source_event_id, idempotency_key, source_order_id, reverses_entry_id,
            redemption_id, campaign_id, rule_version, expires_on, reason, created_by, occurred_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(entry.id)
    .bind(entry.establishment_id)
    .bind(entry.wallet_id)
    .bind(entry.seq)
    .bind(entry.kind)
    .bind(entry.points)
    .bind(entry.source_event_id)
    .bind(entry.idempotency_key)
    .bind(entry.source_order_id)
    .bind(entry.reverses_entry_id)
    .bind(entry.redemption_id)
    .bind(entry.campaign_id)
    .bind(entry.rule_version)
    .bind(entry.expires_on)
    .bind(entry.reason)
    .bind(entry.created_by)
    .bind(entry.occurred_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn insert_allocation_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    debit_entry_id: &str,
    credit_entry_id: &str,
    points: i64,
    created_at: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_lot_allocations (
            id, establishment_id, debit_entry_id, credit_entry_id, points, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(debit_entry_id)
    .bind(credit_entry_id)
    .bind(points)
    .bind(created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_entry<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    entry_id: &str,
) -> AppResult<Option<LedgerEntryRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, wallet_id, seq, kind, points,
                source_event_id, idempotency_key, source_order_id, reverses_entry_id,
                redemption_id, campaign_id, rule_version, expires_on, reason, created_by, occurred_at
         FROM loyalty_ledger_entries WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(entry_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn find_by_idempotency<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<LedgerEntryRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, wallet_id, seq, kind, points,
                source_event_id, idempotency_key, source_order_id, reverses_entry_id,
                redemption_id, campaign_id, rule_version, expires_on, reason, created_by, occurred_at
         FROM loyalty_ledger_entries WHERE establishment_id = ? AND idempotency_key = ?",
    )
    .bind(establishment_id)
    .bind(idempotency_key)
    .fetch_optional(executor)
    .await?)
}

pub async fn find_order_credit<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<LedgerEntryRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, wallet_id, seq, kind, points,
                source_event_id, idempotency_key, source_order_id, reverses_entry_id,
                redemption_id, campaign_id, rule_version, expires_on, reason, created_by, occurred_at
         FROM loyalty_ledger_entries
         WHERE establishment_id = ? AND source_order_id = ? AND kind = 'order_credit'",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn list_for_wallet<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
    limit: i64,
    offset: i64,
) -> AppResult<Vec<LedgerEntryRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, wallet_id, seq, kind, points,
                source_event_id, idempotency_key, source_order_id, reverses_entry_id,
                redemption_id, campaign_id, rule_version, expires_on, reason, created_by, occurred_at
         FROM loyalty_ledger_entries
         WHERE establishment_id = ? AND wallet_id = ?
         ORDER BY seq DESC LIMIT ? OFFSET ?",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(executor)
    .await?)
}

pub async fn list_recent_for_establishment<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<LedgerEntryRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, wallet_id, seq, kind, points,
                source_event_id, idempotency_key, source_order_id, reverses_entry_id,
                redemption_id, campaign_id, rule_version, expires_on, reason, created_by, occurred_at
         FROM loyalty_ledger_entries
         WHERE establishment_id = ?
         ORDER BY occurred_at DESC, id DESC LIMIT ?",
    )
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn sum_reversed_and_expired_for_credit<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    credit_entry_id: &str,
) -> AppResult<(i64, i64)> {
    let row: (i64, i64) = sqlx::query_as(
        "SELECT
            COALESCE(SUM(CASE WHEN kind = 'reversal' AND points < 0 THEN -points ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN kind = 'expiration' AND points < 0 THEN -points ELSE 0 END), 0)
         FROM loyalty_ledger_entries
         WHERE establishment_id = ? AND reverses_entry_id = ?",
    )
    .bind(establishment_id)
    .bind(credit_entry_id)
    .fetch_one(executor)
    .await?;
    Ok(row)
}

pub async fn manual_points_by_actor_since<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    actor_account_id: &str,
    since_iso: &str,
) -> AppResult<i64> {
    let sum: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(ABS(points)), 0)
         FROM loyalty_ledger_entries
         WHERE establishment_id = ? AND created_by = ?
           AND kind IN ('manual_credit', 'manual_debit')
           AND occurred_at >= ?",
    )
    .bind(establishment_id)
    .bind(actor_account_id)
    .bind(since_iso)
    .fetch_one(executor)
    .await?;
    Ok(sum)
}

#[derive(sqlx::FromRow)]
struct CreditLotDbRow {
    id: String,
    expires_on: String,
    seq: i64,
    remaining_points: i64,
}

/// Returns open positive credit lots for a wallet with remaining unexpired balance.
pub async fn open_credit_lots<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
) -> AppResult<Vec<OpenCreditLot>> {
    let rows: Vec<CreditLotDbRow> = sqlx::query_as(
        "SELECT e.id, e.expires_on, e.seq,
                e.points
                - COALESCE((SELECT SUM(a.points) FROM loyalty_lot_allocations a
                            WHERE a.establishment_id = e.establishment_id AND a.credit_entry_id = e.id), 0)
                - COALESCE((SELECT SUM(-r.points) FROM loyalty_ledger_entries r
                            WHERE r.establishment_id = e.establishment_id
                              AND r.reverses_entry_id = e.id
                              AND r.kind IN ('reversal', 'expiration')
                              AND r.points < 0), 0) AS remaining_points
         FROM loyalty_ledger_entries e
         WHERE e.establishment_id = ? AND e.wallet_id = ?
           AND e.kind IN ('manual_credit', 'order_credit')
           AND e.expires_on IS NOT NULL
         ORDER BY e.expires_on ASC, e.seq ASC",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .fetch_all(executor)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let expires_on = NaiveDate::parse_from_str(&r.expires_on, "%Y-%m-%d").ok()?;
            (r.remaining_points > 0).then_some(OpenCreditLot {
                entry_id: r.id,
                expires_on,
                seq: r.seq,
                remaining_points: r.remaining_points,
            })
        })
        .collect())
}

#[derive(sqlx::FromRow)]
pub struct ExpiredLotCandidate {
    pub establishment_id: String,
    pub wallet_id: String,
    pub credit_entry_id: String,
    pub expires_on: String,
    pub remaining_points: i64,
}

/// Lists credit lots strictly past `today` (expires_on < today) without an existing expiration entry.
pub async fn due_expired_lots<'e>(
    executor: impl SqliteExecutor<'e>,
    today_iso: &str,
    wallet_filter: Option<(&str, &str)>,
    limit: i64,
) -> AppResult<Vec<ExpiredLotCandidate>> {
    let (est_opt, wal_opt) = match wallet_filter {
        Some((e, w)) => (Some(e), Some(w)),
        None => (None, None),
    };
    Ok(sqlx::query_as(
        "SELECT establishment_id, wallet_id, credit_entry_id, expires_on, remaining_points
         FROM (
             SELECT e.establishment_id, e.wallet_id, e.id AS credit_entry_id, e.expires_on, e.seq,
                    e.points
                    - COALESCE((SELECT SUM(a.points) FROM loyalty_lot_allocations a
                                WHERE a.establishment_id = e.establishment_id AND a.credit_entry_id = e.id), 0)
                    - COALESCE((SELECT SUM(-r.points) FROM loyalty_ledger_entries r
                                WHERE r.establishment_id = e.establishment_id
                                  AND r.reverses_entry_id = e.id
                                  AND r.kind IN ('reversal', 'expiration')
                                  AND r.points < 0), 0) AS remaining_points
             FROM loyalty_ledger_entries e
             WHERE e.kind IN ('manual_credit', 'order_credit')
               AND e.expires_on IS NOT NULL
               AND e.expires_on < ?
               AND (? IS NULL OR (e.establishment_id = ? AND e.wallet_id = ?))
               AND NOT EXISTS (
                   SELECT 1 FROM loyalty_ledger_entries ex
                   WHERE ex.reverses_entry_id = e.id AND ex.kind = 'expiration'
               )
         )
         WHERE remaining_points > 0
         ORDER BY expires_on ASC, seq ASC
         LIMIT ?",
    )
    .bind(today_iso)
    .bind(est_opt)
    .bind(est_opt)
    .bind(wal_opt)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn export_rows<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<(String, String, i64, String, i64, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT w.id, w.customer_id, w.balance_points, e.kind, e.points, e.reason, e.occurred_at
         FROM loyalty_wallets w
         JOIN loyalty_ledger_entries e
           ON e.establishment_id = w.establishment_id AND e.wallet_id = w.id
         WHERE w.establishment_id = ?
         ORDER BY w.id, e.seq ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

/// Closes a customer's loyalty wallet and appends a `forfeiture` entry if positive balance remains (LGPD erasure).
pub async fn forfeit_on_erasure_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    customer_id: &str,
    now_iso: &str,
) -> AppResult<()> {
    let Some(wallet) =
        super::loyalty_wallets::find_wallet_by_customer(&mut **tx, establishment_id, customer_id)
            .await?
    else {
        return Ok(());
    };
    if wallet.balance_points > 0 {
        let entry_id = Uuid::now_v7().to_string();
        insert_entry_in(
            tx,
            NewLedgerEntry {
                id: &entry_id,
                establishment_id,
                wallet_id: &wallet.id,
                seq: wallet.next_seq,
                kind: crate::domain::loyalty::EntryKind::Forfeiture.as_str(),
                points: -wallet.balance_points,
                source_event_id: None,
                idempotency_key: Some(&format!("forfeiture:{}", wallet.id)),
                source_order_id: None,
                reverses_entry_id: None,
                redemption_id: None,
                campaign_id: None,
                rule_version: None,
                expires_on: None,
                reason: "lgpd_erasure",
                created_by: None,
                occurred_at: now_iso,
            },
        )
        .await?;
        super::loyalty_wallets::update_wallet_projection_in(
            tx,
            establishment_id,
            &wallet.id,
            -wallet.balance_points,
            wallet.next_seq + 1,
        )
        .await?;
    }
    super::loyalty_wallets::void_pending_redemptions_for_wallet_in(
        tx,
        establishment_id,
        &wallet.id,
        now_iso,
    )
    .await?;
    super::loyalty_wallets::close_wallet_in(tx, establishment_id, &wallet.id, now_iso).await?;
    Ok(())
}
