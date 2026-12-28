//! SQLite queries for `public_menu_profiles` (switches, address, and cover photo).

use serde_json::json;
use sqlx::{SqliteConnection, SqlitePool};

use super::audit;
use super::business_hours;
use super::establishments::mark_menu_draft_changed;
use super::mappers::row_to_media;
use super::media::{delete_media_asset_in, insert_replacement_in, take_media_asset_in};
use crate::domain::audit::{AuditAction, AuditScope, NewAuditEntry};
use crate::domain::menu_profile::{MenuPlace, PublicMenuProfile};
use crate::domain::publication::{MediaAsset, MenuSnapshot};
use crate::error::AppResult;
use crate::infrastructure::database::begin_immediate;

#[derive(sqlx::FromRow)]
struct ProfileRow {
    show_hours: i64,
    show_service_modes: i64,
    show_address: i64,
    street: String,
    street_number: String,
    complement: String,
    neighborhood: String,
    city: String,
    uf: String,
    cep: String,
    cover_asset_id: Option<String>,
    updated_at: String,
}

impl From<ProfileRow> for PublicMenuProfile {
    fn from(r: ProfileRow) -> Self {
        Self {
            show_hours: r.show_hours != 0,
            show_service_modes: r.show_service_modes != 0,
            show_address: r.show_address != 0,
            street: r.street,
            street_number: r.street_number,
            complement: r.complement,
            neighborhood: r.neighborhood,
            city: r.city,
            uf: r.uf,
            cep: r.cep,
            cover_asset_id: r.cover_asset_id,
            updated_at: r.updated_at,
        }
    }
}

pub async fn load(pool: &SqlitePool, est_id: &str) -> AppResult<PublicMenuProfile> {
    let mut conn = pool.acquire().await?;
    load_in(&mut conn, est_id).await
}

pub(crate) async fn load_in(
    conn: &mut SqliteConnection,
    est_id: &str,
) -> AppResult<PublicMenuProfile> {
    let row: Option<ProfileRow> = sqlx::query_as(
        "SELECT show_hours, show_service_modes, show_address,
                street, street_number, complement, neighborhood, city, uf, cep,
                cover_asset_id, updated_at
         FROM public_menu_profiles WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map_or_else(PublicMenuProfile::default, Into::into))
}

pub(super) async fn show_hours_and_modes_in(
    conn: &mut SqliteConnection,
    est_id: &str,
) -> AppResult<(bool, bool)> {
    let row: Option<(i64, i64)> = sqlx::query_as(
        "SELECT show_hours, show_service_modes
         FROM public_menu_profiles WHERE establishment_id = ?",
    )
    .bind(est_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map_or((false, false), |(h, m)| (h != 0, m != 0)))
}

/// Returns `true` when hours or service modes are shown on a live menu that has unpublished edits.
pub async fn needs_hours_publish(pool: &SqlitePool, est_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM establishments e
             INNER JOIN public_menu_profiles p ON p.establishment_id = e.id
             WHERE e.id = ? AND e.is_published = 1 AND e.has_unpublished_changes = 1
               AND (p.show_hours = 1 OR p.show_service_modes = 1)
         )",
    )
    .bind(est_id)
    .fetch_one(pool)
    .await?)
}

