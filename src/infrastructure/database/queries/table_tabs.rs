//! Persistence for tabs (comandas), session order links, effective balances with append-only
//! item transfers, waiter calls, bill splits, and idempotency records.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::tables::split::SplitMode;
use crate::domain::tables::transfer::{TransferError, compute_transfer_centavos};
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TabRow {
    pub id: String,
    pub establishment_id: String,
    pub session_id: String,
    pub label: String,
    pub is_default: i64,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct EffectiveItemRow {
    pub order_id: String,
    pub order_item_id: String,
    pub item_name: String,
    pub session_id: String,
    pub tab_id: String,
    pub quantity: i64,
    pub total_centavos: i64,
}

#[derive(Debug, Clone)]
pub struct SessionOrderSummary {
    pub order_id: String,
    pub order_number: i64,
    pub tab_id: String,
    pub state: String,
    pub version: i64,
    pub total_centavos: i64,
    pub payment_id: Option<String>,
    pub payment_state: Option<String>,
    pub payment_version: Option<i64>,
    pub payment_confirmed_centavos: i64,
    pub payment_refunded_centavos: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WaiterCallRow {
    pub id: String,
    pub session_id: String,
    pub tab_id: Option<String>,
    pub kind: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BillSplitRow {
    pub id: String,
    pub split_mode: String,
    pub total_centavos: i64,
    pub parts_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct SessionBalance {
    pub items_total_centavos: i64,
    pub confirmed_payments_centavos: i64,
    pub remaining_centavos: i64,
    pub tab_totals: BTreeMap<String, i64>,
    pub effective_items: Vec<EffectiveItemRow>,
    pub active_order_count: i64,
}

pub async fn list_tabs(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Vec<TabRow>> {
    Ok(sqlx::query_as(
        "SELECT * FROM table_tabs
         WHERE establishment_id = ? AND session_id = ?
         ORDER BY is_default DESC, created_at ASC",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?)
}

pub async fn create_tab(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    label: &str,
) -> AppResult<TabRow> {
    let id = Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    let res = sqlx::query(
        "INSERT INTO table_tabs (id, establishment_id, session_id, label, is_default, created_at)
         VALUES (?, ?, ?, ?, 0, ?)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(session_id)
    .bind(label)
    .bind(&now)
    .execute(pool)
    .await;
    if let Err(err) = res {
        if err.to_string().contains("UNIQUE") {
            return Err(AppError::Conflict("error.tables_tab_label_taken"));
        }
        return Err(err.into());
    }
    Ok(TabRow {
        id,
        establishment_id: establishment_id.to_owned(),
        session_id: session_id.to_owned(),
        label: label.to_owned(),
        is_default: 0,
        created_at: now,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn link_order_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    tab_id: &str,
    order_id: &str,
    participant_id: Option<&str>,
    note: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let note: String = note.trim().chars().take(240).collect();
    sqlx::query(
        "INSERT INTO table_session_orders (
            order_id, establishment_id, session_id, tab_id, placed_by_participant_id, note, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(order_id)
    .bind(establishment_id)
    .bind(session_id)
    .bind(tab_id)
    .bind(participant_id)
    .bind(note)
    .bind(now.to_rfc3339())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn check_idempotency(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT order_id FROM table_session_idempotency
         WHERE establishment_id = ? AND session_id = ? AND idempotency_key = ?",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(idempotency_key)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn save_idempotency(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    idempotency_key: &str,
    order_id: &str,
    now: DateTime<Utc>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO table_session_idempotency (
            establishment_id, session_id, idempotency_key, order_id, created_at
         ) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(idempotency_key)
    .bind(order_id)
    .bind(now.to_rfc3339())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_session_orders(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Vec<SessionOrderSummary>> {
    let rows = sqlx::query(
        "SELECT o.id AS order_id, o.order_number, tso.tab_id, o.state, o.version,
                o.total_centavos, p.id AS payment_id, p.state AS payment_state,
                p.version AS payment_version,
                COALESCE(CASE WHEN p.state IN ('confirmed', 'partially_refunded', 'refunded')
                              THEN p.amount_centavos ELSE 0 END, 0) AS payment_confirmed_centavos,
                COALESCE(p.refunded_centavos, 0) AS payment_refunded_centavos
         FROM table_session_orders tso
         JOIN orders o ON o.id = tso.order_id AND o.establishment_id = tso.establishment_id
         LEFT JOIN order_payments p
           ON p.order_id = o.id AND p.establishment_id = o.establishment_id AND p.state <> 'cancelled'
         WHERE tso.establishment_id = ? AND tso.session_id = ?
         ORDER BY o.placed_at ASC",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| SessionOrderSummary {
            order_id: r.get("order_id"),
            order_number: r.get("order_number"),
            tab_id: r.get("tab_id"),
            state: r.get("state"),
            version: r.get("version"),
            total_centavos: r.get("total_centavos"),
            payment_id: r.get("payment_id"),
            payment_state: r.get("payment_state"),
            payment_version: r.get("payment_version"),
            payment_confirmed_centavos: r.get("payment_confirmed_centavos"),
            payment_refunded_centavos: r.get("payment_refunded_centavos"),
        })
        .collect())
}

/// Computes the exact effective items and integer centavo balance of a session after applying
/// all append-only `table_item_transfers` deltas and confirmed/refunded `order_payments`.
pub async fn compute_session_balance(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<SessionBalance> {
    let base_rows = sqlx::query(
        "SELECT oi.order_id, oi.id AS order_item_id, oi.name AS item_name,
                tso.session_id, tso.tab_id, oi.quantity, oi.line_total_centavos, o.state
         FROM table_session_orders tso
         JOIN orders o ON o.id = tso.order_id AND o.establishment_id = tso.establishment_id
         JOIN order_items oi ON oi.order_id = o.id AND oi.establishment_id = o.establishment_id
         WHERE tso.establishment_id = ? AND tso.session_id = ?
           AND o.state NOT IN ('rejected', 'cancelled')",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?;

    let transfers = sqlx::query(
        "SELECT t.order_id, t.order_item_id, oi.name AS item_name,
                t.from_session_id, t.from_tab_id, t.to_session_id, t.to_tab_id,
                t.quantity_moved, t.moved_total_centavos
         FROM table_item_transfers t
         JOIN order_items oi ON oi.id = t.order_item_id AND oi.establishment_id = t.establishment_id
         WHERE t.establishment_id = ?
           AND (t.from_session_id = ? OR t.to_session_id = ?)
         ORDER BY t.created_at ASC",
    )
    .bind(establishment_id)
    .bind(session_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?;

    // Track (session_id, tab_id, order_item_id) -> (order_id, item_name, qty, centavos).
    type AllocKey = (String, String, String);
    type AllocVal = (String, String, i64, i64);
    let mut allocs: BTreeMap<AllocKey, AllocVal> = BTreeMap::new();
    for r in &base_rows {
        let key = (
            r.get::<String, _>("session_id"),
            r.get::<String, _>("tab_id"),
            r.get::<String, _>("order_item_id"),
        );
        allocs.insert(
            key,
            (
                r.get("order_id"),
                r.get("item_name"),
                r.get("quantity"),
                r.get("line_total_centavos"),
            ),
        );
    }
    for tr in &transfers {
        let item_id: String = tr.get("order_item_id");
        let order_id: String = tr.get("order_id");
        let item_name: String = tr.get("item_name");
        let qty: i64 = tr.get("quantity_moved");
        let centavos: i64 = tr.get("moved_total_centavos");
        let from_session: String = tr.get("from_session_id");
        let from_tab: String = tr.get("from_tab_id");
        let to_session: String = tr.get("to_session_id");
        let to_tab: String = tr.get("to_tab_id");

        if from_session == session_id {
            let entry = allocs
                .entry((from_session, from_tab, item_id.clone()))
                .or_insert_with(|| (order_id.clone(), item_name.clone(), 0, 0));
            entry.2 -= qty;
            entry.3 -= centavos;
        }
        if to_session == session_id {
            let entry = allocs
                .entry((to_session, to_tab, item_id))
                .or_insert_with(|| (order_id, item_name, 0, 0));
            entry.2 += qty;
            entry.3 += centavos;
        }
    }

    let mut effective_items = Vec::new();
    let mut tab_totals: BTreeMap<String, i64> = BTreeMap::new();
    let mut items_total: i64 = 0;
    for ((sid, tid, item_id), (order_id, item_name, qty, centavos)) in allocs {
        if sid == session_id && qty > 0 {
            *tab_totals.entry(tid.clone()).or_insert(0) += centavos;
            items_total += centavos;
            effective_items.push(EffectiveItemRow {
                order_id,
                order_item_id: item_id,
                item_name,
                session_id: sid,
                tab_id: tid,
                quantity: qty,
                total_centavos: centavos,
            });
        }
    }

    let orders = list_session_orders(pool, establishment_id, session_id).await?;
    let confirmed_payments: i64 = orders
        .iter()
        .map(|o| (o.payment_confirmed_centavos - o.payment_refunded_centavos).max(0))
        .sum();
    let active_order_count = orders
        .iter()
        .filter(|o| !matches!(o.state.as_str(), "rejected" | "cancelled"))
        .count() as i64;

    Ok(SessionBalance {
        items_total_centavos: items_total,
        confirmed_payments_centavos: confirmed_payments,
        remaining_centavos: (items_total - confirmed_payments).max(0),
        tab_totals,
        effective_items,
        active_order_count,
    })
}

pub struct ItemTransferCommand<'a> {
    pub establishment_id: &'a str,
    pub order_item_id: &'a str,
    pub from_session_id: &'a str,
    pub from_tab_id: &'a str,
    pub to_session_id: &'a str,
    pub to_tab_id: &'a str,
    pub quantity_moved: i64,
    pub transferred_by_account_id: &'a str,
    pub reason: &'a str,
}

/// Records an append-only item/quantity transfer between tabs or open sessions of the same tenant.
pub async fn transfer_item(pool: &SqlitePool, cmd: ItemTransferCommand<'_>) -> AppResult<i64> {
    if cmd.from_session_id == cmd.to_session_id && cmd.from_tab_id == cmd.to_tab_id {
        return Err(AppError::Validation(TransferError::SameTarget.i18n_key()));
    }
    let mut tx = begin_immediate(pool).await?;

    for sid in [cmd.from_session_id, cmd.to_session_id] {
        let state: Option<String> = sqlx::query_scalar(
            "SELECT state FROM table_sessions WHERE establishment_id = ? AND id = ?",
        )
        .bind(cmd.establishment_id)
        .bind(sid)
        .fetch_optional(&mut *tx)
        .await?;
        match state.as_deref() {
            Some("open" | "bill_requested") => {}
            Some(_) => return Err(AppError::Conflict(TransferError::SessionClosed.i18n_key())),
            None => return Err(AppError::NotFound("error.not_found")),
        }
    }
    let dest_tab_ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM table_tabs WHERE establishment_id = ? AND session_id = ? AND id = ?)",
    )
    .bind(cmd.establishment_id)
    .bind(cmd.to_session_id)
    .bind(cmd.to_tab_id)
    .fetch_one(&mut *tx)
    .await?;
    if !dest_tab_ok {
        return Err(AppError::NotFound("error.not_found"));
    }

    // Load original item allocation inside tx.
    let base: Option<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT oi.order_id, tso.session_id, tso.tab_id, oi.quantity, oi.line_total_centavos
         FROM order_items oi
         JOIN table_session_orders tso ON tso.order_id = oi.order_id AND tso.establishment_id = oi.establishment_id
         JOIN orders o ON o.id = oi.order_id AND o.establishment_id = oi.establishment_id
         WHERE oi.establishment_id = ? AND oi.id = ? AND o.state NOT IN ('rejected', 'cancelled')",
    )
    .bind(cmd.establishment_id)
    .bind(cmd.order_item_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((order_id, orig_session, orig_tab, orig_qty, orig_total)) = base else {
        return Err(AppError::NotFound("error.not_found"));
    };

    let (mut avail_qty, mut avail_centavos) =
        if orig_session == cmd.from_session_id && orig_tab == cmd.from_tab_id {
            (orig_qty, orig_total)
        } else {
            (0, 0)
        };
    let deltas: Vec<(String, String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT from_session_id, from_tab_id, to_session_id, to_tab_id, quantity_moved, moved_total_centavos
         FROM table_item_transfers WHERE establishment_id = ? AND order_item_id = ?",
    )
    .bind(cmd.establishment_id)
    .bind(cmd.order_item_id)
    .fetch_all(&mut *tx)
    .await?;
    for (fs, ft, ts, tt, q, c) in deltas {
        if fs == cmd.from_session_id && ft == cmd.from_tab_id {
            avail_qty -= q;
            avail_centavos -= c;
        }
        if ts == cmd.from_session_id && tt == cmd.from_tab_id {
            avail_qty += q;
            avail_centavos += c;
        }
    }

    let moved_centavos = compute_transfer_centavos(avail_qty, avail_centavos, cmd.quantity_moved)
        .map_err(|err| AppError::Validation(err.i18n_key()))?;
    let reason: String = cmd.reason.trim().chars().take(200).collect();
    sqlx::query(
        "INSERT INTO table_item_transfers (
            id, establishment_id, order_id, order_item_id, from_session_id, from_tab_id,
            to_session_id, to_tab_id, quantity_moved, moved_total_centavos,
            transferred_by_account_id, reason, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(cmd.establishment_id)
    .bind(&order_id)
    .bind(cmd.order_item_id)
    .bind(cmd.from_session_id)
    .bind(cmd.from_tab_id)
    .bind(cmd.to_session_id)
    .bind(cmd.to_tab_id)
    .bind(cmd.quantity_moved)
    .bind(moved_centavos)
    .bind(cmd.transferred_by_account_id)
    .bind(reason)
    .bind(Utc::now().to_rfc3339())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(moved_centavos)
}

pub async fn insert_waiter_call_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    session_id: &str,
    tab_id: Option<&str>,
    participant_id: Option<&str>,
    kind: &str,
    now: DateTime<Utc>,
) -> AppResult<String> {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO table_waiter_calls (
            id, establishment_id, session_id, tab_id, participant_id, kind, status, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, 'open', ?)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(session_id)
    .bind(tab_id)
    .bind(participant_id)
    .bind(kind)
    .bind(now.to_rfc3339())
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub async fn insert_waiter_call(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    tab_id: Option<&str>,
    participant_id: Option<&str>,
    kind: &str,
    now: DateTime<Utc>,
) -> AppResult<String> {
    let mut tx = begin_immediate(pool).await?;
    let id = insert_waiter_call_in(
        &mut tx,
        establishment_id,
        session_id,
        tab_id,
        participant_id,
        kind,
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn list_waiter_calls(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Vec<WaiterCallRow>> {
    Ok(sqlx::query_as(
        "SELECT id, session_id, tab_id, kind, status, created_at
         FROM table_waiter_calls
         WHERE establishment_id = ? AND session_id = ?
         ORDER BY created_at DESC",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?)
}

pub async fn update_waiter_call_status(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    call_id: &str,
    status: &str,
    account_id: &str,
) -> AppResult<bool> {
    let now = Utc::now().to_rfc3339();
    let res = match status {
        "acknowledged" => {
            sqlx::query(
                "UPDATE table_waiter_calls
                 SET status = 'acknowledged', acknowledged_at = ?, acknowledged_by_account_id = ?
                 WHERE establishment_id = ? AND session_id = ? AND id = ? AND status = 'open'",
            )
            .bind(&now)
            .bind(account_id)
            .bind(establishment_id)
            .bind(session_id)
            .bind(call_id)
            .execute(pool)
            .await?
        }
        "resolved" => {
            sqlx::query(
                "UPDATE table_waiter_calls
                 SET status = 'resolved', resolved_at = ?, resolved_by_account_id = ?
                 WHERE establishment_id = ? AND session_id = ? AND id = ? AND status <> 'resolved'",
            )
            .bind(&now)
            .bind(account_id)
            .bind(establishment_id)
            .bind(session_id)
            .bind(call_id)
            .execute(pool)
            .await?
        }
        _ => return Err(AppError::Validation("error.tables_invalid_transition")),
    };
    Ok(res.rows_affected() == 1)
}

pub async fn record_bill_split(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
    mode: SplitMode,
    total_centavos: i64,
    parts: &[i64],
    account_id: &str,
) -> AppResult<BillSplitRow> {
    let id = Uuid::now_v7().to_string();
    let parts_json = serde_json::to_string(parts).map_err(|_| AppError::Internal("json".into()))?;
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO table_bill_splits (
            id, establishment_id, session_id, split_mode, total_centavos, parts_json,
            created_by_account_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(session_id)
    .bind(mode.as_str())
    .bind(total_centavos)
    .bind(&parts_json)
    .bind(account_id)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(BillSplitRow {
        id,
        split_mode: mode.as_str().to_owned(),
        total_centavos,
        parts_json,
        created_at: now,
    })
}

pub async fn list_bill_splits(
    pool: &SqlitePool,
    establishment_id: &str,
    session_id: &str,
) -> AppResult<Vec<BillSplitRow>> {
    Ok(sqlx::query_as(
        "SELECT id, split_mode, total_centavos, parts_json, created_at
         FROM table_bill_splits
         WHERE establishment_id = ? AND session_id = ?
         ORDER BY created_at DESC LIMIT 10",
    )
    .bind(establishment_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?)
}
