//! SQLite queries for the consolidated unit overview and additional units (ADR-019).

use std::collections::HashSet;

use sqlx::{Row, SqlitePool};

use super::session_units;
use crate::domain::establishment::Establishment;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

/// Units one account may own. There is no unit deletion, and every unit keeps a slug forever.
pub const MAX_OWNED_UNITS: i64 = 20;

#[derive(Debug, Clone)]
pub struct UnitSummaryRow {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub role: String,
    pub is_published: bool,
    pub has_unpublished_changes: bool,
    pub published_version: i64,
    pub last_published_at: Option<String>,
    pub category_count: i64,
    pub product_count: i64,
}

/// Lists every establishment the account belongs to (deduplicated, highest role priority first)
/// with read-only catalog counts.
pub async fn list_unit_summaries_for_account(
    pool: &SqlitePool,
    account_id: &str,
) -> AppResult<Vec<UnitSummaryRow>> {
    let rows = sqlx::query(
        "SELECT e.id, e.slug, e.name, m.member_role AS membership_role,
                e.is_published, e.has_unpublished_changes, e.published_version,
                e.last_published_at,
                (SELECT COUNT(*) FROM categories c WHERE c.establishment_id = e.id) AS category_count,
                (SELECT COUNT(*) FROM products p WHERE p.establishment_id = e.id) AS product_count
         FROM establishments e
         INNER JOIN (
             SELECT establishment_id, account_id, member_role, created_at, 0 AS priority
             FROM establishment_members
             WHERE account_id = ?1
             UNION ALL
             SELECT establishment_id, account_id, member_role, created_at, 1 AS priority
             FROM establishment_member_roles
             WHERE account_id = ?1
         ) m ON m.establishment_id = e.id
         ORDER BY m.priority ASC, m.created_at ASC, e.name ASC",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id: String = r.get("id");
        if !seen.insert(id.clone()) {
            continue;
        }
        out.push(UnitSummaryRow {
            id,
            slug: r.get("slug"),
            name: r.get("name"),
            role: r.get("membership_role"),
            is_published: r.get::<i64, _>("is_published") == 1,
            has_unpublished_changes: r.get::<i64, _>("has_unpublished_changes") == 1,
            published_version: r.get("published_version"),
            last_published_at: r.get("last_published_at"),
            category_count: r.get("category_count"),
            product_count: r.get("product_count"),
        });
    }
    Ok(out)
}

/// `true` when the account is a member of more than one unit, with any role.
pub async fn works_in_several_units(pool: &SqlitePool, account_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) > 1 FROM (
             SELECT establishment_id FROM establishment_members WHERE account_id = ?1
             UNION
             SELECT establishment_id FROM establishment_member_roles WHERE account_id = ?1
         )",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await?)
}

/// Explicitly creates an additional unit owned by `account_id` (caller must already own at least
/// one establishment and stay within `MAX_OWNED_UNITS`). Leaves single-unit `/onboarding` untouched.
pub async fn create_additional_unit(
    pool: &SqlitePool,
    mut est: Establishment,
    account_id: &str,
    session_id: &str,
    new_csrf_token: &str,
    alternatives: impl Iterator<Item = String> + Send,
) -> AppResult<Establishment> {
    let mut tx = begin_immediate(pool).await?;
    let owned: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM establishment_members
         WHERE account_id = ? AND member_role = 'owner'",
    )
    .bind(account_id)
    .fetch_one(&mut *tx)
    .await?;
    if owned == 0 {
        return Err(AppError::Forbidden("error.permission_denied"));
    }
    if owned >= MAX_OWNED_UNITS {
        return Err(AppError::Validation("units.error.limit_reached"));
    }

    let mut candidates = std::iter::once(est.slug.clone()).chain(alternatives);
    loop {
        est.slug = candidates
            .next()
            .ok_or(AppError::Conflict("error.slug_taken"))?;
        let inserted = sqlx::query(
            "INSERT INTO establishments (
                id, slug, name, description, description_en, description_es,
                accent_color, logo_asset_id, is_published, published_version,
                has_unpublished_changes, last_published_at, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(slug) DO NOTHING",
        )
        .bind(&est.id)
        .bind(&est.slug)
        .bind(&est.name)
        .bind(&est.description)
        .bind(&est.description_en)
        .bind(&est.description_es)
        .bind(&est.accent_color)
        .bind(&est.logo_asset_id)
        .bind(i64::from(est.is_published))
        .bind(est.published_version)
        .bind(i64::from(est.has_unpublished_changes))
        .bind(&est.last_published_at)
        .bind(&est.created_at)
        .bind(&est.updated_at)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            break;
        }
    }

    sqlx::query(
        "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'owner', ?)",
    )
    .bind(&est.id)
    .bind(account_id)
    .bind(&est.created_at)
    .execute(&mut *tx)
    .await?;

    session_units::activate(
        &mut tx,
        session_id,
        &est.id,
        new_csrf_token,
        &est.updated_at,
    )
    .await?;

    tx.commit().await?;
    Ok(est)
}
