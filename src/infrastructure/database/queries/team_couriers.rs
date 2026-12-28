//! Link between a team member and the courier profile of QR Fleet (ADR-022).

use sqlx::{Sqlite, Transaction};

use crate::error::{AppError, AppResult};

pub(super) async fn check_courier_linkable_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    courier_id: &str,
    account_id: &str,
) -> AppResult<bool> {
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT is_active, account_id FROM fleet_couriers
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(courier_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(matches!(row, Some((1, None)))
        || matches!(row, Some((1, Some(ref owner))) if owner == account_id))
}

/// Links an active, free profile to the account.
pub(super) async fn link_courier_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
    courier_id: &str,
    now: &str,
) -> AppResult<()> {
    let linked = sqlx::query(
        "UPDATE fleet_couriers
         SET account_id = ?1, updated_at = ?2
         WHERE establishment_id = ?3 AND id = ?4 AND is_active = 1
           AND (account_id IS NULL OR account_id = ?1)",
    )
    .bind(account_id)
    .bind(now)
    .bind(establishment_id)
    .bind(courier_id)
    .execute(&mut **tx)
    .await?;
    if linked.rows_affected() != 1 {
        return Err(AppError::Conflict("team.error.courier_unavailable"));
    }
    Ok(())
}

pub(super) async fn unlink_couriers_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    account_id: &str,
    keep_courier_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    // Clear both location opt-ins and open offers before unlinking so the next person linked
    // to the profile starts opted out and cannot inherit pending offers.
    sqlx::query(
        "UPDATE fleet_courier_location_consents
         SET opted_in = 0, updated_at = ?1
         WHERE establishment_id = ?2
           AND opted_in = 1
           AND courier_id IN (
               SELECT id FROM fleet_couriers
               WHERE establishment_id = ?2 AND account_id = ?3
                 AND (?4 IS NULL OR id <> ?4)
           )",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(account_id)
    .bind(keep_courier_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "UPDATE fleet_courier_customer_location_consents
         SET opted_in = 0, updated_at = ?1
         WHERE establishment_id = ?2
           AND opted_in = 1
           AND courier_id IN (
               SELECT id FROM fleet_couriers
               WHERE establishment_id = ?2 AND account_id = ?3
                 AND (?4 IS NULL OR id <> ?4)
           )",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(account_id)
    .bind(keep_courier_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "UPDATE fleet_delivery_offers
         SET state = 'withdrawn', responded_at = ?1
         WHERE establishment_id = ?2
           AND state = 'open'
           AND courier_id IN (
               SELECT id FROM fleet_couriers
               WHERE establishment_id = ?2 AND account_id = ?3
                 AND (?4 IS NULL OR id <> ?4)
           )",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(account_id)
    .bind(keep_courier_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "UPDATE fleet_couriers
         SET account_id = NULL, updated_at = ?1
         WHERE establishment_id = ?2 AND account_id = ?3
           AND (?4 IS NULL OR id <> ?4)",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(account_id)
    .bind(keep_courier_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
