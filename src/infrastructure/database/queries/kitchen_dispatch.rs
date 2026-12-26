//! SQLite queries for the kitchen dispatch view, establishment-wide station revisions,
//! unavailable product listing, and atomic item transition lookups.

use std::collections::HashSet;

use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DispatchTicketRow {
    pub id: String,
    pub station_id: String,
    pub station_name: String,
    pub order_id: Option<String>,
    pub order_number: Option<i64>,
    pub order_channel: Option<String>,
    pub source: String,
    pub label: String,
    pub notes: String,
    pub status: String,
    pub priority: i64,
    pub promised_at: Option<String>,
    pub release_at: Option<String>,
    pub scheduled_for: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DispatchItemRow {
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
pub struct SoldOutProductRow {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct OrderItemStateRow {
    pub item_id: String,
    pub ticket_id: String,
    pub state: String,
    pub version: i64,
}

pub async fn sum_station_revisions(pool: &SqlitePool, establishment_id: &str) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(revision), 0) FROM kitchen_stations WHERE establishment_id = ?",
    )
    .bind(establishment_id)
    .fetch_one(pool)
    .await?)
}

pub async fn has_any_station(pool: &SqlitePool, establishment_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM kitchen_stations WHERE establishment_id = ?)",
    )
    .bind(establishment_id)
    .fetch_one(pool)
    .await?)
}

pub async fn list_all_station_revisions(
    pool: &SqlitePool,
) -> AppResult<Vec<(String, String, i64)>> {
    Ok(
        sqlx::query_as("SELECT establishment_id, id, revision FROM kitchen_stations")
            .fetch_all(pool)
            .await?,
    )
}

pub const ALL_TICKET_RELEASES_SQL: &str = "SELECT t.establishment_id, t.station_id, r.release_at
     FROM kitchen_ticket_releases r
     CROSS JOIN kitchen_tickets t
       ON t.id = r.ticket_id AND t.establishment_id = r.establishment_id
     WHERE r.release_at > ?
       AND t.status IN ('queued', 'in_progress', 'ready')";

/// Lists `(establishment_id, station_id, release_at)` for open scheduled tickets whose
/// release moment is still strictly after `now_iso`.
pub async fn list_all_ticket_releases(
    pool: &SqlitePool,
    now_iso: &str,
) -> AppResult<Vec<(String, String, String)>> {
    Ok(sqlx::query_as(ALL_TICKET_RELEASES_SQL)
        .bind(now_iso)
        .fetch_all(pool)
        .await?)
}

pub async fn list_station_ticket_releases(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT r.release_at
         FROM kitchen_ticket_releases r
         INNER JOIN kitchen_tickets t
           ON t.id = r.ticket_id AND t.establishment_id = r.establishment_id
         WHERE t.establishment_id = ? AND t.station_id = ?
           AND t.status IN ('queued', 'in_progress', 'ready')",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_est_ticket_releases(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT r.release_at
         FROM kitchen_ticket_releases r
         INNER JOIN kitchen_tickets t
           ON t.id = r.ticket_id AND t.establishment_id = r.establishment_id
         WHERE t.establishment_id = ?
           AND t.status IN ('queued', 'in_progress', 'ready')",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn establishment_time_zone(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<String> {
    let tz: Option<String> =
        sqlx::query_scalar("SELECT time_zone FROM commercial_settings WHERE establishment_id = ?")
            .bind(establishment_id)
            .fetch_optional(pool)
            .await?;
    Ok(tz.unwrap_or_else(|| "America/Sao_Paulo".to_owned()))
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProductBriefRow {
    pub id: String,
    pub name: String,
    pub is_available: i64,
}

pub async fn list_products_brief(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<ProductBriefRow>> {
    Ok(sqlx::query_as(
        "SELECT id, name, is_available FROM products
         WHERE establishment_id = ?
         ORDER BY name ASC, id ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn bump_all_station_revisions_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
) -> AppResult<Vec<(String, i64)>> {
    let rows = sqlx::query(
        "UPDATE kitchen_stations
         SET revision = revision + 1, updated_at = datetime('now')
         WHERE establishment_id = ?
         RETURNING id, revision",
    )
    .bind(establishment_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.get("id"), row.get("revision")))
        .collect())
}

/// Lists every non-cancelled released ticket belonging to orders that still have an open ticket,
/// plus every open manual ticket. Never selects customer data or prices.
pub async fn list_dispatch_tickets(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<DispatchTicketRow>> {
    let now_iso = crate::domain::delivery::schedule::normalize_slot_utc(chrono::Utc::now());
    list_dispatch_tickets_at(pool, establishment_id, &now_iso).await
}

pub async fn list_dispatch_tickets_at(
    pool: &SqlitePool,
    establishment_id: &str,
    now_iso: &str,
) -> AppResult<Vec<DispatchTicketRow>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.station_id, s.name AS station_name, t.order_id, t.order_number,
                o.channel AS order_channel, t.source, t.label, t.notes, t.status,
                t.priority, t.promised_at, r.release_at, so.scheduled_for, t.created_at
         FROM kitchen_tickets t
         JOIN kitchen_stations s
           ON s.id = t.station_id AND s.establishment_id = t.establishment_id
         LEFT JOIN orders o
           ON o.id = t.order_id AND o.establishment_id = t.establishment_id
         LEFT JOIN kitchen_ticket_releases r
           ON r.ticket_id = t.id AND r.establishment_id = t.establishment_id
         LEFT JOIN scheduled_orders so
           ON so.order_id = t.order_id AND so.establishment_id = t.establishment_id
         WHERE t.establishment_id = ?1
           AND (r.release_at IS NULL OR r.release_at <= ?2)
           AND (
             (t.order_id IS NULL AND t.status IN ('queued', 'in_progress', 'ready'))
             OR (
               t.order_id IS NOT NULL
               AND t.status <> 'cancelled'
               AND EXISTS (
                 SELECT 1 FROM kitchen_tickets open_t
                 WHERE open_t.establishment_id = t.establishment_id
                   AND open_t.order_id = t.order_id
                   AND open_t.status IN ('queued', 'in_progress', 'ready')
               )
             )
           )
         ORDER BY COALESCE(t.promised_at, r.release_at, t.created_at) ASC, t.created_at ASC, s.position ASC, s.name ASC",
    )
    .bind(establishment_id)
    .bind(now_iso)
    .fetch_all(pool)
    .await?)
}

