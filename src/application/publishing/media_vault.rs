//! Private copy of the last published menu's media (`media/{est_id}/menu-published`),
//! included in volume backups so `republish-all` survives deleted draft photos or empty `published/`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use super::retired_assets::RetiredAssets;
use crate::config::Config;
use crate::error::AppResult;
use crate::infrastructure::storage::resolve_safe_subpath;

const VAULT_DIR_NAME: &str = "menu-published";
const RETIRED_FOLDER: &str = "menu-vault";

/// Loads a published menu image trying `published/{slug}/media/`, uploads (`media/{est_id}/`),
/// and finally the private vault (`media/{est_id}/menu-published/`).
pub(super) fn load_media_with_vault<'a>(
    config: &Config,
    est_id: &str,
    slug: &str,
    filename: &str,
) -> AppResult<Cow<'a, [u8]>> {
    let pub_media = resolve_safe_subpath(&config.published_dir(), slug)?.join("media");
    let pub_file = resolve_safe_subpath(&pub_media, filename)?;
    if pub_file.is_file() {
        return Ok(Cow::Owned(fs::read(pub_file)?));
    }
    let uploads = resolve_safe_subpath(&config.media_dir(), est_id)?;
    let upload_file = resolve_safe_subpath(&uploads, filename)?;
    if upload_file.is_file() {
        return Ok(Cow::Owned(fs::read(upload_file)?));
    }
    let vault = uploads.join(VAULT_DIR_NAME);
    let vault_file = resolve_safe_subpath(&vault, filename)?;
    Ok(Cow::Owned(fs::read(vault_file)?))
}

/// Keeps a private copy of every file in `keep_media` using hard links (copy fallback).
/// Logs warnings instead of failing normal publications if the vault cannot be updated.
pub(super) fn preserve_published_media(
    config: &Config,
    est_id: &str,
    slug: &str,
    keep_media: &HashSet<String>,
    retired: &RetiredAssets,
    now: SystemTime,
) {
    let Ok(uploads) = resolve_safe_subpath(&config.media_dir(), est_id) else {
        return;
    };
    let Ok(pub_media) =
        resolve_safe_subpath(&config.published_dir(), slug).map(|d| d.join("media"))
    else {
        return;
    };
    let vault = uploads.join(VAULT_DIR_NAME);
    if let Err(error) = fs::create_dir_all(&vault) {
        tracing::warn!(establishment_id = %est_id, %error, "menu media vault dir failed");
        return;
    }

    for filename in keep_media {
        let Ok(vault_file) = resolve_safe_subpath(&vault, filename) else {
            continue;
        };
        let _ = retired.keep_live(RETIRED_FOLDER, filename);
        if vault_file.is_file() {
            continue;
        }
        let source = resolve_source(&pub_media, &uploads, filename);
        let Some(source) = source else {
            tracing::warn!(establishment_id = %est_id, %filename, "menu media vault source missing");
            continue;
        };
        if let Err(error) = link_or_copy(&source, &vault_file) {
            tracing::warn!(establishment_id = %est_id, %filename, %error, "menu media vault preserve failed");
        }
    }

    retired.prune(&vault, RETIRED_FOLDER, now, |name| {
        !keep_media.contains(name)
    });
}

pub(super) fn remove_vault(config: &Config, est_id: &str) {
    if let Ok(uploads) = resolve_safe_subpath(&config.media_dir(), est_id) {
        let _ = fs::remove_dir_all(uploads.join(VAULT_DIR_NAME));
    }
}

fn resolve_source(pub_media: &Path, uploads: &Path, filename: &str) -> Option<std::path::PathBuf> {
    if let Ok(p) = resolve_safe_subpath(pub_media, filename)
        && p.is_file()
    {
        return Some(p);
    }
    if let Ok(u) = resolve_safe_subpath(uploads, filename)
        && u.is_file()
    {
        return Some(u);
    }
    None
}

fn link_or_copy(source: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::hard_link(source, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => {
            let parent = dest.parent().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent dir")
            })?;
            let tmp = parent.join(format!(
                ".tmp-{}-{}",
                dest.file_name().and_then(|n| n.to_str()).unwrap_or("asset"),
                uuid::Uuid::now_v7()
            ));
            let copy_res = fs::copy(source, &tmp).and_then(|_| fs::rename(&tmp, dest));
            if copy_res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            copy_res
        }
    }
}
