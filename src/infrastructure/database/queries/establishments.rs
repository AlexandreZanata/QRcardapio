use sqlx::{Row, SqliteConnection, SqliteExecutor, SqlitePool};

use super::audit;
use super::mappers::row_to_establishment;
use crate::domain::audit::{AuditAction, AuditScope, NewAuditEntry};
use crate::domain::establishment::Establishment;
use crate::error::{AppError, AppResult};
use crate::infrastructure::database::begin_immediate;

pub async fn is_establishment_owner(
    pool: &SqlitePool,
    est: &str,
    account: &str,
) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM establishment_members
         WHERE account_id = ? AND establishment_id = ? AND member_role = 'owner')",
    )
    .bind(account)
    .bind(est)
    .fetch_one(pool)
    .await?)
}

pub async fn find_owned_establishment_for_account<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: &str,
) -> AppResult<Option<Establishment>> {
    let row = sqlx::query(
        "SELECT e.*
         FROM establishments e
         INNER JOIN establishment_members m ON m.establishment_id = e.id
         WHERE m.account_id = ? AND m.member_role = 'owner'
         ORDER BY m.created_at ASC
         LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| row_to_establishment(&r)))
}

pub async fn find_establishment_for_account<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: &str,
) -> AppResult<Option<Establishment>> {
    let row = sqlx::query(
        "SELECT e.*
         FROM establishments e
         INNER JOIN establishment_members m ON m.establishment_id = e.id
         WHERE m.account_id = ?
         ORDER BY m.created_at ASC
         LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| row_to_establishment(&r)))
}

/// First establishment of an account together with the member role it holds there.
pub async fn find_membership_for_account(
    pool: &SqlitePool,
    account_id: &str,
) -> AppResult<Option<(Establishment, String)>> {
    let row = sqlx::query(
        "SELECT e.*, m.member_role AS membership_role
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
         ORDER BY m.priority ASC, m.created_at ASC
         LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| (row_to_establishment(&r), r.get("membership_role"))))
}

pub async fn is_slug_locked(pool: &SqlitePool, est_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM establishments WHERE id = ?1 AND published_version > 0
             UNION ALL
             SELECT 1 FROM storefronts WHERE establishment_id = ?1 AND published_version > 0
         )",
    )
    .bind(est_id)
    .fetch_one(pool)
    .await?)
}

pub async fn find_establishment_by_id(
    pool: &SqlitePool,
    est_id: &str,
) -> AppResult<Option<Establishment>> {
    let row = sqlx::query("SELECT * FROM establishments WHERE id = ?")
        .bind(est_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| row_to_establishment(&r)))
}

pub async fn establishment_slug_exists(pool: &SqlitePool, slug: &str) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM establishments WHERE slug = ?)")
            .bind(slug)
            .fetch_one(pool)
            .await?,
    )
}

/// Whether the public menu exists and is behind the draft.
#[derive(Debug, Clone, Copy, sqlx::FromRow)]
pub struct PublicMenuState {
    pub is_published: bool,
    pub has_unpublished_changes: bool,
}

pub async fn public_menu_state_in(
    conn: &mut SqliteConnection,
    est_id: &str,
) -> AppResult<PublicMenuState> {
    Ok(sqlx::query_as(
        "SELECT is_published, has_unpublished_changes FROM establishments WHERE id = ?",
    )
    .bind(est_id)
    .fetch_one(conn)
    .await?)
}

