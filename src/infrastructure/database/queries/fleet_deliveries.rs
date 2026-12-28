//! SQLite queries for QR Fleet deliveries, transitions, proofs, incidents, and append-only payouts.

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FleetDeliveryRow {
    pub id: String,
    pub source: String,
    pub order_id: Option<String>,
    pub external_reference: String,
    pub recipient_label: String,
    pub dropoff_address: String,
    pub notes: String,
    pub collect_centavos: i64,
    pub courier_id: Option<String>,
    pub courier_name: String,
    pub courier_fee_centavos: i64,
    pub state: String,
    pub proof_required: i64,
    pub proof_code_hash: Option<String>,
    pub proof_code_attempts: i64,
    pub assignment_no: i64,
    pub failure_attempt_no: i64,
    pub version: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FleetPayoutEntryRow {
    pub id: String,
    pub courier_id: String,
    pub courier_name: String,
    pub kind: String,
    pub amount_centavos: i64,
    pub delivery_id: Option<String>,
    pub reverses_entry_id: Option<String>,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CourierBalanceRow {
    pub courier_id: String,
    pub display_name: String,
    pub balance_centavos: i64,
}

pub struct NewDelivery<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub source: &'a str,
    pub order_id: Option<&'a str>,
    pub external_reference: &'a str,
    pub recipient_label: &'a str,
    pub dropoff_address: &'a str,
    pub notes: &'a str,
    pub collect_centavos: i64,
    pub proof_required: bool,
    pub proof_code_hash: Option<&'a str>,
    pub now_iso: &'a str,
}

pub async fn insert_delivery_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewDelivery<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT INTO fleet_deliveries (
            id, establishment_id, source, order_id, external_reference, recipient_label,
            dropoff_address, notes, collect_centavos, state, proof_required, proof_code_hash,
            version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, 1, ?, ?)
         ON CONFLICT (establishment_id, order_id)
           WHERE order_id IS NOT NULL AND state NOT IN ('cancelled', 'returned')
         DO NOTHING",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.source)
    .bind(input.order_id)
    .bind(input.external_reference)
    .bind(input.recipient_label)
    .bind(input.dropoff_address)
    .bind(input.notes)
    .bind(input.collect_centavos)
    .bind(i64::from(input.proof_required))
    .bind(input.proof_code_hash)
    .bind(input.now_iso)
    .bind(input.now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn list_active_deliveries(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<FleetDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, d.external_reference, d.recipient_label,
                d.dropoff_address, d.notes, d.collect_centavos, d.courier_id,
                COALESCE(c.display_name, '') AS courier_name,
                d.courier_fee_centavos, d.state, d.proof_required, d.proof_code_hash,
                d.proof_code_attempts, d.assignment_no, d.failure_attempt_no, d.version,
                d.created_at
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers c
           ON c.id = d.courier_id AND c.establishment_id = d.establishment_id
         WHERE d.establishment_id = ?
           AND d.state IN ('pending', 'assigned', 'picked_up', 'failed')
         ORDER BY CASE d.state WHEN 'failed' THEN 0 WHEN 'pending' THEN 1 WHEN 'assigned' THEN 2 ELSE 3 END ASC,
                  d.created_at ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_recent_history(
    pool: &SqlitePool,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<FleetDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, d.external_reference, d.recipient_label,
                d.dropoff_address, d.notes, d.collect_centavos, d.courier_id,
                COALESCE(c.display_name, '') AS courier_name,
                d.courier_fee_centavos, d.state, d.proof_required, d.proof_code_hash,
                d.proof_code_attempts, d.assignment_no, d.failure_attempt_no, d.version,
                d.created_at
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers c
           ON c.id = d.courier_id AND c.establishment_id = d.establishment_id
         WHERE d.establishment_id = ?
           AND d.state IN ('delivered', 'returned', 'cancelled')
         ORDER BY d.updated_at DESC LIMIT ?",
    )
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn list_deliveries_for_courier(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Vec<FleetDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, d.external_reference, d.recipient_label,
                d.dropoff_address, d.notes, d.collect_centavos, d.courier_id,
                COALESCE(c.display_name, '') AS courier_name,
                d.courier_fee_centavos, d.state, d.proof_required, d.proof_code_hash,
                d.proof_code_attempts, d.assignment_no, d.failure_attempt_no, d.version,
                d.created_at
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers c
           ON c.id = d.courier_id AND c.establishment_id = d.establishment_id
         WHERE d.establishment_id = ? AND d.courier_id = ?
           AND d.state IN ('assigned', 'picked_up', 'failed')
         ORDER BY CASE d.state WHEN 'picked_up' THEN 0 WHEN 'assigned' THEN 1 ELSE 2 END ASC,
                  d.created_at ASC",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_delivery_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<Option<FleetDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, d.external_reference, d.recipient_label,
                d.dropoff_address, d.notes, d.collect_centavos, d.courier_id,
                COALESCE(c.display_name, '') AS courier_name,
                d.courier_fee_centavos, d.state, d.proof_required, d.proof_code_hash,
                d.proof_code_attempts, d.assignment_no, d.failure_attempt_no, d.version,
                d.created_at
         FROM fleet_deliveries d
         LEFT JOIN fleet_couriers c
           ON c.id = d.courier_id AND c.establishment_id = d.establishment_id
         WHERE d.establishment_id = ? AND d.id = ?",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn transition_exists_for_idem_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    idempotency_key: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM fleet_delivery_transitions
            WHERE establishment_id = ? AND delivery_id = ? AND idempotency_key = ?
         )",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(idempotency_key)
    .fetch_one(&mut **tx)
    .await?)
}

pub struct DeliveryStateUpdate<'a> {
    pub establishment_id: &'a str,
    pub delivery_id: &'a str,
    pub expected_state: &'a str,
    pub expected_version: i64,
    pub to_state: &'a str,
    pub courier_id: Option<&'a str>,
    pub courier_fee_centavos: i64,
    pub assignment_no: i64,
    pub failure_attempt_no: i64,
    pub actor_role: &'a str,
    pub actor_account_id: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub now_iso: &'a str,
}

