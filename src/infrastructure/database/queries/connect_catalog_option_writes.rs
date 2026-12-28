//! Variation and add-on option price/availability writes for QR Connect `/api/v1/catalog/*`.

use sqlx::SqliteConnection;

use super::audit;
use super::connect_reads::{ApiAddonOption, ApiVariation};
use super::establishments::mark_menu_draft_changed;
use crate::domain::audit::{Actor, AuditScope};
use crate::error::AppResult;

#[derive(Debug, Default)]
pub struct PriceAvailabilityPatch {
    pub price_centavos: Option<i64>,
    pub is_available: Option<bool>,
}

pub async fn patch_variation_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    var_id: &str,
    patch: PriceAvailabilityPatch,
    now: &str,
) -> AppResult<Option<ApiVariation>> {
    let existing: Option<ApiVariation> = sqlx::query_as(
        "SELECT id, product_id, name, name_en, name_es, price_centavos,
                position, is_available != 0 AS is_available
         FROM product_variations
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(var_id)
    .bind(est_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(existing) = existing else {
        return Ok(None);
    };

    let price_centavos = patch.price_centavos.unwrap_or(existing.price_centavos);
    let is_available = patch.is_available.unwrap_or(existing.is_available);
    sqlx::query(
        "UPDATE product_variations
         SET price_centavos = ?, is_available = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(price_centavos)
    .bind(i64::from(is_available))
    .bind(var_id)
    .bind(est_id)
    .execute(&mut *conn)
    .await?;

    mark_menu_draft_changed(&mut *conn, est_id, now).await?;
    audit::append_product_diff_in(
        conn,
        AuditScope::with_actor(est_id, Actor::integration()),
        audit::ProductDiff {
            subject_kind: "variation",
            subject_id: var_id,
            old_price: existing.price_centavos,
            new_price: price_centavos,
            old_available: existing.is_available,
            new_available: is_available,
        },
    )
    .await?;
    Ok(Some(ApiVariation {
        price_centavos,
        is_available,
        ..existing
    }))
}

pub async fn patch_option_in(
    conn: &mut SqliteConnection,
    est_id: &str,
    opt_id: &str,
    patch: PriceAvailabilityPatch,
    now: &str,
) -> AppResult<Option<ApiAddonOption>> {
    let existing: Option<ApiAddonOption> = sqlx::query_as(
        "SELECT id, group_id, name, name_en, name_es, price_centavos,
                position, is_available != 0 AS is_available
         FROM addon_options
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(opt_id)
    .bind(est_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(existing) = existing else {
        return Ok(None);
    };

    let price_centavos = patch.price_centavos.unwrap_or(existing.price_centavos);
    let is_available = patch.is_available.unwrap_or(existing.is_available);
    sqlx::query(
        "UPDATE addon_options
         SET price_centavos = ?, is_available = ?
         WHERE id = ? AND establishment_id = ?",
    )
    .bind(price_centavos)
    .bind(i64::from(is_available))
    .bind(opt_id)
    .bind(est_id)
    .execute(&mut *conn)
    .await?;

    mark_menu_draft_changed(&mut *conn, est_id, now).await?;
    audit::append_product_diff_in(
        conn,
        AuditScope::with_actor(est_id, Actor::integration()),
        audit::ProductDiff {
            subject_kind: "addon_option",
            subject_id: opt_id,
            old_price: existing.price_centavos,
            new_price: price_centavos,
            old_available: existing.is_available,
            new_available: is_available,
        },
    )
    .await?;
    Ok(Some(ApiAddonOption {
        price_centavos,
        is_available,
        ..existing
    }))
}
