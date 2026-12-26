//! SQLite queries for kitchen tickets, items, transitions, and delay alerts.

use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::commerce::state_machine::PreparationState;
use crate::domain::kitchen::DelayKind;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenTicketRow {
    pub id: String,
    pub station_id: String,
    pub order_id: Option<String>,
    pub order_number: Option<i64>,
    pub source: String,
    pub label: String,
    pub notes: String,
    pub status: String,
    pub priority: i64,
    pub promised_at: Option<String>,
    pub release_at: Option<String>,
    pub scheduled_for: Option<String>,
    pub version: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenTicketItemRow {
    pub id: String,
    pub ticket_id: String,
    pub order_item_id: Option<String>,
    pub product_id: Option<String>,
    pub item_name: String,
    pub quantity: i64,
    pub notes: String,
    pub state: String,
    pub version: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KitchenDelayAlertRow {
    pub id: String,
    pub ticket_id: String,
    pub kind: String,
    pub triggered_at: String,
    pub acknowledged_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StationSummaryCounts {
    pub station_id: String,
    pub queued: i64,
    pub in_progress: i64,
    pub ready: i64,
}

pub struct NewTicket<'a> {
    pub establishment_id: &'a str,
    pub station_id: &'a str,
    pub order_id: Option<&'a str>,
    pub order_number: Option<i64>,
    pub source: &'a str,
    pub label: &'a str,
    pub notes: &'a str,
    pub priority: i64,
    pub promised_at: Option<&'a str>,
    pub created_at: &'a str,
}

pub struct NewTicketItem<'a> {
    pub order_item_id: Option<&'a str>,
    pub product_id: Option<&'a str>,
    pub item_name: &'a str,
    pub quantity: i64,
    pub notes: &'a str,
}

/// Inserts a ticket if absent (idempotent on `(establishment_id, order_id, station_id)`).
/// Returns `Some(ticket_id)` only when newly inserted.
pub async fn insert_ticket_with_items_in(
    tx: &mut Transaction<'_, Sqlite>,
    ticket: NewTicket<'_>,
    items: &[NewTicketItem<'_>],
) -> AppResult<Option<String>> {
    let ticket_id = Uuid::now_v7().to_string();
    let inserted = sqlx::query(
        "INSERT INTO kitchen_tickets (
            id, establishment_id, station_id, order_id, order_number, source,
            label, notes, status, priority, promised_at, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?, 1, ?, ?)
         ON CONFLICT (establishment_id, order_id, station_id) WHERE order_id IS NOT NULL DO NOTHING",
    )
    .bind(&ticket_id)
    .bind(ticket.establishment_id)
    .bind(ticket.station_id)
    .bind(ticket.order_id)
    .bind(ticket.order_number)
    .bind(ticket.source)
    .bind(ticket.label)
    .bind(ticket.notes)
    .bind(ticket.priority)
    .bind(ticket.promised_at)
    .bind(ticket.created_at)
    .bind(ticket.created_at)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(None);
    }
    for item in items {
        let item_id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO kitchen_ticket_items (
                id, establishment_id, ticket_id, order_item_id, product_id,
                item_name, quantity, notes, state, version, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'queued', 1, ?, ?)",
        )
        .bind(&item_id)
        .bind(ticket.establishment_id)
        .bind(&ticket_id)
        .bind(item.order_item_id)
        .bind(item.product_id)
        .bind(item.item_name)
        .bind(item.quantity)
        .bind(item.notes)
        .bind(ticket.created_at)
        .bind(ticket.created_at)
        .execute(&mut **tx)
        .await?;
    }
    Ok(Some(ticket_id))
}

pub async fn insert_ticket_release_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
    release_at_utc: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO kitchen_ticket_releases (ticket_id, establishment_id, release_at)
         VALUES (?, ?, ?)
         ON CONFLICT (ticket_id) DO NOTHING",
    )
    .bind(ticket_id)
    .bind(establishment_id)
    .bind(release_at_utc)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Brings any future `release_at` of an order's tickets forward to `target_release_iso`.
