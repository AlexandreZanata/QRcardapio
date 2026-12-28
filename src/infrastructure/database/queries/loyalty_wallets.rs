//! Queries for QR Loyalty wallets, customer joins, redemptions and Commerce Core order views.

use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyWalletRow {
    pub id: String,
    pub establishment_id: String,
    pub customer_id: String,
    pub balance_points: i64,
    pub next_seq: i64,
    pub consent_recorded_at: String,
    pub opened_at: String,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WalletWithCustomer {
    pub id: String,
    pub customer_id: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub balance_points: i64,
    pub opened_at: String,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RedemptionRow {
    pub id: String,
    pub wallet_id: String,
    pub reward_id: String,
    pub reward_name: String,
    pub reward_kind: String,
    pub entry_id: String,
    pub cost_points: i64,
    pub code_hash: Option<String>,
    pub code_expires_on: Option<String>,
    pub fulfilled_at: Option<String>,
    pub voided_at: Option<String>,
    pub order_number: Option<i64>,
    pub order_business_date: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoyaltyOrderView {
    pub order_id: String,
    pub state: String,
    pub completed_at: Option<String>,
    pub customer_id: Option<String>,
    pub items_subtotal_centavos: i64,
    pub discount_centavos: i64,
    pub total_centavos: i64,
    pub confirmed_centavos: i64,
    pub refunded_centavos: i64,
}

pub async fn get_wallet<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
) -> AppResult<Option<LoyaltyWalletRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, customer_id, balance_points, next_seq,
                consent_recorded_at, opened_at, closed_at
         FROM loyalty_wallets WHERE establishment_id = ? AND id = ?",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn find_wallet_by_customer<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    customer_id: &str,
) -> AppResult<Option<LoyaltyWalletRow>> {
    Ok(sqlx::query_as(
        "SELECT id, establishment_id, customer_id, balance_points, next_seq,
                consent_recorded_at, opened_at, closed_at
         FROM loyalty_wallets WHERE establishment_id = ? AND customer_id = ?",
    )
    .bind(establishment_id)
    .bind(customer_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn list_wallets_with_customer<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    search: Option<&str>,
    limit: i64,
) -> AppResult<Vec<WalletWithCustomer>> {
    let pattern = search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    Ok(sqlx::query_as(
        "SELECT w.id, w.customer_id,
                COALESCE(c.name, '') AS customer_name,
                COALESCE(c.phone_e164, '') AS customer_phone,
                w.balance_points, w.opened_at, w.closed_at
         FROM loyalty_wallets w
         LEFT JOIN customers c ON c.establishment_id = w.establishment_id AND c.id = w.customer_id
         WHERE w.establishment_id = ?
           AND (? IS NULL OR c.name LIKE ? OR c.phone_e164 LIKE ?)
         ORDER BY w.balance_points DESC, w.opened_at DESC, w.id
         LIMIT ?",
    )
    .bind(establishment_id)
    .bind(&pattern)
    .bind(&pattern)
    .bind(&pattern)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn get_wallet_with_customer<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
) -> AppResult<Option<WalletWithCustomer>> {
    Ok(sqlx::query_as(
        "SELECT w.id, w.customer_id,
                COALESCE(c.name, '') AS customer_name,
                COALESCE(c.phone_e164, '') AS customer_phone,
                w.balance_points, w.opened_at, w.closed_at
         FROM loyalty_wallets w
         LEFT JOIN customers c ON c.establishment_id = w.establishment_id AND c.id = w.customer_id
         WHERE w.establishment_id = ? AND w.id = ?",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn enroll_wallet_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    customer_id: &str,
    now: &str,
) -> AppResult<LoyaltyWalletRow> {
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM customers WHERE id = ? AND establishment_id = ? AND erased_at IS NULL",
    )
    .bind(customer_id)
    .bind(establishment_id)
    .fetch_optional(&mut **tx)
    .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("error.not_found"));
    }
    if let Some(existing) =
        find_wallet_by_customer(&mut **tx, establishment_id, customer_id).await?
    {
        return Ok(existing);
    }
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO loyalty_wallets (
            id, establishment_id, customer_id, balance_points, next_seq,
            consent_recorded_at, opened_at
         ) VALUES (?, ?, ?, 0, 1, ?, ?)",
    )
    .bind(&id)
    .bind(establishment_id)
    .bind(customer_id)
    .bind(now)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(LoyaltyWalletRow {
        id,
        establishment_id: establishment_id.to_owned(),
        customer_id: customer_id.to_owned(),
        balance_points: 0,
        next_seq: 1,
        consent_recorded_at: now.to_owned(),
        opened_at: now.to_owned(),
        closed_at: None,
    })
}

pub async fn update_wallet_projection_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    wallet_id: &str,
    delta_points: i64,
    next_seq: i64,
) -> AppResult<()> {
    let res = sqlx::query(
        "UPDATE loyalty_wallets
         SET balance_points = balance_points + ?, next_seq = ?
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(delta_points)
    .bind(next_seq)
    .bind(establishment_id)
    .bind(wallet_id)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() != 1 {
        return Err(AppError::NotFound("error.not_found"));
    }
    Ok(())
}

pub async fn close_wallet_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    wallet_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE loyalty_wallets SET closed_at = COALESCE(closed_at, ?)
         WHERE establishment_id = ? AND id = ?",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(wallet_id)
    .execute(&mut **tx)
    .await?;
    super::loyalty_card_links::revoke_for_wallet_in(tx, establishment_id, wallet_id, now).await?;
    Ok(())
}

pub async fn mark_order_ineligible_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    order_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_order_eligibility (establishment_id, order_id, ineligible_at)
         VALUES (?, ?, ?)
         ON CONFLICT (establishment_id, order_id) DO NOTHING",
    )
    .bind(establishment_id)
    .bind(order_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn is_order_ineligible<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM loyalty_order_eligibility WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?;
    Ok(found.is_some())
}