pub async fn apply_delivery_update_in(
    tx: &mut Transaction<'_, Sqlite>,
    u: DeliveryStateUpdate<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE fleet_deliveries SET
            state = ?1,
            courier_id = ?2,
            courier_fee_centavos = ?3,
            assignment_no = ?4,
            failure_attempt_no = ?5,
            version = version + 1,
            assigned_at = CASE WHEN ?1 = 'assigned' THEN ?6 ELSE assigned_at END,
            picked_up_at = CASE WHEN ?1 = 'picked_up' THEN ?6 ELSE picked_up_at END,
            delivered_at = CASE WHEN ?1 = 'delivered' THEN ?6 ELSE delivered_at END,
            failed_at = CASE WHEN ?1 = 'failed' THEN ?6 ELSE failed_at END,
            returned_at = CASE WHEN ?1 = 'returned' THEN ?6 ELSE returned_at END,
            cancelled_at = CASE WHEN ?1 = 'cancelled' THEN ?6 ELSE cancelled_at END,
            updated_at = ?6
         WHERE establishment_id = ?7 AND id = ?8 AND state = ?9 AND version = ?10",
    )
    .bind(u.to_state)
    .bind(u.courier_id)
    .bind(u.courier_fee_centavos)
    .bind(u.assignment_no)
    .bind(u.failure_attempt_no)
    .bind(u.now_iso)
    .bind(u.establishment_id)
    .bind(u.delivery_id)
    .bind(u.expected_state)
    .bind(u.expected_version)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO fleet_delivery_transitions (
            id, establishment_id, delivery_id, from_state, to_state,
            actor_role, actor_account_id, idempotency_key, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(u.establishment_id)
    .bind(u.delivery_id)
    .bind(u.expected_state)
    .bind(u.to_state)
    .bind(u.actor_role)
    .bind(u.actor_account_id)
    .bind(u.idempotency_key)
    .bind(u.now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

pub async fn increment_proof_attempts_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE fleet_deliveries SET proof_code_attempts = proof_code_attempts + 1
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub struct NewProof<'a> {
    pub establishment_id: &'a str,
    pub delivery_id: &'a str,
    pub kind: &'a str,
    pub note: &'a str,
    pub code_verified: bool,
    pub captured_by: Option<&'a str>,
    pub now_iso: &'a str,
}

pub async fn insert_proof_in(
    tx: &mut Transaction<'_, Sqlite>,
    proof: NewProof<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_delivery_proofs (
            id, establishment_id, delivery_id, kind, note, code_verified,
            captured_at, captured_by_account_id
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(proof.establishment_id)
    .bind(proof.delivery_id)
    .bind(proof.kind)
    .bind(proof.note)
    .bind(i64::from(proof.code_verified))
    .bind(proof.now_iso)
    .bind(proof.captured_by)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn insert_incident_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    reason_code: &str,
    note: &str,
    reported_by: Option<&str>,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_delivery_incidents (
            id, establishment_id, delivery_id, reason_code, note,
            reported_by_account_id, reported_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(reason_code)
    .bind(note)
    .bind(reported_by)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub struct NewPayoutEntry<'a> {
    pub establishment_id: &'a str,
    pub courier_id: &'a str,
    pub kind: &'a str,
    pub amount_centavos: i64,
    pub delivery_id: Option<&'a str>,
    pub reverses_entry_id: Option<&'a str>,
    pub note: &'a str,
    pub created_by_account_id: Option<&'a str>,
    pub now_iso: &'a str,
}

/// Appends an immutable entry to `fleet_courier_payout_entries`.
/// SQLite triggers forbid `UPDATE`/`DELETE`; single `delivery_fee` per delivery enforced.
pub async fn append_payout_entry_in(
    tx: &mut Transaction<'_, Sqlite>,
    entry: NewPayoutEntry<'_>,
) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT INTO fleet_courier_payout_entries (
            id, establishment_id, courier_id, kind, amount_centavos,
            delivery_id, reverses_entry_id, note, created_by_account_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (delivery_id) WHERE kind = 'delivery_fee' AND delivery_id IS NOT NULL
         DO NOTHING",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(entry.establishment_id)
    .bind(entry.courier_id)
    .bind(entry.kind)
    .bind(entry.amount_centavos)
    .bind(entry.delivery_id)
    .bind(entry.reverses_entry_id)
    .bind(entry.note)
    .bind(entry.created_by_account_id)
    .bind(entry.now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn get_payout_entry_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    entry_id: &str,
) -> AppResult<Option<(String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT courier_id, amount_centavos FROM fleet_courier_payout_entries
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn payout_entry_already_reversed_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    entry_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM fleet_courier_payout_entries
            WHERE establishment_id = ? AND kind = 'reversal' AND reverses_entry_id = ?
         )",
    )
    .bind(establishment_id)
    .bind(entry_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn list_payout_balances<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<CourierBalanceRow>> {
    Ok(sqlx::query_as(
        "SELECT c.id AS courier_id, c.display_name,
                COALESCE(SUM(p.amount_centavos), 0) AS balance_centavos
         FROM fleet_couriers c
         LEFT JOIN fleet_courier_payout_entries p
           ON p.courier_id = c.id AND p.establishment_id = c.establishment_id
         WHERE c.establishment_id = ?
         GROUP BY c.id, c.display_name
         ORDER BY c.display_name ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

pub async fn list_recent_payout_entries(
    pool: &SqlitePool,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<FleetPayoutEntryRow>> {
    Ok(sqlx::query_as(
        "SELECT p.id, p.courier_id, c.display_name AS courier_name, p.kind,
                p.amount_centavos, p.delivery_id, p.reverses_entry_id, p.note, p.created_at
         FROM fleet_courier_payout_entries p
         JOIN fleet_couriers c
           ON c.id = p.courier_id AND c.establishment_id = p.establishment_id
         WHERE p.establishment_id = ?
         ORDER BY p.created_at DESC LIMIT ?",
    )
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn list_cancellable_order_deliveries_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<FleetDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, d.external_reference, d.recipient_label,
                d.dropoff_address, d.notes, d.collect_centavos, d.courier_id,
                '' AS courier_name, d.courier_fee_centavos, d.state, d.proof_required,
                d.proof_code_hash, d.proof_code_attempts, d.assignment_no, d.failure_attempt_no,
                d.version, d.created_at
         FROM fleet_deliveries d
         WHERE d.establishment_id = ? AND d.order_id = ? AND d.state IN ('pending', 'assigned')",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?)
}

/// Deliveries of a completed order that nobody has to make any more: those never assigned, and
/// those already back in the queue at `completed_at`. A delivery that a courier or the store put
/// back in the queue after that instant is a decision of a person and stays.
pub async fn list_waiting_at_completion_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    completed_at: &str,
) -> AppResult<Vec<FleetDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.source, d.order_id, d.external_reference, d.recipient_label,
                d.dropoff_address, d.notes, d.collect_centavos, d.courier_id,
                '' AS courier_name, d.courier_fee_centavos, d.state, d.proof_required,
                d.proof_code_hash, d.proof_code_attempts, d.assignment_no, d.failure_attempt_no,
                d.version, d.created_at
         FROM fleet_deliveries d
         WHERE d.establishment_id = ? AND d.order_id = ? AND d.state = 'pending'
           AND (d.assignment_no = 0
                OR unixepoch(d.updated_at, 'subsec') <= unixepoch(?, 'subsec'))",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(completed_at)
    .fetch_all(&mut **tx)
    .await?)
}

/// `(fulfillment, total, address)` of an order that is `ready`.
pub async fn order_delivery_view_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<(String, i64, String)>> {
    let row: Option<(String, i64, Option<String>)> = sqlx::query_as(
        "SELECT o.fulfillment, o.total_centavos,
                (SELECT TRIM(COALESCE(d.street, '') || ' ' || COALESCE(d.street_number, '') ||
                             CASE WHEN COALESCE(d.neighborhood_label, '') <> '' THEN ', ' || d.neighborhood_label ELSE '' END)
                 FROM order_delivery_details d
                 WHERE d.establishment_id = o.establishment_id AND d.order_id = o.id) AS addr
         FROM orders o
         WHERE o.establishment_id = ? AND o.id = ? AND o.channel <> 'external'
           AND o.state = 'ready'",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(f, t, a)| {
        (
            f,
            t,
            a.filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "—".into()),
        )
    }))
}
