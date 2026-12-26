//! Queries for QR Loyalty customer card links, immutable redemption snapshots,
//! and Delivery checkout coupon consumption tracking.

use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActiveCardLink {
    pub id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CardLinkTarget {
    pub link_id: String,
    pub establishment_id: String,
    pub establishment_name: String,
    pub establishment_slug: String,
    pub accent_color: String,
    pub wallet_id: String,
    pub balance_points: i64,
    pub storefront_published: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CouponLookupRow {
    pub redemption_id: String,
    pub wallet_id: String,
    pub code_hash: String,
    pub code_expires_on: Option<String>,
    pub fulfilled_at: Option<String>,
    pub voided_at: Option<String>,
    pub active_order_id: Option<String>,
    pub reward_kind: String,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActiveCouponRow {
    pub redemption_id: String,
    pub reward_name: String,
    pub reward_name_en: String,
    pub reward_name_es: String,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
    pub code_expires_on: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RedemptionSnapshotRow {
    pub reward_name: String,
    pub reward_name_en: String,
    pub reward_name_es: String,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
}

pub struct NewRedemptionSnapshot<'a> {
    pub redemption_id: &'a str,
    pub establishment_id: &'a str,
    pub wallet_id: &'a str,
    pub reward_kind: &'a str,
    pub reward_name: &'a str,
    pub reward_name_en: &'a str,
    pub reward_name_es: &'a str,
    pub cost_points: i64,
    pub coupon_value_centavos: Option<i64>,
    pub coupon_value_bps: Option<i64>,
    pub source: &'a str,
    pub redeemed_on: &'a str,
    pub created_at: &'a str,
}

pub async fn get_active_for_wallet<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
) -> AppResult<Option<ActiveCardLink>> {
    Ok(sqlx::query_as(
        "SELECT id, created_at
         FROM loyalty_card_links
         WHERE establishment_id = ? AND wallet_id = ? AND revoked_at IS NULL",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?)
}

/// Resolves an active card link token hash for a non-closed wallet.
/// Returns no customer PII (no name, phone or email).
pub async fn find_active_by_token_hash<'e>(
    executor: impl SqliteExecutor<'e>,
    token_hash: &str,
) -> AppResult<Option<CardLinkTarget>> {
    Ok(sqlx::query_as(
        "SELECT l.id AS link_id,
                l.establishment_id,
                e.name AS establishment_name,
                e.slug AS establishment_slug,
                e.accent_color,
                w.id AS wallet_id,
                w.balance_points,
                COALESCE(s.status = 'published', 0) AS storefront_published
         FROM loyalty_card_links l
         JOIN loyalty_wallets w
           ON w.id = l.wallet_id AND w.establishment_id = l.establishment_id
         JOIN establishments e
           ON e.id = l.establishment_id
         LEFT JOIN storefronts s
           ON s.establishment_id = l.establishment_id
         WHERE l.token_hash = ?
           AND l.revoked_at IS NULL
           AND w.closed_at IS NULL",
    )
    .bind(token_hash)
    .fetch_optional(executor)
    .await?)
}

/// Revokes any existing active card link for the wallet and inserts a new hashed link.
pub async fn replace_card_link_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    wallet_id: &str,
    token_hash: &str,
    created_by: &str,
    now: &str,
) -> AppResult<String> {
    revoke_for_wallet_in(tx, establishment_id, wallet_id, now).await?;
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO loyalty_card_links (
            id, establishment_id, wallet_id, token_hash, created_by, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(wallet_id)
    .bind(token_hash)
    .bind(created_by)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub async fn revoke_for_wallet_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    wallet_id: &str,
    now: &str,
) -> AppResult<u64> {
    let res = sqlx::query(
        "UPDATE loyalty_card_links
         SET revoked_at = ?
         WHERE establishment_id = ? AND wallet_id = ? AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(wallet_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn insert_redemption_snapshot_in(
    tx: &mut Transaction<'_, Sqlite>,
    snap: NewRedemptionSnapshot<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_redemption_snapshots (
            redemption_id, establishment_id, wallet_id, reward_kind,
            reward_name, reward_name_en, reward_name_es, cost_points,
            coupon_value_centavos, coupon_value_bps, source, redeemed_on, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(snap.redemption_id)
    .bind(snap.establishment_id)
    .bind(snap.wallet_id)
    .bind(snap.reward_kind)
    .bind(snap.reward_name)
    .bind(snap.reward_name_en)
    .bind(snap.reward_name_es)
    .bind(snap.cost_points)
    .bind(snap.coupon_value_centavos)
    .bind(snap.coupon_value_bps)
    .bind(snap.source)
    .bind(snap.redeemed_on)
    .bind(snap.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn is_link_active_for_wallet_in<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
    link_id: &str,
) -> AppResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM loyalty_card_links
         WHERE id = ? AND establishment_id = ? AND wallet_id = ? AND revoked_at IS NULL",
    )
    .bind(link_id)
    .bind(establishment_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?;
    Ok(found.is_some())
}

pub async fn get_redemption_snapshot<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    redemption_id: &str,
) -> AppResult<Option<RedemptionSnapshotRow>> {
    Ok(sqlx::query_as(
        "SELECT reward_name, reward_name_en, reward_name_es,
                coupon_value_centavos, coupon_value_bps
         FROM loyalty_redemption_snapshots
         WHERE establishment_id = ? AND redemption_id = ?",
    )
    .bind(establishment_id)
    .bind(redemption_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn count_card_redemptions_on<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
    redeemed_on: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM loyalty_redemption_snapshots
         WHERE establishment_id = ? AND wallet_id = ? AND source = 'card' AND redeemed_on = ?",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .bind(redeemed_on)
    .fetch_one(executor)
    .await?)
}

/// Looks up a coupon redemption by hashed code, preferring the immutable snapshot over
/// the current reward row (legacy redemptions without a snapshot fall back to `loyalty_rewards`).
pub async fn find_coupon_by_code_hash<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    code_hash: &str,
) -> AppResult<Option<CouponLookupRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id AS redemption_id,
                r.wallet_id,
                r.code_hash,
                r.code_expires_on,
                r.fulfilled_at,
                r.voided_at,
                u.order_id AS active_order_id,
                COALESCE(s.reward_kind, rw.kind) AS reward_kind,
                CASE WHEN s.redemption_id IS NOT NULL THEN s.coupon_value_centavos
                     ELSE rw.coupon_value_centavos END AS coupon_value_centavos,
                CASE WHEN s.redemption_id IS NOT NULL THEN s.coupon_value_bps
                     ELSE rw.coupon_value_bps END AS coupon_value_bps
         FROM loyalty_redemptions r
         JOIN loyalty_wallets w
           ON w.id = r.wallet_id AND w.establishment_id = r.establishment_id
         JOIN loyalty_rewards rw
           ON rw.establishment_id = r.establishment_id AND rw.id = r.reward_id
         LEFT JOIN loyalty_redemption_snapshots s
           ON s.redemption_id = r.id AND s.establishment_id = r.establishment_id
         LEFT JOIN loyalty_coupon_order_uses u
           ON u.establishment_id = r.establishment_id AND u.redemption_id = r.id AND u.status = 'consumed'
         WHERE r.establishment_id = ? AND r.code_hash = ? AND w.closed_at IS NULL",
    )
    .bind(establishment_id)
    .bind(code_hash)
    .fetch_optional(executor)
    .await?)
}

/// Atomically marks a loyalty coupon redemption as used by `order_id` inside the checkout transaction.
/// Returns `false` if another order (or manual fulfillment/void) already claimed it.
pub async fn consume_coupon_for_order_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    redemption_id: &str,
    order_id: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let updated = sqlx::query(
        "UPDATE loyalty_redemptions
         SET fulfilled_at = ?
         WHERE establishment_id = ? AND id = ?
           AND fulfilled_at IS NULL AND voided_at IS NULL
           AND code_hash IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM loyalty_coupon_order_uses u
               WHERE u.establishment_id = loyalty_redemptions.establishment_id
                 AND u.redemption_id = loyalty_redemptions.id
                 AND u.status = 'consumed'
           )
           AND EXISTS (
               SELECT 1 FROM loyalty_wallets w
               WHERE w.establishment_id = loyalty_redemptions.establishment_id
                 AND w.id = loyalty_redemptions.wallet_id
                 AND w.closed_at IS NULL
           )",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(redemption_id)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(false);
    }
    let id = Uuid::now_v7().to_string();
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO loyalty_coupon_order_uses (
            id, establishment_id, redemption_id, order_id, status, consumed_at
         ) VALUES (?, ?, ?, ?, 'consumed', ?)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(redemption_id)
    .bind(order_id)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(AppError::Conflict("loyalty_card.error.coupon_unavailable"));
    }
    Ok(true)
}