/// Commerce Core read port for automatic Loyalty credits and refund reversals.
pub async fn order_view<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    order_id: &str,
) -> AppResult<Option<LoyaltyOrderView>> {
    Ok(sqlx::query_as(
        "SELECT o.id AS order_id,
                o.state,
                o.completed_at,
                (SELECT oc.customer_id FROM order_customers oc
                 WHERE oc.establishment_id = o.establishment_id AND oc.order_id = o.id
                 LIMIT 1) AS customer_id,
                o.items_subtotal_centavos,
                o.discount_centavos,
                o.total_centavos,
                COALESCE((SELECT SUM(p.amount_centavos) FROM order_payments p
                          WHERE p.establishment_id = o.establishment_id
                            AND p.order_id = o.id
                            AND p.state IN ('confirmed', 'partially_refunded', 'refunded')), 0) AS confirmed_centavos,
                COALESCE((SELECT SUM(p.refunded_centavos) FROM order_payments p
                          WHERE p.establishment_id = o.establishment_id
                            AND p.order_id = o.id), 0) AS refunded_centavos
         FROM orders o
         WHERE o.establishment_id = ? AND o.id = ?",
    )
    .bind(establishment_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

pub struct NewRedemption<'a> {
    pub id: &'a str,
    pub establishment_id: &'a str,
    pub wallet_id: &'a str,
    pub reward_id: &'a str,
    pub entry_id: &'a str,
    pub code_hash: Option<&'a str>,
    pub code_expires_on: Option<&'a str>,
    pub created_by: Option<&'a str>,
    pub created_at: &'a str,
}

pub async fn insert_redemption_in(
    tx: &mut Transaction<'_, Sqlite>,
    input: NewRedemption<'_>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO loyalty_redemptions (
            id, establishment_id, wallet_id, reward_id, entry_id,
            code_hash, code_expires_on, created_by, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(input.id)
    .bind(input.establishment_id)
    .bind(input.wallet_id)
    .bind(input.reward_id)
    .bind(input.entry_id)
    .bind(input.code_hash)
    .bind(input.code_expires_on)
    .bind(input.created_by)
    .bind(input.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_redemption<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    redemption_id: &str,
) -> AppResult<Option<RedemptionRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id, r.wallet_id, r.reward_id,
                COALESCE(s.reward_name, rw.name) AS reward_name,
                COALESCE(s.reward_kind, rw.kind) AS reward_kind,
                r.entry_id,
                COALESCE(s.cost_points, rw.cost_points) AS cost_points,
                r.code_hash, r.code_expires_on,
                r.fulfilled_at, r.voided_at,
                o.order_number,
                o.business_date AS order_business_date,
                r.created_at
         FROM loyalty_redemptions r
         JOIN loyalty_rewards rw ON rw.establishment_id = r.establishment_id AND rw.id = r.reward_id
         LEFT JOIN loyalty_redemption_snapshots s
           ON s.redemption_id = r.id AND s.establishment_id = r.establishment_id
         LEFT JOIN loyalty_coupon_order_uses u
           ON u.establishment_id = r.establishment_id AND u.redemption_id = r.id AND u.status = 'consumed'
         LEFT JOIN orders o
           ON o.establishment_id = u.establishment_id AND o.id = u.order_id
         WHERE r.establishment_id = ? AND r.id = ?",
    )
    .bind(establishment_id)
    .bind(redemption_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn list_redemptions_for_wallet<'e>(
    executor: impl SqliteExecutor<'e>,
    establishment_id: &str,
    wallet_id: &str,
) -> AppResult<Vec<RedemptionRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id, r.wallet_id, r.reward_id,
                COALESCE(s.reward_name, rw.name) AS reward_name,
                COALESCE(s.reward_kind, rw.kind) AS reward_kind,
                r.entry_id,
                COALESCE(s.cost_points, rw.cost_points) AS cost_points,
                r.code_hash, r.code_expires_on,
                r.fulfilled_at, r.voided_at,
                o.order_number,
                o.business_date AS order_business_date,
                r.created_at
         FROM loyalty_redemptions r
         JOIN loyalty_rewards rw ON rw.establishment_id = r.establishment_id AND rw.id = r.reward_id
         LEFT JOIN loyalty_redemption_snapshots s
           ON s.redemption_id = r.id AND s.establishment_id = r.establishment_id
         LEFT JOIN loyalty_coupon_order_uses u
           ON u.establishment_id = r.establishment_id AND u.redemption_id = r.id AND u.status = 'consumed'
         LEFT JOIN orders o
           ON o.establishment_id = u.establishment_id AND o.id = u.order_id
         WHERE r.establishment_id = ? AND r.wallet_id = ?
         ORDER BY r.created_at DESC, r.id DESC LIMIT 50",
    )
    .bind(establishment_id)
    .bind(wallet_id)
    .fetch_all(executor)
    .await?)
}

pub async fn mark_redemption_fulfilled_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    redemption_id: &str,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE loyalty_redemptions SET fulfilled_at = ?
         WHERE establishment_id = ? AND id = ? AND fulfilled_at IS NULL AND voided_at IS NULL",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(redemption_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn mark_redemption_voided_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    redemption_id: &str,
    now: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE loyalty_redemptions SET voided_at = ?
         WHERE establishment_id = ? AND id = ? AND fulfilled_at IS NULL AND voided_at IS NULL",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(redemption_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Voids pending redemptions of a wallet during LGPD erasure without appending ledger reversals.
pub async fn void_pending_redemptions_for_wallet_in(
    tx: &mut Transaction<'_, Sqlite>,
    establishment_id: &str,
    wallet_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE loyalty_redemptions SET voided_at = ?
         WHERE establishment_id = ? AND wallet_id = ?
           AND fulfilled_at IS NULL AND voided_at IS NULL",
    )
    .bind(now)
    .bind(establishment_id)
    .bind(wallet_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
