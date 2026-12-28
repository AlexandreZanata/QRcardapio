//! SQLite queries for QR Fleet automatic delivery offers.

use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::fleet::dispatch::DEFAULT_MAX_ACTIVE_PER_COURIER;
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OfferRow {
    pub id: String,
    pub establishment_id: String,
    pub delivery_id: String,
    pub courier_id: String,
    pub delivery_version: i64,
    pub state: String,
    pub offered_at: String,
    pub expires_at: i64,
    pub responded_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DueOfferRow {
    pub id: String,
    pub establishment_id: String,
    pub delivery_id: String,
    pub courier_id: String,
    pub expires_at: i64,
    pub is_stale: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CandidateDeliveryRow {
    pub id: String,
    pub establishment_id: String,
    pub version: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EligibleCourierRow {
    pub id: String,
    pub assigned_count: i64,
    pub last_assigned_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CourierOfferListRow {
    pub id: String,
    pub delivery_id: String,
    pub source: String,
    pub fee_per_delivery_centavos: i64,
    pub neighborhood_label: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeliveryOfferStatsRow {
    pub delivery_id: String,
    pub open_offer_courier_name: Option<String>,
    pub open_offer_expires_at: Option<i64>,
    pub total_offer_count: i64,
}

/// Lists open offers that either expired OR became stale (delivery left `pending`, order left
/// `ready`, version changed, courier paused/offline/deactivated/unlinked/on the road/at limit,
/// or auto-assign turned off).
pub async fn list_due_open_offers<'e>(
    executor: impl SqliteExecutor<'e>,
    now_unix: i64,
    limit: i64,
) -> AppResult<Vec<DueOfferRow>> {
    Ok(sqlx::query_as(
        "SELECT o.id, o.establishment_id, o.delivery_id, o.courier_id, o.expires_at,
                CASE
                    WHEN d.id IS NULL
                      OR d.state <> 'pending'
                      OR d.assignment_no <> 0
                      OR d.version <> o.delivery_version
                      OR (d.source = 'order' AND (ord.id IS NULL OR ord.state <> 'ready'))
                      OR c.id IS NULL
                      OR c.is_active = 0
                      OR c.availability <> 'available'
                      OR c.account_id IS NULL
                      OR COALESCE(s.auto_assign_enabled, 0) = 0
                      OR EXISTS (
                          SELECT 1 FROM fleet_deliveries dp
                          WHERE dp.establishment_id = o.establishment_id
                            AND dp.courier_id = o.courier_id
                            AND dp.state = 'picked_up'
                      )
                      OR (SELECT COUNT(*) FROM fleet_deliveries da
                          WHERE da.establishment_id = o.establishment_id
                            AND da.courier_id = o.courier_id
                            AND da.state = 'assigned') >= COALESCE(s.max_active_per_courier, ?3)
                    THEN 1
                    ELSE 0
                END AS is_stale
         FROM fleet_delivery_offers o
         LEFT JOIN fleet_deliveries d
           ON d.establishment_id = o.establishment_id AND d.id = o.delivery_id
         LEFT JOIN orders ord
           ON d.source = 'order' AND ord.establishment_id = d.establishment_id AND ord.id = d.order_id
         LEFT JOIN fleet_couriers c
           ON c.establishment_id = o.establishment_id AND c.id = o.courier_id
         LEFT JOIN fleet_dispatch_settings s
           ON s.establishment_id = o.establishment_id
         WHERE o.state = 'open'
           AND (
               o.expires_at <= ?1
               OR d.id IS NULL
               OR d.state <> 'pending'
               OR d.assignment_no <> 0
               OR d.version <> o.delivery_version
               OR (d.source = 'order' AND (ord.id IS NULL OR ord.state <> 'ready'))
               OR c.id IS NULL
               OR c.is_active = 0
               OR c.availability <> 'available'
               OR c.account_id IS NULL
               OR COALESCE(s.auto_assign_enabled, 0) = 0
               OR EXISTS (
                   SELECT 1 FROM fleet_deliveries dp
                   WHERE dp.establishment_id = o.establishment_id
                     AND dp.courier_id = o.courier_id
                     AND dp.state = 'picked_up'
               )
               OR (SELECT COUNT(*) FROM fleet_deliveries da
                   WHERE da.establishment_id = o.establishment_id
                     AND da.courier_id = o.courier_id
                     AND da.state = 'assigned') >= COALESCE(s.max_active_per_courier, ?3)
           )
         ORDER BY o.expires_at ASC
         LIMIT ?2",
    )
    .bind(now_unix)
    .bind(limit)
    .bind(DEFAULT_MAX_ACTIVE_PER_COURIER)
    .fetch_all(executor)
    .await?)
}

/// Establishments with auto-assign enabled that have at least one pending unassigned delivery
/// (whose order, if any, is still `ready`) without an open offer.
pub async fn list_auto_assign_establishments<'e>(
    executor: impl SqliteExecutor<'e>,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT s.establishment_id
         FROM fleet_dispatch_settings s
         WHERE s.auto_assign_enabled = 1
           AND s.auto_assign_since IS NOT NULL
           AND EXISTS (
               SELECT 1 FROM fleet_deliveries d
               LEFT JOIN orders ord
                 ON d.source = 'order'
                AND ord.establishment_id = d.establishment_id
                AND ord.id = d.order_id
               WHERE d.establishment_id = s.establishment_id
                 AND d.state = 'pending'
                 AND d.assignment_no = 0
                 AND (d.source <> 'order' OR ord.state = 'ready')
                 AND NOT EXISTS (
                     SELECT 1 FROM fleet_delivery_offers o
                     WHERE o.delivery_id = d.id AND o.state = 'open'
                 )
           )
         ORDER BY s.establishment_id ASC",
    )
    .fetch_all(executor)
    .await?)
}

pub async fn list_candidate_deliveries<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
) -> AppResult<Vec<CandidateDeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.establishment_id, d.version, d.created_at
         FROM fleet_deliveries d
         LEFT JOIN orders ord
           ON d.source = 'order'
          AND ord.establishment_id = d.establishment_id
          AND ord.id = d.order_id
         WHERE d.establishment_id = ?
           AND d.state = 'pending'
           AND d.assignment_no = 0
           AND (d.source <> 'order' OR ord.state = 'ready')
           AND NOT EXISTS (
               SELECT 1 FROM fleet_delivery_offers o
               WHERE o.delivery_id = d.id AND o.state = 'open'
           )
         ORDER BY d.created_at ASC, d.id ASC",
    )
    .bind(establishment_id)
    .fetch_all(executor)
    .await?)
}