pub async fn list_upcoming_dispatch_tickets(
    pool: &SqlitePool,
    establishment_id: &str,
    now_iso: &str,
    horizon_iso: &str,
) -> AppResult<Vec<DispatchTicketRow>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.station_id, s.name AS station_name, t.order_id, t.order_number,
                o.channel AS order_channel, t.source, t.label, t.notes, t.status,
                t.priority, t.promised_at, r.release_at, so.scheduled_for, t.created_at
         FROM kitchen_tickets t
         JOIN kitchen_stations s
           ON s.id = t.station_id AND s.establishment_id = t.establishment_id
         LEFT JOIN orders o
           ON o.id = t.order_id AND o.establishment_id = t.establishment_id
         INNER JOIN kitchen_ticket_releases r
           ON r.ticket_id = t.id AND r.establishment_id = t.establishment_id
         LEFT JOIN scheduled_orders so
           ON so.order_id = t.order_id AND so.establishment_id = t.establishment_id
         WHERE t.establishment_id = ?1
           AND t.status IN ('queued', 'in_progress', 'ready')
           AND r.release_at > ?2 AND r.release_at <= ?3
         ORDER BY r.release_at ASC, t.created_at ASC, s.position ASC, s.name ASC
         LIMIT 40",
    )
    .bind(establishment_id)
    .bind(now_iso)
    .bind(horizon_iso)
    .fetch_all(pool)
    .await?)
}

pub async fn list_dispatch_items(
    pool: &SqlitePool,
    establishment_id: &str,
    ticket_ids: &[String],
) -> AppResult<Vec<DispatchItemRow>> {
    if ticket_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT id, ticket_id, order_item_id, product_id, item_name, quantity, notes, state, version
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

pub async fn list_unavailable_products(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<SoldOutProductRow>> {
    Ok(sqlx::query_as(
        "SELECT id, name FROM products
         WHERE establishment_id = ? AND is_available = 0
         ORDER BY name ASC, id ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_unavailable_product_ids(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<HashSet<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM products WHERE establishment_id = ? AND is_available = 0",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

pub async fn list_order_item_states_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Vec<OrderItemStateRow>> {
    let rows = sqlx::query(
        "SELECT i.id, i.ticket_id, i.state, i.version
         FROM kitchen_ticket_items i
         JOIN kitchen_tickets t
           ON t.id = i.ticket_id AND t.establishment_id = i.establishment_id
         WHERE i.establishment_id = ? AND t.order_id = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| OrderItemStateRow {
            item_id: row.get("id"),
            ticket_id: row.get("ticket_id"),
            state: row.get("state"),
            version: row.get("version"),
        })
        .collect())
}

pub async fn list_ticket_item_states_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    ticket_id: &str,
) -> AppResult<Vec<OrderItemStateRow>> {
    let rows = sqlx::query(
        "SELECT id, ticket_id, state, version
         FROM kitchen_ticket_items
         WHERE establishment_id = ? AND ticket_id = ?",
    )
    .bind(establishment_id)
    .bind(ticket_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| OrderItemStateRow {
            item_id: row.get("id"),
            ticket_id: row.get("ticket_id"),
            state: row.get("state"),
            version: row.get("version"),
        })
        .collect())
}

pub async fn alert_station_id(
    pool: &SqlitePool,
    establishment_id: &str,
    alert_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT t.station_id
         FROM kitchen_delay_alerts a
         JOIN kitchen_tickets t
           ON t.id = a.ticket_id AND t.establishment_id = a.establishment_id
         WHERE a.establishment_id = ? AND a.id = ?",
    )
    .bind(establishment_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn acknowledge_alert_for_station_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    station_id: &str,
    alert_id: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let done = sqlx::query(
        "UPDATE kitchen_delay_alerts SET
            acknowledged_at = COALESCE(acknowledged_at, ?1)
         WHERE establishment_id = ?2
           AND id = ?3
           AND resolved_at IS NULL
           AND EXISTS (
             SELECT 1 FROM kitchen_tickets t
             WHERE t.id = kitchen_delay_alerts.ticket_id
               AND t.establishment_id = kitchen_delay_alerts.establishment_id
               AND t.station_id = ?4
           )",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(alert_id)
    .bind(station_id)
    .execute(&mut **tx)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn acknowledge_alert_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    alert_id: &str,
    account_id: &str,
    now_iso: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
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
    .fetch_optional(&mut **tx)
    .await?)
}
