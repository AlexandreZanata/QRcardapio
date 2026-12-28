//! Tenant-scoped queries for QR Tables printable order tickets and the append-only
//! `table_order_prints` ledger. No prices and no customer PII are selected here.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use uuid::Uuid;

use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

const CHUNK_SIZE: usize = 400;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TableTicketHeaderRow {
    pub order_id: String,
    pub order_number: i64,
    pub business_date: String,
    pub state: String,
    pub version: i64,
    pub placed_at: String,
    pub session_id: String,
    pub session_state: String,
    pub table_label: String,
    pub tab_label: String,
    pub order_note: String,
    pub print_count: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TableTicketItemRow {
    pub id: String,
    pub order_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub variation_name: Option<String>,
    pub variation_name_en: Option<String>,
    pub variation_name_es: Option<String>,
    pub quantity: i64,
    pub note: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TableTicketAddonRow {
    pub order_item_id: String,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TableTicketHalfRow {
    pub order_item_id: String,
    pub position: i64,
    pub name: String,
    pub name_en: String,
    pub name_es: String,
}

#[derive(Debug, Clone)]
pub struct TableTicketData {
    pub header: TableTicketHeaderRow,
    pub items: Vec<TableTicketItemRow>,
    pub addons: HashMap<String, Vec<TableTicketAddonRow>>,
    pub halves: HashMap<String, Vec<TableTicketHalfRow>>,
}

impl TableTicketHeaderRow {
    pub fn parsed_business_date(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(&self.business_date, "%Y-%m-%d").ok()
    }
}

pub async fn get_ticket(
    pool: &SqlitePool,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<TableTicketData>> {
    let header: Option<TableTicketHeaderRow> = sqlx::query_as(
        "SELECT o.id AS order_id, o.order_number, o.business_date, o.state, o.version,
                o.placed_at, tso.session_id, ts.state AS session_state,
                rt.label AS table_label, tt.label AS tab_label, tso.note AS order_note,
                COALESCE((
                    SELECT MAX(p.copy_number) FROM table_order_prints p
                    WHERE p.establishment_id = o.establishment_id AND p.order_id = o.id
                ), 0) AS print_count
         FROM orders o
         INNER JOIN table_session_orders tso
           ON tso.establishment_id = o.establishment_id AND tso.order_id = o.id
         INNER JOIN table_sessions ts
           ON ts.establishment_id = tso.establishment_id AND ts.id = tso.session_id
         INNER JOIN restaurant_tables rt
           ON rt.establishment_id = ts.establishment_id AND rt.id = ts.table_id
         INNER JOIN table_tabs tt
           ON tt.establishment_id = tso.establishment_id
          AND tt.session_id = tso.session_id
          AND tt.id = tso.tab_id
         WHERE o.establishment_id = ? AND o.id = ? AND o.channel = 'table'",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    let Some(header) = header else {
        return Ok(None);
    };
    let mut loaded = load_items_for_headers(pool, establishment_id, vec![header]).await?;
    Ok(loaded.pop())
}

/// Lists active orders of open/bill_requested sessions split into `(unprinted, printed_recent)`.
/// "Unprinted" means zero rows in `table_order_prints` and order not rejected/cancelled/completed.
pub async fn list_open_session_tickets(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<(Vec<TableTicketData>, Vec<TableTicketData>)> {
    let headers: Vec<TableTicketHeaderRow> = sqlx::query_as(
        "SELECT o.id AS order_id, o.order_number, o.business_date, o.state, o.version,
                o.placed_at, tso.session_id, ts.state AS session_state,
                rt.label AS table_label, tt.label AS tab_label, tso.note AS order_note,
                COALESCE((
                    SELECT MAX(p.copy_number) FROM table_order_prints p
                    WHERE p.establishment_id = o.establishment_id AND p.order_id = o.id
                ), 0) AS print_count
         FROM table_session_orders tso
         INNER JOIN orders o
           ON o.establishment_id = tso.establishment_id AND o.id = tso.order_id
         INNER JOIN table_sessions ts
           ON ts.establishment_id = tso.establishment_id AND ts.id = tso.session_id
         INNER JOIN restaurant_tables rt
           ON rt.establishment_id = ts.establishment_id AND rt.id = ts.table_id
         INNER JOIN table_tabs tt
           ON tt.establishment_id = tso.establishment_id
          AND tt.session_id = tso.session_id
          AND tt.id = tso.tab_id
         WHERE tso.establishment_id = ?
           AND o.channel = 'table'
           AND ts.state IN ('open', 'bill_requested')
           AND o.state NOT IN ('rejected', 'cancelled', 'completed')
         ORDER BY o.placed_at ASC, o.order_number ASC, o.id ASC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?;

    let all = load_items_for_headers(pool, establishment_id, headers).await?;
    let mut unprinted = Vec::new();
    let mut printed = Vec::new();
    for ticket in all {
        if ticket.header.print_count == 0 {
            unprinted.push(ticket);
        } else {
            printed.push(ticket);
        }
    }
    printed.reverse();
    printed.truncate(30);
    Ok((unprinted, printed))
}

async fn load_items_for_headers(
    pool: &SqlitePool,
    establishment_id: &str,
    headers: Vec<TableTicketHeaderRow>,
) -> AppResult<Vec<TableTicketData>> {
    if headers.is_empty() {
        return Ok(Vec::new());
    }
    let order_ids: Vec<&str> = headers
        .iter()
        .map(|h| h.order_id.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut items_by_order: HashMap<String, Vec<TableTicketItemRow>> = HashMap::new();
    let mut item_ids: Vec<String> = Vec::new();

    for chunk in order_ids.chunks(CHUNK_SIZE) {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT oi.id, oi.order_id, oi.name, oi.name_en, oi.name_es,
                    oi.variation_name, oi.variation_name_en, oi.variation_name_es,
                    oi.quantity, COALESCE(n.note, '') AS note
             FROM order_items oi
             LEFT JOIN delivery_order_item_notes n
               ON n.establishment_id = oi.establishment_id AND n.order_item_id = oi.id
             WHERE oi.establishment_id = ",
        );
        qb.push_bind(establishment_id);
        qb.push(" AND oi.order_id IN (");
        let mut sep = qb.separated(", ");
        for id in chunk {
            sep.push_bind(*id);
        }
        sep.push_unseparated(") ORDER BY oi.order_id ASC, oi.position ASC, oi.id ASC");
        let rows: Vec<TableTicketItemRow> = qb.build_query_as().fetch_all(pool).await?;
        for row in rows {
            item_ids.push(row.id.clone());
            items_by_order
                .entry(row.order_id.clone())
                .or_default()
                .push(row);
        }
    }

    let mut addons: HashMap<String, Vec<TableTicketAddonRow>> = HashMap::new();
    let mut halves: HashMap<String, Vec<TableTicketHalfRow>> = HashMap::new();
    for chunk in item_ids.chunks(CHUNK_SIZE) {
        let mut opt_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT order_item_id, name, name_en, name_es, quantity
             FROM order_item_options
             WHERE establishment_id = ",
        );
        opt_qb.push_bind(establishment_id);
        opt_qb.push(" AND order_item_id IN (");
        let mut sep = opt_qb.separated(", ");
        for id in chunk {
            sep.push_bind(id);
        }
        sep.push_unseparated(
            ") ORDER BY order_item_id ASC, group_name ASC, name ASC, option_id ASC",
        );
        let opt_rows: Vec<TableTicketAddonRow> = opt_qb.build_query_as().fetch_all(pool).await?;
        for opt in opt_rows {
            addons
                .entry(opt.order_item_id.clone())
                .or_default()
                .push(opt);
        }

        let mut half_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT order_item_id, position, name, name_en, name_es
             FROM order_item_halves
             WHERE establishment_id = ",
        );
        half_qb.push_bind(establishment_id);
        half_qb.push(" AND order_item_id IN (");
        let mut sep = half_qb.separated(", ");
        for id in chunk {
            sep.push_bind(id);
        }
        sep.push_unseparated(") ORDER BY order_item_id ASC, position ASC");
        let half_rows: Vec<TableTicketHalfRow> = half_qb.build_query_as().fetch_all(pool).await?;
        for half in half_rows {
            halves
                .entry(half.order_item_id.clone())
                .or_default()
                .push(half);
        }
    }

    Ok(headers
        .into_iter()
        .map(|header| {
            let items = items_by_order.remove(&header.order_id).unwrap_or_default();
            let mut ticket_addons = HashMap::new();
            let mut ticket_halves = HashMap::new();
            for item in &items {
                if let Some(opts) = addons.remove(&item.id) {
                    ticket_addons.insert(item.id.clone(), opts);
                }
                if let Some(hs) = halves.remove(&item.id) {
                    ticket_halves.insert(item.id.clone(), hs);
                }
            }
            TableTicketData {
                header,
                items,
                addons: ticket_addons,
                halves: ticket_halves,
            }
        })
        .collect())
}

/// Appends one print confirmation per `(order_id, copy_number)`. Repeating the same
/// `copy_number` (double click or back button) is a harmless idempotent no-op.
pub async fn record_prints(
    pool: &SqlitePool,
    establishment_id: &str,
    account_id: &str,
    entries: &[(String, i64)],
    now: DateTime<Utc>,
) -> AppResult<usize> {
    if entries.is_empty() {
        return Ok(0);
    }
    let now_iso = now.to_rfc3339();
    let mut tx = begin_immediate(pool).await?;
    let mut inserted = 0usize;
    for (order_id, copy_number) in entries {
        if *copy_number < 1 {
            continue;
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM orders
                WHERE establishment_id = ? AND id = ? AND channel = 'table'
            )",
        )
        .bind(establishment_id)
        .bind(order_id)
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            continue;
        }
        let res = sqlx::query(
            "INSERT INTO table_order_prints (
                id, establishment_id, order_id, copy_number, printed_by_account_id, printed_at
             ) VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (establishment_id, order_id, copy_number) DO NOTHING",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(establishment_id)
        .bind(order_id)
        .bind(*copy_number)
        .bind(account_id)
        .bind(&now_iso)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 1 {
            inserted += 1;
        }
    }
    tx.commit().await?;
    Ok(inserted)
}

/// Lists `(order_id, business_date)` for table orders belonging to this establishment.
pub async fn order_business_dates(
    pool: &SqlitePool,
    establishment_id: &str,
    order_ids: &[String],
) -> AppResult<HashMap<String, NaiveDate>> {
    let mut out = HashMap::new();
    for chunk in order_ids.chunks(CHUNK_SIZE) {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT id, business_date FROM orders WHERE channel = 'table' AND establishment_id = ",
        );
        qb.push_bind(establishment_id);
        qb.push(" AND id IN (");
        let mut sep = qb.separated(", ");
        for id in chunk {
            sep.push_bind(id);
        }
        sep.push_unseparated(")");
        let rows: Vec<(String, String)> = qb.build_query_as().fetch_all(pool).await?;
        for (id, raw) in rows {
            if let Ok(date) = NaiveDate::parse_from_str(&raw, "%Y-%m-%d") {
                out.insert(id, date);
            }
        }
    }
    Ok(out)
}