/// Checks whether at least one courier could still be offered `delivery_id` once any open offer
/// they currently hold for another delivery finishes (ignores open-offer exclusivity only).
pub async fn has_eligible_courier_ignoring_open_offers<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    delivery_id: &str,
    max_active: i64,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM fleet_couriers c
             WHERE c.establishment_id = ?1
               AND c.is_active = 1
               AND c.availability = 'available'
               AND c.account_id IS NOT NULL
               AND NOT EXISTS (
                   SELECT 1 FROM fleet_delivery_offers o
                   WHERE o.delivery_id = ?2
                     AND o.courier_id = c.id
               )
               AND NOT EXISTS (
                   SELECT 1 FROM fleet_deliveries d
                   WHERE d.establishment_id = c.establishment_id
                     AND d.courier_id = c.id
                     AND d.state = 'picked_up'
               )
               AND (SELECT COUNT(*) FROM fleet_deliveries d
                    WHERE d.establishment_id = c.establishment_id
                      AND d.courier_id = c.id
                      AND d.state = 'assigned') < ?3
         )",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(max_active)
    .fetch_one(executor)
    .await?)
}

/// Returns `(assigned_count, has_picked_up)` for a courier inside a write transaction.
pub async fn courier_active_load_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    courier_id: &str,
) -> AppResult<(i64, bool)> {
    let row: (i64, i64) = sqlx::query_as(
        "SELECT
             (SELECT COUNT(*) FROM fleet_deliveries d
              WHERE d.establishment_id = ?1 AND d.courier_id = ?2 AND d.state = 'assigned'),
             EXISTS(
                 SELECT 1 FROM fleet_deliveries d
                 WHERE d.establishment_id = ?1 AND d.courier_id = ?2 AND d.state = 'picked_up'
             )",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok((row.0, row.1 != 0))
}

pub async fn list_eligible_couriers<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    delivery_id: &str,
    max_active: i64,
) -> AppResult<Vec<EligibleCourierRow>> {
    Ok(sqlx::query_as(
        "SELECT c.id,
                (SELECT COUNT(*) FROM fleet_deliveries d
                 WHERE d.establishment_id = c.establishment_id
                   AND d.courier_id = c.id
                   AND d.state = 'assigned') AS assigned_count,
                (SELECT MAX(d.assigned_at) FROM fleet_deliveries d
                 WHERE d.establishment_id = c.establishment_id
                   AND d.courier_id = c.id
                   AND d.assigned_at IS NOT NULL) AS last_assigned_at
         FROM fleet_couriers c
         WHERE c.establishment_id = ?1
           AND c.is_active = 1
           AND c.availability = 'available'
           AND c.account_id IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM fleet_delivery_offers o
               WHERE o.establishment_id = c.establishment_id
                 AND o.courier_id = c.id
                 AND o.state = 'open'
           )
           AND NOT EXISTS (
               SELECT 1 FROM fleet_delivery_offers o
               WHERE o.delivery_id = ?2
                 AND o.courier_id = c.id
           )
           AND NOT EXISTS (
               SELECT 1 FROM fleet_deliveries d
               WHERE d.establishment_id = c.establishment_id
                 AND d.courier_id = c.id
                 AND d.state = 'picked_up'
           )
           AND (SELECT COUNT(*) FROM fleet_deliveries d
                WHERE d.establishment_id = c.establishment_id
                  AND d.courier_id = c.id
                  AND d.state = 'assigned') < ?3
         ORDER BY assigned_count ASC, c.id ASC",
    )
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(max_active)
    .fetch_all(executor)
    .await?)
}