/// Returns the affected `station_id`s (possibly duplicated if an order had multiple tickets).
pub async fn advance_future_releases_for_order_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    target_release_iso: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "UPDATE kitchen_ticket_releases
         SET release_at = ?1
         WHERE establishment_id = ?2
           AND release_at > ?1
           AND ticket_id IN (
               SELECT id FROM kitchen_tickets
               WHERE establishment_id = ?2 AND order_id = ?3
           )
         RETURNING (
             SELECT station_id FROM kitchen_tickets t
             WHERE t.id = kitchen_ticket_releases.ticket_id
               AND t.establishment_id = kitchen_ticket_releases.establishment_id
         )",
    )
    .bind(target_release_iso)
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn station_counts(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<StationSummaryCounts>> {
    let now_iso = crate::domain::delivery::schedule::normalize_slot_utc(chrono::Utc::now());
    Ok(sqlx::query_as(
        "SELECT t.station_id,
                COALESCE(SUM(CASE WHEN t.status = 'queued' THEN 1 ELSE 0 END), 0) AS queued,
                COALESCE(SUM(CASE WHEN t.status = 'in_progress' THEN 1 ELSE 0 END), 0) AS in_progress,
                COALESCE(SUM(CASE WHEN t.status = 'ready' THEN 1 ELSE 0 END), 0) AS ready
         FROM kitchen_tickets t
         LEFT JOIN kitchen_ticket_releases r
           ON r.ticket_id = t.id AND r.establishment_id = t.establishment_id
         WHERE t.establishment_id = ?1
           AND t.status IN ('queued', 'in_progress', 'ready')
           AND (r.release_at IS NULL OR r.release_at <= ?2)
         GROUP BY t.station_id",
    )
    .bind(establishment_id)
    .bind(now_iso)
    .fetch_all(pool)
    .await?)
}

pub async fn list_active_tickets_for_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<Vec<KitchenTicketRow>> {
    let now_iso = crate::domain::delivery::schedule::normalize_slot_utc(chrono::Utc::now());
    list_active_tickets_for_station_at(pool, establishment_id, station_id, &now_iso).await
}

pub async fn list_active_tickets_for_station_at(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    now_iso: &str,
) -> AppResult<Vec<KitchenTicketRow>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.station_id, t.order_id, t.order_number, t.source, t.label, t.notes,
                t.status, t.priority, t.promised_at, r.release_at, so.scheduled_for,
                t.version, t.created_at
         FROM kitchen_tickets t
         LEFT JOIN kitchen_ticket_releases r
           ON r.ticket_id = t.id AND r.establishment_id = t.establishment_id
         LEFT JOIN scheduled_orders so
           ON so.order_id = t.order_id AND so.establishment_id = t.establishment_id
         WHERE t.establishment_id = ?1 AND t.station_id = ?2
           AND t.status IN ('queued', 'in_progress', 'ready')
           AND (r.release_at IS NULL OR r.release_at <= ?3)
         ORDER BY t.priority DESC, COALESCE(t.promised_at, r.release_at, t.created_at) ASC, t.created_at ASC",
    )
    .bind(establishment_id)
    .bind(station_id)
    .bind(now_iso)
    .fetch_all(pool)
    .await?)
}

pub async fn list_upcoming_tickets_for_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    now_iso: &str,
    horizon_iso: &str,
) -> AppResult<Vec<KitchenTicketRow>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.station_id, t.order_id, t.order_number, t.source, t.label, t.notes,
                t.status, t.priority, t.promised_at, r.release_at, so.scheduled_for,
                t.version, t.created_at
         FROM kitchen_tickets t
         INNER JOIN kitchen_ticket_releases r
           ON r.ticket_id = t.id AND r.establishment_id = t.establishment_id
         LEFT JOIN scheduled_orders so
           ON so.order_id = t.order_id AND so.establishment_id = t.establishment_id
         WHERE t.establishment_id = ?1 AND t.station_id = ?2
           AND t.status IN ('queued', 'in_progress', 'ready')
           AND r.release_at > ?3 AND r.release_at <= ?4
         ORDER BY r.release_at ASC, t.created_at ASC
         LIMIT 20",
    )
    .bind(establishment_id)
    .bind(station_id)
    .bind(now_iso)
    .bind(horizon_iso)
    .fetch_all(pool)
    .await?)
}

