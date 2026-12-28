//! SQLite queries for QR Fleet trips and ordered stops.
//! A stop is valid only when `delivery.courier_id = trip.courier_id` and
//! `delivery.assignment_no = stop.assignment_no`, so unassign/reassign by any path drops it cleanly.

use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TripRow {
    pub id: String,
    pub establishment_id: String,
    pub courier_id: String,
    pub courier_name: String,
    pub version: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TripStopRow {
    pub trip_id: String,
    pub delivery_id: String,
    pub assignment_no: i64,
    pub position: i64,
    pub delivery_state: String,
    pub delivery_version: i64,
}

pub async fn create_trip_in(
    tx: &mut Transaction<'_, Sqlite>,
    trip_id: &str,
    establishment_id: &str,
    courier_id: &str,
    created_by_account_id: Option<&str>,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_trips (
            id, establishment_id, courier_id, created_by_account_id, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(trip_id)
    .bind(establishment_id)
    .bind(courier_id)
    .bind(created_by_account_id)
    .bind(now_iso)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn insert_trip_stop_in(
    tx: &mut Transaction<'_, Sqlite>,
    trip_id: &str,
    establishment_id: &str,
    delivery_id: &str,
    assignment_no: i64,
    position: i64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO fleet_trip_stops (trip_id, establishment_id, delivery_id, assignment_no, position)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(trip_id)
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(assignment_no)
    .bind(position)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn find_trip_owner_in(
    tx: &mut Transaction<'_, Sqlite>,
    trip_id: &str,
) -> AppResult<Option<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT establishment_id, courier_id FROM fleet_trips WHERE id = ?")
            .bind(trip_id)
            .fetch_optional(&mut **tx)
            .await?,
    )
}

pub async fn list_all_stop_ids_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    trip_id: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT delivery_id FROM fleet_trip_stops
         WHERE establishment_id = ? AND trip_id = ?
         ORDER BY position ASC",
    )
    .bind(establishment_id)
    .bind(trip_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn get_trip_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    trip_id: &str,
) -> AppResult<Option<TripRow>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.establishment_id, t.courier_id, c.display_name AS courier_name,
                t.version, t.created_at
         FROM fleet_trips t
         INNER JOIN fleet_couriers c
           ON c.establishment_id = t.establishment_id AND c.id = t.courier_id
         WHERE t.establishment_id = ? AND t.id = ?",
    )
    .bind(establishment_id)
    .bind(trip_id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn list_valid_stops_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    trip_id: &str,
) -> AppResult<Vec<TripStopRow>> {
    Ok(sqlx::query_as(
        "SELECT s.trip_id, s.delivery_id, s.assignment_no, s.position,
                d.state AS delivery_state, d.version AS delivery_version
         FROM fleet_trip_stops s
         INNER JOIN fleet_trips t
           ON t.establishment_id = s.establishment_id AND t.id = s.trip_id
         INNER JOIN fleet_deliveries d
           ON d.establishment_id = s.establishment_id
          AND d.id = s.delivery_id
          AND d.courier_id = t.courier_id
          AND d.assignment_no = s.assignment_no
         WHERE s.establishment_id = ? AND s.trip_id = ?
         ORDER BY s.position ASC",
    )
    .bind(establishment_id)
    .bind(trip_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn bump_trip_version_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    trip_id: &str,
    expected_version: i64,
    now_iso: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE fleet_trips
         SET version = version + 1, updated_at = ?
         WHERE establishment_id = ? AND id = ? AND version = ?",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(trip_id)
    .bind(expected_version)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn replace_trip_stops_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    trip_id: &str,
    stops: &[(String, i64, i64)],
) -> AppResult<()> {
    sqlx::query("DELETE FROM fleet_trip_stops WHERE establishment_id = ? AND trip_id = ?")
        .bind(establishment_id)
        .bind(trip_id)
        .execute(&mut **tx)
        .await?;
    for (delivery_id, assignment_no, position) in stops {
        insert_trip_stop_in(
            tx,
            trip_id,
            establishment_id,
            delivery_id,
            *assignment_no,
            *position,
        )
        .await?;
    }
    Ok(())
}

/// Finds the courier's latest trip that has not left yet (every valid stop is still `assigned`)
/// and still has room below `max_stops`.
pub async fn find_unstarted_trip_for_courier_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    courier_id: &str,
    max_stops: i64,
) -> AppResult<Option<(String, i64, i64)>> {
    let trip_ids: Vec<(String, i64)> = sqlx::query_as(
        "SELECT id, version FROM fleet_trips
         WHERE establishment_id = ? AND courier_id = ?
         ORDER BY created_at DESC, id DESC
         LIMIT 5",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_all(&mut **tx)
    .await?;
    for (tid, version) in trip_ids {
        let stops = list_valid_stops_in(tx, establishment_id, &tid).await?;
        let count = stops.len() as i64;
        if count >= 1 && count < max_stops && stops.iter().all(|s| s.delivery_state == "assigned") {
            let next_pos = stops.last().map_or(1, |s| s.position + 1);
            return Ok(Some((tid, version, next_pos)));
        }
    }
    Ok(None)
}

pub async fn list_active_trips_for_establishment(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<(TripRow, Vec<TripStopRow>)>> {
    let trips: Vec<TripRow> = sqlx::query_as(
        "SELECT DISTINCT t.id, t.establishment_id, t.courier_id, c.display_name AS courier_name,
                t.version, t.created_at
         FROM fleet_trips t
         INNER JOIN fleet_couriers c
           ON c.establishment_id = t.establishment_id AND c.id = t.courier_id
         INNER JOIN fleet_trip_stops s
           ON s.establishment_id = t.establishment_id AND s.trip_id = t.id
         INNER JOIN fleet_deliveries d
           ON d.establishment_id = s.establishment_id
          AND d.id = s.delivery_id
          AND d.courier_id = t.courier_id
          AND d.assignment_no = s.assignment_no
         WHERE t.establishment_id = ?
           AND d.state IN ('pending', 'assigned', 'picked_up', 'failed')
         ORDER BY t.created_at DESC, t.id DESC",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?;
    load_stops_for_trips(pool, establishment_id, trips).await
}

pub async fn list_active_trips_for_courier(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<Vec<(TripRow, Vec<TripStopRow>)>> {
    let trips: Vec<TripRow> = sqlx::query_as(
        "SELECT DISTINCT t.id, t.establishment_id, t.courier_id, c.display_name AS courier_name,
                t.version, t.created_at
         FROM fleet_trips t
         INNER JOIN fleet_couriers c
           ON c.establishment_id = t.establishment_id AND c.id = t.courier_id
         INNER JOIN fleet_trip_stops s
           ON s.establishment_id = t.establishment_id AND s.trip_id = t.id
         INNER JOIN fleet_deliveries d
           ON d.establishment_id = s.establishment_id
          AND d.id = s.delivery_id
          AND d.courier_id = t.courier_id
          AND d.assignment_no = s.assignment_no
         WHERE t.establishment_id = ?
           AND t.courier_id = ?
           AND d.state IN ('assigned', 'picked_up', 'failed')
         ORDER BY t.created_at DESC, t.id DESC",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_all(pool)
    .await?;
    load_stops_for_trips(pool, establishment_id, trips).await
}

async fn load_stops_for_trips(
    pool: &SqlitePool,
    establishment_id: &str,
    trips: Vec<TripRow>,
) -> AppResult<Vec<(TripRow, Vec<TripStopRow>)>> {
    let mut out = Vec::with_capacity(trips.len());
    for trip in trips {
        let stops: Vec<TripStopRow> = sqlx::query_as(
            "SELECT s.trip_id, s.delivery_id, s.assignment_no, s.position,
                    d.state AS delivery_state, d.version AS delivery_version
             FROM fleet_trip_stops s
             INNER JOIN fleet_trips t
               ON t.establishment_id = s.establishment_id AND t.id = s.trip_id
             INNER JOIN fleet_deliveries d
               ON d.establishment_id = s.establishment_id
              AND d.id = s.delivery_id
              AND d.courier_id = t.courier_id
              AND d.assignment_no = s.assignment_no
             WHERE s.establishment_id = ? AND s.trip_id = ?
             ORDER BY s.position ASC",
        )
        .bind(establishment_id)
        .bind(&trip.id)
        .fetch_all(pool)
        .await?;
        if !stops.is_empty() {
            out.push((trip, stops));
        }
    }
    Ok(out)
}
