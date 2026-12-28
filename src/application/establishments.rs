use chrono::Utc;
use sqlx::SqlitePool;
use uuid::Uuid;

use super::images::{ensure_storage_left, remove_unused_files};
use crate::application::auth::is_unique_violation;
use crate::application::publishing::PublishLocks;
use crate::domain::audit::{Actor, AuditScope};
use crate::domain::establishment::{
    AccentColor, Establishment, Slug, sanitize_optional_text, validate_non_empty_name,
};
use crate::domain::google_maps::validate_google_maps_link;
use crate::domain::publication::{MediaAsset, MediaKind};
use crate::error::{AppError, AppResult};
use crate::infrastructure::assets::AssetProcessor;
use crate::infrastructure::database::queries::{
    create_establishment_with_member, find_owned_establishment_for_account, set_logo_with_scope,
    update_establishment_profile_with_scope,
};
use crate::infrastructure::security::generate_token_32;

pub struct CreateEstablishmentInput<'a> {
    pub name: &'a str,
    pub slug: &'a str,
    pub description: &'a str,
    pub accent_color: &'a str,
}

pub struct UpdateEstablishmentInput<'a> {
    pub name: &'a str,
    pub slug: &'a str,
    pub description: &'a str,
    pub description_en: &'a str,
    pub description_es: &'a str,
    pub accent_color: &'a str,
    pub google_maps_url: Option<&'a str>,
    pub google_review_url: Option<&'a str>,
}

pub async fn create_establishment(
    pool: &SqlitePool,
    account_id: &str,
    input: CreateEstablishmentInput<'_>,
) -> AppResult<Establishment> {
    create_establishment_inner(pool, None, account_id, input).await
}

/// Creates an owned establishment and switches `session_id` to it in the same transaction.
pub async fn create_establishment_for_session(
    pool: &SqlitePool,
    session_id: &str,
    account_id: &str,
    input: CreateEstablishmentInput<'_>,
) -> AppResult<Establishment> {
    let csrf_token = generate_token_32()?;
    create_establishment_inner(pool, Some((session_id, &csrf_token)), account_id, input).await
}

async fn create_establishment_inner(
    pool: &SqlitePool,
    activate_session: Option<(&str, &str)>,
    account_id: &str,
    input: CreateEstablishmentInput<'_>,
) -> AppResult<Establishment> {
    if activate_session.is_none()
        && let Some(existing) = find_owned_establishment_for_account(pool, account_id).await?
    {
        return Ok(existing);
    }

    let name = validate_non_empty_name(input.name, 100)?;
    let automatic = input.slug.trim().is_empty();
    let slug = if automatic {
        Slug::from_name(&name)
    } else {
        Slug::from_input(input.slug)?
    };
    let alternatives = (0..if automatic { 8 } else { 0 }).map(|_| {
        let random = Uuid::new_v4().into_bytes();
        slug.with_short_code([random[0], random[1], random[2], random[3]])
            .into_string()
    });
    let color = AccentColor::parse(if input.accent_color.trim().is_empty() {
        AccentColor::DEFAULT_HEX
    } else {
        input.accent_color
    })?;
    let description = sanitize_optional_text(input.description, 280);

    let now = Utc::now().to_rfc3339();
    let est = Establishment {
        id: Uuid::now_v7().to_string(),
        slug: slug.as_str().to_string(),
        name,
        description,
        description_en: String::new(),
        description_es: String::new(),
        accent_color: color.as_str().to_string(),
        logo_asset_id: None,
        google_maps_url: None,
        google_review_url: None,
        is_published: false,
        published_version: 0,
        has_unpublished_changes: true,
        last_published_at: None,
        created_at: now.clone(),
        updated_at: now,
    };

    let created =
        create_establishment_with_member(pool, est, account_id, activate_session, alternatives)
            .await?;
    crate::application::affiliates::bind_establishment_referral(pool, account_id, &created.id)
        .await?;
    Ok(created)
}

pub async fn update_profile(
    pool: &SqlitePool,
    publication_locks: &PublishLocks,
    est: &Establishment,
    input: UpdateEstablishmentInput<'_>,
    actor: Option<Actor<'_>>,
) -> AppResult<Establishment> {
    let name = validate_non_empty_name(input.name, 100)?;
    let color = AccentColor::parse(input.accent_color)?;
    let description = sanitize_optional_text(input.description, 280);
    let description_en = sanitize_optional_text(input.description_en, 280);
    let description_es = sanitize_optional_text(input.description_es, 280);

    let google_maps_url = input
        .google_maps_url
        .map(validate_google_maps_link)
        .transpose()?;
    let google_review_url = input
        .google_review_url
        .map(validate_google_maps_link)
        .transpose()?;

    let slug = Slug::from_input(input.slug)?;
    let lock = publication_locks.lock_for(&est.id);
    let _guard = lock.lock().await;

    let scope = match actor {
        Some(a) => AuditScope::with_actor(&est.id, a),
        None => AuditScope::system(&est.id),
    };
    let now = Utc::now().to_rfc3339();
    let updated = update_establishment_profile_with_scope(
        pool,
        scope,
        slug.as_str(),
        &name,
        &description,
        &description_en,
        &description_es,
        color.as_str(),
        google_maps_url,
        google_review_url,
        &now,
    )
    .await;
    match updated {
        Ok(Some(establishment)) => Ok(establishment),
        Ok(None) => Err(AppError::Validation("error.slug_locked")),
        Err(error) if is_unique_violation(&error) => Err(AppError::Conflict("error.slug_taken")),
        Err(error) => Err(error),
    }
}

pub async fn upload_logo(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est: &Establishment,
    raw_bytes: Vec<u8>,
    actor: Option<Actor<'_>>,
) -> AppResult<MediaAsset> {
    if est.logo_asset_id.is_none() {
        ensure_storage_left(pool, &est.id).await?;
    }
    let (asset, _, _) = assets
        .process_and_store(&est.id, MediaKind::Logo, raw_bytes)
        .await?;
    let now = Utc::now().to_rfc3339();
    let saved = set_logo_with_scope(pool, logo_scope(est, actor), Some(&asset), &now).await;
    remove_unused_files(pool, assets, &est.id, Some(&asset), saved).await?;
    Ok(asset)
}

pub async fn remove_logo(
    pool: &SqlitePool,
    assets: &AssetProcessor,
    est: &Establishment,
    actor: Option<Actor<'_>>,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let removed = set_logo_with_scope(pool, logo_scope(est, actor), None, &now).await;
    remove_unused_files(pool, assets, &est.id, None, removed).await
}

fn logo_scope<'a>(est: &'a Establishment, actor: Option<Actor<'a>>) -> AuditScope<'a> {
    match actor {
        Some(actor) => AuditScope::with_actor(&est.id, actor),
        None => AuditScope::system(&est.id),
    }
}
