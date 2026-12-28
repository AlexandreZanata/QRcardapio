//! SQLite queries for QR Delivery order ratings, settings, moderation audit and storefront average.

use chrono::{DateTime, Utc};
use sqlx::{Sqlite, SqliteExecutor, SqlitePool, Transaction};
use uuid::Uuid;

use crate::domain::delivery::ratings::{PublicRatingAverage, RatingFilter};
use crate::error::AppResult;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OrderRatingRow {
    pub order_id: String,
    pub establishment_id: String,
    pub stars: i64,
    pub comment: String,
    pub reply: String,
    pub replied_at: Option<String>,
    pub hidden_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DashboardRatingRow {
    pub order_id: String,
    pub order_number: i64,
    pub business_date: String,
    pub stars: i64,
    pub comment: String,
    pub reply: String,
    pub replied_at: Option<String>,
    pub hidden_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// False once the customer was erased: the store can no longer answer or edit its answer.
    pub can_reply: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportRatingRow {
    pub order_public_id: String,
    pub order_number: i64,
    pub stars: i64,
    pub comment: String,
    pub reply: String,
    pub replied_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct RatingPeriodStats {
    pub count: i64,
    pub sum_stars: i64,
    /// Counts for 1..=5 stars at indices 0..=4.
    pub by_star: [i64; 5],
}

pub async fn get_for_order<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    order_id: &str,
) -> AppResult<Option<OrderRatingRow>> {
    Ok(sqlx::query_as(
        "SELECT order_id, establishment_id, stars, comment, reply,
                replied_at, hidden_at, created_at, updated_at
         FROM order_ratings
         WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(executor)
    .await?)
}

pub async fn insert_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    stars: i64,
    comment: &str,
    now_iso: &str,
) -> AppResult<OrderRatingRow> {
    sqlx::query(
        "INSERT INTO order_ratings (
            order_id, establishment_id, stars, comment, reply, created_at, updated_at
         ) VALUES (?, ?, ?, ?, '', ?, ?)",
    )
    .bind(order_id)
    .bind(est_id)
    .bind(stars)
    .bind(comment)
    .bind(now_iso)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(OrderRatingRow {
        order_id: order_id.to_owned(),
        establishment_id: est_id.to_owned(),
        stars,
        comment: comment.to_owned(),
        reply: String::new(),
        replied_at: None,
        hidden_at: None,
        created_at: now_iso.to_owned(),
        updated_at: now_iso.to_owned(),
    })
}

pub async fn save_reply_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    reply: &str,
    actor_account_id: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let existing: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT replied_at FROM order_ratings WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((prev_replied_at,)) = existing else {
        return Ok(false);
    };
    let action = if prev_replied_at.is_some() {
        "edit_reply"
    } else {
        "reply"
    };
    sqlx::query(
        "UPDATE order_ratings
         SET reply = ?,
             replied_at = COALESCE(replied_at, ?),
             replied_by_account_id = ?,
             updated_at = ?
         WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(reply)
    .bind(now_iso)
    .bind(actor_account_id)
    .bind(now_iso)
    .bind(est_id)
    .bind(order_id)
    .execute(&mut **tx)
    .await?;
    insert_audit_in(tx, est_id, order_id, action, actor_account_id, now_iso).await?;
    Ok(true)
}

pub async fn set_hidden_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    hidden: bool,
    actor_account_id: &str,
    now_iso: &str,
) -> AppResult<bool> {
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM order_ratings WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_optional(&mut **tx)
    .await?;
    if exists.is_none() {
        return Ok(false);
    }
    let (hidden_at, actor, action) = if hidden {
        (Some(now_iso), Some(actor_account_id), "hide")
    } else {
        (None, None, "unhide")
    };
    sqlx::query(
        "UPDATE order_ratings
         SET hidden_at = ?, hidden_by_account_id = ?, updated_at = ?
         WHERE establishment_id = ? AND order_id = ?",
    )
    .bind(hidden_at)
    .bind(actor)
    .bind(now_iso)
    .bind(est_id)
    .bind(order_id)
    .execute(&mut **tx)
    .await?;
    insert_audit_in(tx, est_id, order_id, action, actor_account_id, now_iso).await?;
    Ok(true)
}