/// Inserts an open offer if neither the delivery nor the courier already has one (and this pair
/// was never offered before).
pub async fn insert_offer_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    courier_id: &str,
    delivery_version: i64,
    offered_at: &str,
    expires_at: i64,
) -> AppResult<bool> {
    let res = sqlx::query(
        "INSERT OR IGNORE INTO fleet_delivery_offers (
            id, establishment_id, delivery_id, courier_id, delivery_version,
            state, offered_at, expires_at, responded_at
         ) VALUES (?, ?, ?, ?, ?, 'open', ?, ?, NULL)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(establishment_id)
    .bind(delivery_id)
    .bind(courier_id)
    .bind(delivery_version)
    .bind(offered_at)
    .bind(expires_at)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn set_offer_state_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    offer_id: &str,
    expected_state: &str,
    new_state: &str,
    responded_at: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE fleet_delivery_offers
         SET state = ?, responded_at = ?
         WHERE establishment_id = ? AND id = ? AND state = ?",
    )
    .bind(new_state)
    .bind(responded_at)
    .bind(establishment_id)
    .bind(offer_id)
    .bind(expected_state)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn withdraw_open_offers_for_delivery_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    delivery_id: &str,
    responded_at: &str,
) -> AppResult<u64> {
    let res = sqlx::query(
        "UPDATE fleet_delivery_offers
         SET state = 'withdrawn', responded_at = ?
         WHERE establishment_id = ? AND delivery_id = ? AND state = 'open'",
    )
    .bind(responded_at)
    .bind(establishment_id)
    .bind(delivery_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn withdraw_open_offers_for_courier_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    courier_id: &str,
    responded_at: &str,
) -> AppResult<u64> {
    let res = sqlx::query(
        "UPDATE fleet_delivery_offers
         SET state = 'withdrawn', responded_at = ?
         WHERE establishment_id = ? AND courier_id = ? AND state = 'open'",
    )
    .bind(responded_at)
    .bind(establishment_id)
    .bind(courier_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn withdraw_open_offers_for_establishment_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    responded_at: &str,
) -> AppResult<u64> {
    let res = sqlx::query(
        "UPDATE fleet_delivery_offers
         SET state = 'withdrawn', responded_at = ?
         WHERE establishment_id = ? AND state = 'open'",
    )
    .bind(responded_at)
    .bind(establishment_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn get_offer_for_courier_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    offer_id: &str,
    courier_id: &str,
) -> AppResult<Option<OfferRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, delivery_id, courier_id, delivery_version,
                state, offered_at, expires_at, responded_at
         FROM fleet_delivery_offers
         WHERE establishment_id = ? AND id = ? AND courier_id = ?",
    )
    .bind(establishment_id)
    .bind(offer_id)
    .bind(courier_id)
    .fetch_optional(&mut **tx)
    .await?)
}