/// Attaches the custom cover and opt-in place section inside the display snapshot transaction.
/// Never called by `load_menu_snapshot`, keeping migration-20261124000012 tests compatible.
pub(super) async fn attach_place_and_cover_in(
    conn: &mut SqliteConnection,
    snapshot: &mut MenuSnapshot,
) -> AppResult<()> {
    let est_id = snapshot.establishment.id.clone();
    let row: Option<ProfileRow> = sqlx::query_as(
        "SELECT show_hours, show_service_modes, show_address,
                street, street_number, complement, neighborhood, city, uf, cep,
                cover_asset_id, updated_at
         FROM public_menu_profiles WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let profile = PublicMenuProfile::from(row);
    if let Some(cover_id) = profile.cover_asset_id.as_deref() {
        let cover_row =
            sqlx::query("SELECT * FROM media_assets WHERE id = ? AND establishment_id = ?")
                .bind(cover_id)
                .bind(&est_id)
                .fetch_optional(&mut *conn)
                .await?;
        snapshot.cover = cover_row.map(|r| row_to_media(&r));
    }
    if profile.show_hours || profile.show_service_modes || profile.show_address {
        let schedule = if profile.show_hours || profile.show_service_modes {
            business_hours::load_in(&mut *conn, &est_id).await?
        } else {
            Default::default()
        };
        snapshot.place = MenuPlace::from_profile_and_schedule(&profile, &schedule);
    }
    Ok(())
}

/// Saves menu display switches and postal address. Preserves `cover_asset_id`.
/// Marks the draft and appends audit rows only when a stored field actually changed.
pub async fn save_menu_info(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    next: &PublicMenuProfile,
    now: &str,
) -> AppResult<bool> {
    let mut tx = begin_immediate(pool).await?;
    let old = load_in(&mut tx, scope.est_id).await?;

    let switches: Vec<&str> = [
        ("show_hours", old.show_hours != next.show_hours),
        (
            "show_service_modes",
            old.show_service_modes != next.show_service_modes,
        ),
        ("show_address", old.show_address != next.show_address),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect();
    let address_changed = old.street != next.street
        || old.street_number != next.street_number
        || old.complement != next.complement
        || old.neighborhood != next.neighborhood
        || old.city != next.city
        || old.uf != next.uf
        || old.cep != next.cep;

    if switches.is_empty() && !address_changed {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO public_menu_profiles (
            establishment_id, show_hours, show_service_modes, show_address,
            street, street_number, complement, neighborhood, city, uf, cep, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
            show_hours = excluded.show_hours,
            show_service_modes = excluded.show_service_modes,
            show_address = excluded.show_address,
            street = excluded.street,
            street_number = excluded.street_number,
            complement = excluded.complement,
            neighborhood = excluded.neighborhood,
            city = excluded.city,
            uf = excluded.uf,
            cep = excluded.cep,
            updated_at = excluded.updated_at",
    )
    .bind(scope.est_id)
    .bind(i64::from(next.show_hours))
    .bind(i64::from(next.show_service_modes))
    .bind(i64::from(next.show_address))
    .bind(&next.street)
    .bind(&next.street_number)
    .bind(&next.complement)
    .bind(&next.neighborhood)
    .bind(&next.city)
    .bind(&next.uf)
    .bind(&next.cep)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    mark_menu_draft_changed(&mut tx, scope.est_id, now).await?;
    if !switches.is_empty() {
        audit::append_in(
            &mut tx,
            scope,
            NewAuditEntry::new(AuditAction::SettingsChanged).details(json!({ "fields": switches })),
        )
        .await?;
    }
    if address_changed {
        audit::append_in(
            &mut tx,
            scope,
            NewAuditEntry::new(AuditAction::AddressChanged),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Stores `cover` in place of the present cover, or removes it when `None`. The image is inserted here
/// with the id of its establishment, so a cover never points to an image of another one. Returns the
/// cover that lost its place: remove its files.
pub(crate) async fn set_cover_with_scope(
    pool: &SqlitePool,
    scope: AuditScope<'_>,
    cover: Option<&MediaAsset>,
    now: &str,
) -> AppResult<Option<MediaAsset>> {
    let mut tx = begin_immediate(pool).await?;
    let old_id = load_in(&mut tx, scope.est_id).await?.cover_asset_id;
    if cover.is_none() && old_id.is_none() {
        return Ok(None);
    }
    let replaced = match cover {
        Some(cover) => insert_replacement_in(&mut tx, cover, old_id.as_deref()).await?,
        None => take_media_asset_in(&mut tx, scope.est_id, old_id.as_deref()).await?,
    };
    sqlx::query(
        "INSERT INTO public_menu_profiles (establishment_id, cover_asset_id, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT(establishment_id) DO UPDATE SET
            cover_asset_id = excluded.cover_asset_id,
            updated_at = excluded.updated_at",
    )
    .bind(scope.est_id)
    .bind(cover.map(|cover| &cover.id))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if let Some(old) = &replaced {
        delete_media_asset_in(&mut tx, scope.est_id, &old.id).await?;
    }

    mark_menu_draft_changed(&mut tx, scope.est_id, now).await?;
    let action = if cover.is_some() {
        "updated"
    } else {
        "removed"
    };
    audit::append_in(
        &mut tx,
        scope,
        NewAuditEntry::new(AuditAction::CoverChanged).details(json!({ "action": action })),
    )
    .await?;
    tx.commit().await?;
    Ok(replaced)
}