async fn insert_audit_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    order_id: &str,
    action: &str,
    actor_account_id: &str,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO delivery_rating_audit (
            id, establishment_id, order_id, action, actor_account_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(est_id)
    .bind(order_id)
    .bind(action)
    .bind(actor_account_id)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Counts 1–2 star ratings that still wait for an answer (including hidden ratings so bad scores
/// stay visible). A rating whose customer was erased can no longer be answered, so it is left out:
/// every rating has its `order_customers` row until erasure deletes it.
pub async fn count_low_unanswered<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_ratings r
         WHERE r.establishment_id = ? AND r.stars <= 2 AND r.replied_at IS NULL
           AND EXISTS (SELECT 1 FROM order_customers oc
                       WHERE oc.establishment_id = r.establishment_id AND oc.order_id = r.order_id)",
    )
    .bind(est_id)
    .fetch_one(executor)
    .await?)
}

/// Fetches `(stars, created_at)` for `est_id` so 30/90-day windows parse RFC 3339 timestamps
/// safely regardless of `Z` vs `+00:00` suffixes.
pub async fn stats_for_windows(
    pool: &SqlitePool,
    est_id: &str,
    now: DateTime<Utc>,
) -> AppResult<(RatingPeriodStats, RatingPeriodStats)> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT stars, created_at FROM order_ratings WHERE establishment_id = ?")
            .bind(est_id)
            .fetch_all(pool)
            .await?;
    let cut_30 = now - chrono::Duration::days(30);
    let cut_90 = now - chrono::Duration::days(90);
    let mut s30 = RatingPeriodStats::default();
    let mut s90 = RatingPeriodStats::default();
    for (stars, created_at) in rows {
        let Ok(dt) = DateTime::parse_from_rfc3339(&created_at) else {
            continue;
        };
        let dt_utc = dt.with_timezone(&Utc);
        let idx = usize::try_from(stars - 1).ok().filter(|i| *i < 5);
        if dt_utc >= cut_90 && dt_utc <= now {
            s90.count = s90.count.saturating_add(1);
            s90.sum_stars = s90.sum_stars.saturating_add(stars);
            if let Some(i) = idx {
                s90.by_star[i] = s90.by_star[i].saturating_add(1);
            }
        }
        if dt_utc >= cut_30 && dt_utc <= now {
            s30.count = s30.count.saturating_add(1);
            s30.sum_stars = s30.sum_stars.saturating_add(stars);
            if let Some(i) = idx {
                s30.by_star[i] = s30.by_star[i].saturating_add(1);
            }
        }
    }
    Ok((s30, s90))
}