pub async fn create_establishment_with_member(
    pool: &SqlitePool,
    mut est: Establishment,
    account_id: &str,
    activate_session: Option<(&str, &str)>,
    alternatives: impl Iterator<Item = String> + Send,
) -> AppResult<Establishment> {
    let mut tx = begin_immediate(pool).await?;
    // Check inside the write transaction so parallel onboarding from one account is idempotent.
    // Only owned establishments prevent creating an own restaurant (managers and staff may own one).
    if let Some(existing) = find_owned_establishment_for_account(&mut *tx, account_id).await? {
        if let Some((session_id, csrf_token)) = activate_session {
            super::session_units::activate_created(
                &mut tx,
                session_id,
                account_id,
                &existing.id,
                csrf_token,
                &est.created_at,
            )
            .await?;
        }
        tx.commit().await?;
        return Ok(existing);
    }

    let mut candidates = std::iter::once(est.slug.clone()).chain(alternatives);
    loop {
        est.slug = candidates
            .next()
            .ok_or(AppError::Conflict("error.slug_taken"))?;
        if try_insert_establishment(&mut tx, &est).await? {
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

    if let Some((session_id, csrf_token)) = activate_session {
        super::session_units::activate_created(
            &mut tx,
            session_id,
            account_id,
            &est.id,
            csrf_token,
            &est.created_at,
        )
        .await?;
    }

    tx.commit().await?;
    Ok(est)
}

async fn try_insert_establishment(
    conn: &mut SqliteConnection,
    est: &Establishment,
) -> AppResult<bool> {
    let result = sqlx::query(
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
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

#[allow(clippy::too_many_arguments)]
pub async fn update_establishment_profile(
    pool: &SqlitePool,
    est_id: &str,
    slug: &str,
    name: &str,
    description: &str,
    description_en: &str,
    description_es: &str,
    accent_color: &str,
    google_maps_url: Option<Option<&str>>,
    google_review_url: Option<Option<&str>>,
    now: &str,
) -> AppResult<Option<Establishment>> {
    update_establishment_profile_with_scope(
        pool,
        AuditScope::system(est_id),
        slug,
        name,
        description,
        description_en,
        description_es,
        accent_color,
        google_maps_url,
        google_review_url,
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn update_establishment_profile_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    slug: &str,
    name: &str,
    description: &str,
    description_en: &str,
    description_es: &str,
    accent_color: &str,
    google_maps_url: Option<Option<&str>>,
    google_review_url: Option<Option<&str>>,
    now: &str,
) -> AppResult<Option<Establishment>> {
    let est_id = scope.est_id;
    let mut tx = begin_immediate(pool).await?;
    let old_row = sqlx::query("SELECT * FROM establishments WHERE id = ?")
        .bind(est_id)
        .fetch_optional(&mut *tx)
        .await?
        .map(|r| row_to_establishment(&r));
    let row = sqlx::query(
        "UPDATE establishments
         SET slug = ?, name = ?, description = ?, description_en = ?, description_es = ?,
             accent_color = ?,
             google_maps_url = CASE WHEN ? THEN ? ELSE google_maps_url END,
             google_review_url = CASE WHEN ? THEN ? ELSE google_review_url END,
             has_unpublished_changes = 1, updated_at = ?
         WHERE id = ? AND (
             (published_version = 0 AND NOT EXISTS (
                 SELECT 1 FROM storefronts s WHERE s.establishment_id = establishments.id AND s.published_version > 0
             ))
             OR slug = ?
         )
         RETURNING *",
    )
    .bind(slug)
    .bind(name)
    .bind(description)
    .bind(description_en)
    .bind(description_es)
    .bind(accent_color)
    .bind(google_maps_url.is_some())
    .bind(google_maps_url.flatten())
    .bind(google_review_url.is_some())
    .bind(google_review_url.flatten())
    .bind(now)
    .bind(est_id)
    .bind(slug)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let updated = row_to_establishment(&row);
    if let Some(old) = old_row {
        let mut fields = Vec::new();
        if old.name != updated.name {
            fields.push("name");
        }
        if old.slug != updated.slug {
            fields.push("slug");
        }
        if old.description != updated.description
            || old.description_en != updated.description_en
            || old.description_es != updated.description_es
        {
            fields.push("description");
        }
        if old.accent_color != updated.accent_color {
            fields.push("accent_color");
        }
        if old.google_maps_url != updated.google_maps_url {
            fields.push("google_maps_url");
        }
        if old.google_review_url != updated.google_review_url {
            fields.push("google_review_url");
        }
        if !fields.is_empty() {
            audit::append_in(
                &mut tx,
                scope,
                NewAuditEntry::new(AuditAction::SettingsChanged)
                    .details(serde_json::json!({ "fields": fields })),
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(Some(updated))
}

pub async fn set_establishment_logo(
    pool: &SqlitePool,
    est_id: &str,
    asset_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    set_establishment_logo_with_scope(pool, AuditScope::system(est_id), asset_id, now).await
}

pub async fn set_establishment_logo_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    asset_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    set_establishment_logo_in(&mut tx, scope, asset_id, now).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn set_establishment_logo_in(
    conn: &mut SqliteConnection,
    scope: AuditScope<'_>,
    asset_id: Option<&str>,
    now: &str,
) -> AppResult<()> {
    let est_id = scope.est_id;
    let old: Option<String> =
        sqlx::query_scalar("SELECT logo_asset_id FROM establishments WHERE id = ?")
            .bind(est_id)
            .fetch_optional(&mut *conn)
            .await?
            .flatten();
    sqlx::query(
        "UPDATE establishments
         SET logo_asset_id = ?, has_unpublished_changes = 1, updated_at = ?
         WHERE id = ?",
    )
    .bind(asset_id)
    .bind(now)
    .bind(est_id)
    .execute(&mut *conn)
    .await?;
    if old.as_deref() != asset_id {
        audit::append_in(
            &mut *conn,
            scope,
            NewAuditEntry::new(AuditAction::SettingsChanged)
                .details(serde_json::json!({ "fields": ["logo"] })),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn mark_menu_draft_changed(
    conn: &mut sqlx::SqliteConnection,
    est_id: &str,
    now: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE establishments SET has_unpublished_changes = 1, updated_at = ? WHERE id = ?",
    )
    .bind(now)
    .bind(est_id)
    .execute(conn)
    .await?;
    Ok(())
}