pub async fn list_items_for_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<Vec<KitchenTicketItemRow>> {
    Ok(sqlx::query_as(
        "SELECT i.id, i.ticket_id, i.order_item_id, i.product_id, i.item_name, i.quantity,
                i.notes, i.state, i.version
         FROM kitchen_ticket_items i
         JOIN kitchen_tickets t
           ON t.id = i.ticket_id AND t.establishment_id = i.establishment_id
         WHERE i.establishment_id = ? AND t.station_id = ?
           AND t.status IN ('queued', 'in_progress', 'ready')
         ORDER BY i.created_at ASC, i.id ASC",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_items_for_tickets(
    pool: &SqlitePool,
    establishment_id: &str,
    ticket_ids: &[String],
) -> AppResult<Vec<KitchenTicketItemRow>> {
    if ticket_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb: sqlx::QueryBuilder<Sqlite> = sqlx::QueryBuilder::new(
        "SELECT id, ticket_id, order_item_id, product_id, item_name, quantity,
                notes, state, version
         FROM kitchen_ticket_items
         WHERE establishment_id = ",
    );
    qb.push_bind(establishment_id);
    qb.push(" AND ticket_id IN (");
    let mut sep = qb.separated(", ");
    for id in ticket_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(") ORDER BY created_at ASC, id ASC");
    Ok(qb.build_query_as().fetch_all(pool).await?)
}

pub async fn list_active_alerts_for_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<Vec<KitchenDelayAlertRow>> {
    Ok(sqlx::query_as(
        "SELECT a.id, a.ticket_id, a.kind, a.triggered_at, a.acknowledged_at
         FROM kitchen_delay_alerts a
         JOIN kitchen_tickets t
           ON t.id = a.ticket_id AND t.establishment_id = a.establishment_id
         WHERE a.establishment_id = ? AND t.station_id = ? AND a.resolved_at IS NULL",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_recent_history(
    pool: &SqlitePool,
    establishment_id: &str,
    limit: i64,
) -> AppResult<Vec<KitchenTicketRow>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.station_id, t.order_id, t.order_number, t.source, t.label, t.notes,
                t.status, t.priority, t.promised_at, r.release_at, so.scheduled_for,
                t.version, t.created_at
         FROM kitchen_tickets t
         LEFT JOIN kitchen_ticket_releases r
           ON r.ticket_id = t.id AND r.establishment_id = t.establishment_id
         LEFT JOIN scheduled_orders so
           ON so.order_id = t.order_id AND so.establishment_id = t.establishment_id
         WHERE t.establishment_id = ? AND t.status IN ('handed_off', 'cancelled')
         ORDER BY t.updated_at DESC LIMIT ?",
    )
    .bind(establishment_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Clone)]
pub struct TicketItemContext {
    pub id: String,
    pub ticket_id: String,
    pub station_id: String,
    pub order_id: Option<String>,
    pub ticket_status: String,
    pub state: String,
    pub version: i64,
}

pub async fn get_item_context_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    item_id: &str,
) -> AppResult<Option<TicketItemContext>> {
    let row = sqlx::query(
        "SELECT i.id, i.ticket_id, t.station_id, t.order_id, t.status AS ticket_status,
                i.state, i.version
         FROM kitchen_ticket_items i
         JOIN kitchen_tickets t
           ON t.id = i.ticket_id AND t.establishment_id = i.establishment_id
         WHERE i.establishment_id = ? AND i.id = ?",
    )
    .bind(establishment_id)
    .bind(item_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|r| TicketItemContext {
        id: r.get("id"),
        ticket_id: r.get("ticket_id"),
        station_id: r.get("station_id"),
        order_id: r.get("order_id"),
        ticket_status: r.get("ticket_status"),
        state: r.get("state"),
        version: r.get("version"),
    }))
}

pub struct ItemStateUpdate<'a> {
    pub establishment_id: &'a str,
    pub item_id: &'a str,
    pub expected_version: i64,
    pub from_state: PreparationState,
    pub to_state: PreparationState,
    pub actor_role: &'a str,
    pub actor_account_id: Option<&'a str>,
    pub now_iso: &'a str,
}

pub async fn update_item_state_in(
    tx: &mut Transaction<'_, Sqlite>,
    update: ItemStateUpdate<'_>,
) -> AppResult<bool> {
    let updated = sqlx::query(
        "UPDATE kitchen_ticket_items SET
            state = ?1,
            version = version + 1,
            started_at = CASE WHEN ?1 = 'in_progress' THEN COALESCE(started_at, ?2) ELSE started_at END,
            ready_at = CASE WHEN ?1 = 'ready' THEN COALESCE(ready_at, ?2) ELSE ready_at END,
            handed_off_at = CASE WHEN ?1 = 'handed_off' THEN COALESCE(handed_off_at, ?2) ELSE handed_off_at END,
            cancelled_at = CASE WHEN ?1 = 'cancelled' THEN COALESCE(cancelled_at, ?2) ELSE cancelled_at END,
            updated_at = ?2
         WHERE establishment_id = ?3 AND id = ?4 AND state = ?5 AND version = ?6",
    )
    .bind(update.to_state.as_str())
    .bind(update.now_iso)
    .bind(update.establishment_id)
    .bind(update.item_id)
    .bind(update.from_state.as_str())
    .bind(update.expected_version)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO kitchen_ticket_transitions (
            id, establishment_id, ticket_id, ticket_item_id, from_state, to_state,
            actor_role, actor_account_id, created_at
         ) SELECT ?, establishment_id, ticket_id, id, ?, ?, ?, ?, ?
           FROM kitchen_ticket_items WHERE establishment_id = ? AND id = ?",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(update.from_state.as_str())
    .bind(update.to_state.as_str())
    .bind(update.actor_role)
    .bind(update.actor_account_id)
    .bind(update.now_iso)
    .bind(update.establishment_id)
    .bind(update.item_id)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

pub async fn ticket_item_states_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
) -> AppResult<Vec<PreparationState>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM kitchen_ticket_items WHERE establishment_id = ? AND ticket_id = ?",
    )
    .bind(establishment_id)
    .bind(ticket_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|s| {
            s.parse::<PreparationState>()
                .map_err(|_| AppError::Internal("invalid kitchen item state".into()))
        })
        .collect()
}