pub async fn list_for_dashboard(
    pool: &SqlitePool,
    est_id: &str,
    filter: RatingFilter,
    limit: i64,
    offset: i64,
) -> AppResult<Vec<DashboardRatingRow>> {
    let sql = match filter {
        RatingFilter::All => {
            "SELECT r.order_id, o.order_number, o.business_date,
                    r.stars, r.comment, r.reply, r.replied_at, r.hidden_at,
                    r.created_at, r.updated_at,
                    EXISTS (SELECT 1 FROM order_customers oc
                            WHERE oc.establishment_id = r.establishment_id
                              AND oc.order_id = r.order_id) AS can_reply
             FROM order_ratings r
             JOIN orders o ON o.establishment_id = r.establishment_id AND o.id = r.order_id
             WHERE r.establishment_id = ? AND r.hidden_at IS NULL
             ORDER BY r.created_at DESC, r.order_id DESC
             LIMIT ? OFFSET ?"
        }
        RatingFilter::Low => {
            "SELECT r.order_id, o.order_number, o.business_date,
                    r.stars, r.comment, r.reply, r.replied_at, r.hidden_at,
                    r.created_at, r.updated_at,
                    EXISTS (SELECT 1 FROM order_customers oc
                            WHERE oc.establishment_id = r.establishment_id
                              AND oc.order_id = r.order_id) AS can_reply
             FROM order_ratings r
             JOIN orders o ON o.establishment_id = r.establishment_id AND o.id = r.order_id
             WHERE r.establishment_id = ? AND r.stars <= 2
             ORDER BY r.created_at DESC, r.order_id DESC
             LIMIT ? OFFSET ?"
        }
        RatingFilter::Unanswered => {
            "SELECT r.order_id, o.order_number, o.business_date,
                    r.stars, r.comment, r.reply, r.replied_at, r.hidden_at,
                    r.created_at, r.updated_at,
                    EXISTS (SELECT 1 FROM order_customers oc
                            WHERE oc.establishment_id = r.establishment_id
                              AND oc.order_id = r.order_id) AS can_reply
             FROM order_ratings r
             JOIN orders o ON o.establishment_id = r.establishment_id AND o.id = r.order_id
             WHERE r.establishment_id = ? AND r.replied_at IS NULL
               AND EXISTS (SELECT 1 FROM order_customers oc
                           WHERE oc.establishment_id = r.establishment_id
                             AND oc.order_id = r.order_id)
             ORDER BY r.created_at DESC, r.order_id DESC
             LIMIT ? OFFSET ?"
        }
        RatingFilter::Hidden => {
            "SELECT r.order_id, o.order_number, o.business_date,
                    r.stars, r.comment, r.reply, r.replied_at, r.hidden_at,
                    r.created_at, r.updated_at,
                    EXISTS (SELECT 1 FROM order_customers oc
                            WHERE oc.establishment_id = r.establishment_id
                              AND oc.order_id = r.order_id) AS can_reply
             FROM order_ratings r
             JOIN orders o ON o.establishment_id = r.establishment_id AND o.id = r.order_id
             WHERE r.establishment_id = ? AND r.hidden_at IS NOT NULL
             ORDER BY r.created_at DESC, r.order_id DESC
             LIMIT ? OFFSET ?"
        }
    };
    Ok(sqlx::query_as(sql)
        .bind(est_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?)
}

pub async fn show_average_setting<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
) -> AppResult<bool> {
    let flag: Option<i64> = sqlx::query_scalar(
        "SELECT show_average FROM delivery_rating_settings WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(executor)
    .await?;
    Ok(flag.unwrap_or(0) != 0)
}

pub async fn set_show_average_in(
    tx: &mut Transaction<'_, Sqlite>,
    est_id: &str,
    show_average: bool,
    now_iso: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO delivery_rating_settings (establishment_id, show_average, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT (establishment_id) DO UPDATE SET
            show_average = excluded.show_average,
            updated_at = excluded.updated_at",
    )
    .bind(est_id)
    .bind(show_average)
    .bind(now_iso)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Computes the public storefront average (hidden ratings still count; never includes comments).
pub async fn public_average<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    show_average: bool,
) -> AppResult<Option<PublicRatingAverage>> {
    if !show_average {
        return Ok(None);
    }
    let (count, sum_stars): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(stars), 0)
         FROM order_ratings
         WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_one(executor)
    .await?;
    Ok(PublicRatingAverage::from_totals(true, count, sum_stars))
}

pub async fn published_ids_with_average_enabled(
    pool: &SqlitePool,
    after_id: Option<&str>,
    limit: i64,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT s.establishment_id
         FROM storefronts s
         JOIN delivery_rating_settings rs ON rs.establishment_id = s.establishment_id
         WHERE s.status = 'published'
           AND rs.show_average = 1
           AND (? IS NULL OR s.establishment_id > ?)
         ORDER BY s.establishment_id ASC
         LIMIT ?",
    )
    .bind(after_id)
    .bind(after_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn update_presentation_payload(
    pool: &SqlitePool,
    est_id: &str,
    expected_version: i64,
    payload_json: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE storefront_presentations
         SET payload_json = ?
         WHERE establishment_id = ? AND publication_version = ?",
    )
    .bind(payload_json)
    .bind(est_id)
    .bind(expected_version)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn export_for_customer<'e>(
    executor: impl SqliteExecutor<'e>,
    est_id: &str,
    customer_id: &str,
) -> AppResult<Vec<ExportRatingRow>> {
    Ok(sqlx::query_as(
        "SELECT o.public_id AS order_public_id, o.order_number, r.stars, r.comment,
                r.reply, r.replied_at, r.created_at
         FROM order_ratings r
         JOIN order_customers oc
           ON oc.establishment_id = r.establishment_id AND oc.order_id = r.order_id
         JOIN orders o
           ON o.establishment_id = r.establishment_id AND o.id = r.order_id
         WHERE r.establishment_id = ? AND oc.customer_id = ?
         ORDER BY r.created_at ASC, r.order_id ASC",
    )
    .bind(est_id)
    .bind(customer_id)
    .fetch_all(executor)
    .await?)
}

pub async fn audit_actions_for_order(
    pool: &SqlitePool,
    est_id: &str,
    order_id: &str,
) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT action FROM delivery_rating_audit
         WHERE establishment_id = ? AND order_id = ?
         ORDER BY created_at ASC, id ASC",
    )
    .bind(est_id)
    .bind(order_id)
    .fetch_all(pool)
    .await?)
}
