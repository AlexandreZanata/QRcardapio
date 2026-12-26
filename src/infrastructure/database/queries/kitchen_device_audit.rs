//! SQLite queries for kitchen device transition attribution and station lifecycle disconnection.

use std::collections::HashMap;

use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool, Transaction};

use super::kitchen_devices::disconnect_devices_for_station_in;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub async fn latest_transition_id_for_item_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    item_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM kitchen_ticket_transitions
         WHERE establishment_id = ? AND ticket_item_id = ?
         ORDER BY rowid DESC LIMIT 1",
    )
    .bind(establishment_id)
    .bind(item_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn insert_transition_device_in(
    tx: &mut Transaction<'_, Sqlite>,
    transition_id: &str,
    establishment_id: &str,
    device_id: &str,
    device_name_snapshot: &str,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO kitchen_ticket_transition_devices (
            transition_id, establishment_id, device_id, device_name_snapshot, created_at
         ) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(transition_id)
    .bind(establishment_id)
    .bind(device_id)
    .bind(device_name_snapshot)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn device_names_by_ticket_ids(
    pool: &SqlitePool,
    establishment_id: &str,
    ticket_ids: &[String],
) -> AppResult<HashMap<String, Vec<String>>> {
    if ticket_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT tr.ticket_id, td.device_name_snapshot
         FROM kitchen_ticket_transition_devices td
         JOIN kitchen_ticket_transitions tr
           ON tr.id = td.transition_id AND tr.establishment_id = td.establishment_id
         WHERE td.establishment_id = ",
    );
    qb.push_bind(establishment_id);
    qb.push(" AND tr.ticket_id IN (");
    let mut sep = qb.separated(", ");
    for id in ticket_ids {
        sep.push_bind(id);
    }
    sep.push_unseparated(
        ") GROUP BY tr.ticket_id, td.device_name_snapshot
          ORDER BY MIN(td.created_at) ASC, td.device_name_snapshot ASC",
    );
    let rows = qb.build().fetch_all(pool).await?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let ticket_id: String = row.get("ticket_id");
        let name: String = row.get("device_name_snapshot");
        let list = out.entry(ticket_id).or_default();
        if !list.contains(&name) {
            list.push(name);
        }
    }
    Ok(out)
}

/// Deactivates a non-default station with no open tickets and disconnects all screens paired to it.
pub async fn deactivate_station_and_disconnect(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    now_iso: &str,
) -> AppResult<i64> {
    let mut tx = begin_immediate(pool).await?;
    let is_default: Option<i64> = sqlx::query_scalar(
        "SELECT is_default FROM kitchen_stations WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(is_default) = is_default else {
        return Err(AppError::NotFound("error.not_found"));
    };
    if is_default != 0 {
        return Err(AppError::Conflict("kitchen.error.cannot_disable_default"));
    }
    let has_open_tickets: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM kitchen_tickets
            WHERE establishment_id = ? AND station_id = ?
              AND status IN ('queued', 'in_progress', 'ready')
         )",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_one(&mut *tx)
    .await?;
    if has_open_tickets {
        return Err(AppError::Conflict("kitchen.error.station_has_open_tickets"));
    }
    let rev: i64 = sqlx::query_scalar(
        "UPDATE kitchen_stations
         SET is_active = 0, revision = revision + 1, updated_at = ?
         WHERE establishment_id = ? AND id = ?
         RETURNING revision",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(station_id)
    .fetch_one(&mut *tx)
    .await?;
    disconnect_devices_for_station_in(&mut tx, establishment_id, station_id, now_iso).await?;
    tx.commit().await?;
    Ok(rev)
}

/// Reactivates a station so it can receive routed orders, manual tickets, and paired screens again.
pub async fn activate_station(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    now_iso: &str,
) -> AppResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "UPDATE kitchen_stations
         SET is_active = 1, revision = revision + 1, updated_at = ?
         WHERE establishment_id = ? AND id = ?
         RETURNING revision",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(station_id)
    .fetch_optional(pool)
    .await?)
}

/// Deletes a non-default station that has no tickets and disconnects/removes its screens.
pub async fn delete_station_and_disconnect(
    pool: &SqlitePool,
    establishment_id: &str,
    station_id: &str,
    now_iso: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    let is_default: Option<i64> = sqlx::query_scalar(
        "SELECT is_default FROM kitchen_stations WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(is_default) = is_default else {
        return Err(AppError::NotFound("error.not_found"));
    };
    if is_default != 0 {
        return Err(AppError::Conflict("kitchen.error.cannot_disable_default"));
    }
    let has_tickets: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM kitchen_tickets WHERE establishment_id = ? AND station_id = ?)",
    )
    .bind(establishment_id)
    .bind(station_id)
    .fetch_one(&mut *tx)
    .await?;
    if has_tickets {
        return Err(AppError::Conflict("kitchen.error.station_has_tickets"));
    }
    disconnect_devices_for_station_in(&mut tx, establishment_id, station_id, now_iso).await?;
    sqlx::query("DELETE FROM kitchen_devices WHERE establishment_id = ? AND station_id = ?")
        .bind(establishment_id)
        .bind(station_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM kitchen_routing_rules WHERE establishment_id = ? AND station_id = ?")
        .bind(establishment_id)
        .bind(station_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM kitchen_stations WHERE establishment_id = ? AND id = ?")
        .bind(establishment_id)
        .bind(station_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