/// Lists valid open offers for one courier. Before acceptance, exposes ONLY `neighborhood_label`
/// for order deliveries and NO address at all for manual/external deliveries.
pub async fn list_open_offers_for_courier(
    pool: &SqlitePool,
    establishment_id: &str,
    courier_id: &str,
    now_unix: i64,
) -> AppResult<Vec<CourierOfferListRow>> {
    Ok(sqlx::query_as(
        "SELECT o.id, o.delivery_id, d.source, c.fee_per_delivery_centavos,
                CASE
                    WHEN d.source = 'order' THEN COALESCE(odd.neighborhood_label, '')
                    ELSE ''
                END AS neighborhood_label,
                o.expires_at
         FROM fleet_delivery_offers o
         INNER JOIN fleet_deliveries d
           ON d.establishment_id = o.establishment_id AND d.id = o.delivery_id
         INNER JOIN fleet_couriers c
           ON c.establishment_id = o.establishment_id AND c.id = o.courier_id
         LEFT JOIN orders ord
           ON d.source = 'order'
          AND ord.establishment_id = d.establishment_id
          AND ord.id = d.order_id
         LEFT JOIN order_delivery_details odd
           ON d.source = 'order'
          AND odd.establishment_id = d.establishment_id
          AND odd.order_id = d.order_id
         LEFT JOIN fleet_dispatch_settings s
           ON s.establishment_id = o.establishment_id
         WHERE o.establishment_id = ?1
           AND o.courier_id = ?2
           AND o.state = 'open'
           AND o.expires_at > ?3
           AND d.state = 'pending'
           AND d.assignment_no = 0
           AND d.version = o.delivery_version
           AND (d.source <> 'order' OR ord.state = 'ready')
           AND c.is_active = 1
           AND c.availability = 'available'
           AND COALESCE(s.auto_assign_enabled, 0) = 1
           AND NOT EXISTS (
               SELECT 1 FROM fleet_deliveries dp
               WHERE dp.establishment_id = o.establishment_id
                 AND dp.courier_id = o.courier_id
                 AND dp.state = 'picked_up'
           )
           AND (SELECT COUNT(*) FROM fleet_deliveries da
                WHERE da.establishment_id = o.establishment_id
                  AND da.courier_id = o.courier_id
                  AND da.state = 'assigned') < COALESCE(s.max_active_per_courier, ?4)
         ORDER BY o.offered_at ASC",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .bind(now_unix)
    .bind(DEFAULT_MAX_ACTIVE_PER_COURIER)
    .fetch_all(pool)
    .await?)
}

pub async fn list_delivery_offer_stats(
    pool: &SqlitePool,
    establishment_id: &str,
) -> AppResult<Vec<DeliveryOfferStatsRow>> {
    Ok(sqlx::query_as(
        "SELECT o.delivery_id,
                MAX(CASE WHEN o.state = 'open' THEN c.display_name END) AS open_offer_courier_name,
                MAX(CASE WHEN o.state = 'open' THEN o.expires_at END) AS open_offer_expires_at,
                COUNT(*) AS total_offer_count
         FROM fleet_delivery_offers o
         INNER JOIN fleet_couriers c
           ON c.establishment_id = o.establishment_id AND c.id = o.courier_id
         WHERE o.establishment_id = ?
         GROUP BY o.delivery_id",
    )
    .bind(establishment_id)
    .fetch_all(pool)
    .await?)
}