/// Releases a loyalty coupon consumed by an order that was rejected, expired, or cancelled
/// before acceptance. If its expiration date has passed, extends it to `extended_expires_on`.
pub async fn release_coupon_for_order_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    today_iso: &str,
    extended_expires_on: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let released_redemption: Option<String> = sqlx::query_scalar(
        "UPDATE loyalty_coupon_order_uses
         SET status = 'released', released_at = ?
         WHERE establishment_id = ? AND order_id = ? AND status = 'consumed'
         RETURNING redemption_id",
    )
    .bind(now_iso)
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(redemption_id) = released_redemption else {
        return Ok(false);
    };
    sqlx::query(
        "UPDATE loyalty_redemptions
         SET fulfilled_at = NULL,
             voided_at = CASE
                 WHEN EXISTS (
                     SELECT 1 FROM loyalty_wallets w
                     WHERE w.establishment_id = loyalty_redemptions.establishment_id
                       AND w.id = loyalty_redemptions.wallet_id
                       AND w.closed_at IS NOT NULL
                 ) THEN ?
                 ELSE voided_at
             END,
             code_expires_on = CASE
                 WHEN code_expires_on IS NOT NULL AND code_expires_on < ?
                      AND EXISTS (
                          SELECT 1 FROM loyalty_wallets w
                          WHERE w.establishment_id = loyalty_redemptions.establishment_id
                            AND w.id = loyalty_redemptions.wallet_id
                            AND w.closed_at IS NULL
                      ) THEN ?
                 ELSE code_expires_on
             END
         WHERE establishment_id = ? AND id = ? AND voided_at IS NULL",
    )
    .bind(now_iso)
    .bind(today_iso)
    .bind(extended_expires_on)
    .bind(establishment_id)
    .bind(&redemption_id)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