pub async fn update_ticket_status_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
    new_status: PreparationState,
    now_iso: &str,
) -> AppResult<bool> {
    let updated = sqlx::query(
        "UPDATE kitchen_tickets SET
            status = ?1,
            version = version + 1,
            started_at = CASE WHEN ?1 = 'in_progress' THEN COALESCE(started_at, ?2) ELSE started_at END,
            ready_at = CASE WHEN ?1 = 'ready' THEN COALESCE(ready_at, ?2) ELSE ready_at END,
            handed_off_at = CASE WHEN ?1 = 'handed_off' THEN COALESCE(handed_off_at, ?2) ELSE handed_off_at END,
            cancelled_at = CASE WHEN ?1 = 'cancelled' THEN COALESCE(cancelled_at, ?2) ELSE cancelled_at END,
            updated_at = ?2
         WHERE establishment_id = ?3 AND id = ?4 AND status <> ?1",
    )
    .bind(new_status.as_str())
    .bind(now_iso)
    .bind(establishment_id)
    .bind(ticket_id)
    .execute(&mut **tx)
    .await?;
    Ok(updated.rows_affected() == 1)
}

pub async fn list_tickets_for_order_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<(String, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT id, station_id, status FROM kitchen_tickets
         WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn list_cancellable_items_for_ticket_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
) -> AppResult<Vec<(String, String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT id, state, version FROM kitchen_ticket_items
         WHERE establishment_id = ? AND ticket_id = ?
           AND state IN ('queued', 'in_progress', 'ready')",
    )
    .bind(establishment_id)
    .bind(ticket_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn ensure_delay_alert(
    pool: &SqlitePool,
    establishment_id: &str,
    ticket_id: &str,
    kind: DelayKind,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO kitchen_delay_alerts (id, establishment_id, ticket_id, kind, triggered_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (ticket_id, kind) WHERE resolved_at IS NULL DO NOTHING",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(ticket_id)
    .bind(kind.as_str())
    .bind(now_iso)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn resolve_alerts_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE kitchen_delay_alerts SET resolved_at = ?
         WHERE establishment_id = ? AND ticket_id = ? AND resolved_at IS NULL",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(ticket_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn acknowledge_alert(
    pool: &SqlitePool,
    establishment_id: &str,
    alert_id: &str,
    account_id: &str,
    now_iso: &str,
) -> AppResult<Option<String>> {
    let station_id: Option<String> = sqlx::query_scalar(
        "UPDATE kitchen_delay_alerts SET
            acknowledged_at = COALESCE(acknowledged_at, ?1),
            acknowledged_by = COALESCE(acknowledged_by, ?2)
         WHERE establishment_id = ?3 AND id = ?4 AND resolved_at IS NULL
         RETURNING (SELECT station_id FROM kitchen_tickets t
                    WHERE t.id = kitchen_delay_alerts.ticket_id
                      AND t.establishment_id = kitchen_delay_alerts.establishment_id)",
    )
    .bind(now_iso)
    .bind(account_id)
    .bind(establishment_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await?;
    Ok(station_id)
}

/// Checks if every non-cancelled ticket belonging to an order has reached `ready` or `handed_off`.
pub async fn all_order_tickets_ready_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<bool> {
    let (total, not_ready): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN status IN ('queued', 'in_progress') THEN 1 ELSE 0 END), 0)
         FROM kitchen_tickets
         WHERE establishment_id = ? AND order_id = ? AND status <> 'cancelled'",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(total > 0 && not_ready == 0)
}