pub async fn is_redemption_used_in_order<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    redemption_id: &str,
) -> AppResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM loyalty_coupon_order_uses
         WHERE establishment_id = ? AND redemption_id = ? AND status = 'consumed'
         LIMIT 1",
    )
    .bind(establishment_id)
    .bind(redemption_id)
    .fetch_optional(executor)
    .await?;
    Ok(found.is_some())
}

pub async fn list_active_coupons_for_wallet<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
    today_iso: &str,
) -> AppResult<Vec<ActiveCouponRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id AS redemption_id,
                COALESCE(s.reward_name, rw.name) AS reward_name,
                COALESCE(s.reward_name_en, rw.name_en) AS reward_name_en,
                COALESCE(s.reward_name_es, rw.name_es) AS reward_name_es,
                CASE WHEN s.redemption_id IS NOT NULL THEN s.coupon_value_centavos
                     ELSE rw.coupon_value_centavos END AS coupon_value_centavos,
                CASE WHEN s.redemption_id IS NOT NULL THEN s.coupon_value_bps
                     ELSE rw.coupon_value_bps END AS coupon_value_bps,
                r.code_expires_on
         FROM loyalty_redemptions r
         JOIN loyalty_rewards rw
           ON rw.establishment_id = r.establishment_id AND rw.id = r.reward_id
         LEFT JOIN loyalty_redemption_snapshots s
           ON s.redemption_id = r.id AND s.establishment_id = r.establishment_id
         WHERE r.establishment_id = ?
           AND r.wallet_id = ?
           AND r.code_hash IS NOT NULL
           AND r.code_expires_on IS NOT NULL
           AND r.code_expires_on >= ?
           AND r.fulfilled_at IS NULL
           AND r.voided_at IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM loyalty_coupon_order_uses u
               WHERE u.establishment_id = r.establishment_id
                 AND u.redemption_id = r.id
                 AND u.status = 'consumed'
           )
         ORDER BY r.code_expires_on ASC, r.created_at DESC",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .bind(today_iso)
    .fetch_all(executor)
    .await?)
}
