//! What CI uploads (spec 0222): the built UI of a try (R22) and its before and after pictures
//! (R23). Both are signed with the method and path (see `callback.rs`).
//!
//! A bundle is a zip from a workflow job that ran code the agent wrote, so it is hostile: at
//! most 500 entries, regular files only, plain relative names of `[A-Za-z0-9._/-]` (at most 200
//! characters, 6 levels, no `..`), each at most 32 MiB and 128 MiB in all, counted while
//! unpacking (a declared size is not trusted), `index.html` at the top. It is unpacked into a
//! fresh hidden directory inside the canary directory and renamed into place only when all of
//! it passed; anything else leaves nothing behind.

use std::io::{Cursor, Read};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::callback::{signed_body, valid_request_id};
use super::store::RequestStatus;
use super::{ApiResult, DevSettings, store_error, wrong_state};
use crate::ApiExtras;
use crate::error::ApiError;

/// Largest bundle zip.
pub const MAX_BUNDLE_BYTES: usize = 40 * 1024 * 1024;
/// Largest picture.
pub const MAX_PICTURE_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 500;
const MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_NAME_CHARS: usize = 200;
const MAX_LEVELS: usize = 6;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_result", message)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A name inside a bundle: relative, plain characters, no `..`, bounded.
fn plain_name(name: &str) -> bool {
    let levels: Vec<&str> = name.split('/').collect();
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && levels.len() <= MAX_LEVELS
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
        && levels
            .iter()
            .all(|l| !l.is_empty() && *l != "." && *l != "..")
}

/// Checks the archive without unpacking: entries, names, kinds and declared sizes.
fn check_archive(bytes: &[u8]) -> Result<u64, &'static str> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "the bundle is not a zip")?;
    if archive.len() > MAX_ENTRIES {
        return Err("the bundle has too many entries");
    }
    let mut declared: u64 = 0;
    let mut index = false;
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|_| "the bundle is not a zip")?;
        let name = entry
            .name()
            .map_err(|_| "a name in the bundle is not allowed")?;
        let symlink = entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|m| m & 0o170_000 == 0o120_000);
        if symlink || entry.encrypted() {
            return Err("the bundle holds something that is not a regular file");
        }
        if entry.is_dir() {
            if !plain_name(name.trim_end_matches('/')) {
                return Err("a name in the bundle is not allowed");
            }
            continue;
        }
        if !plain_name(&name) {
            return Err("a name in the bundle is not allowed");
        }
        if entry.size() > MAX_ENTRY_BYTES {
            return Err("a file in the bundle is too large");
        }
        declared = declared.saturating_add(entry.size());
        if declared > MAX_TOTAL_BYTES {
            return Err("the bundle is too large when unpacked");
        }
        index |= name == "index.html";
    }
    if !index {
        return Err("the bundle has no index.html at the top");
    }
    Ok(declared)
}

/// Unpacks into `into` (a fresh directory), counting what is read: an entry larger than it
/// declared, or the whole beyond the limit, is refused.
fn unpack(bytes: &[u8], into: &FsPath) -> Result<(), &'static str> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "the bundle is not a zip")?;
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|_| "the bundle is not a zip")?;
        let name = entry
            .name()
            .map_err(|_| "a name in the bundle is not allowed")?
            .into_owned();
        let target = into.join(name.trim_end_matches('/'));
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|_| "the bundle could not be stored")?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| "the bundle could not be stored")?;
        }
        let limit = entry.size().min(MAX_ENTRY_BYTES);
        let mut data = Vec::new();
        (&mut entry)
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|_| "a file in the bundle could not be read")?;
        let n = data.len() as u64;
        if n > limit {
            return Err("a file in the bundle is larger than it says");
        }
        total += n;
        if total > MAX_TOTAL_BYTES {
            return Err("the bundle is too large when unpacked");
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|_| "a name in the bundle is not allowed")?;
        std::io::Write::write_all(&mut file, &data)
            .map_err(|_| "the bundle could not be stored")?;
    }
    Ok(())
}

fn root_of(dev: &DevSettings) -> Option<PathBuf> {
    dev.canary_dir.as_ref().map(|d| d.root().to_path_buf())
}

/// Deletes a stored bundle's directory (its record is gone already or goes with it).
pub(super) async fn remove_bundle(dev: &DevSettings, canary_id: &str) {
    let Some(root) = root_of(dev) else {
        return;
    };
    if !super::callback::valid_canary_id(canary_id) {
        return;
    }
    let dir = root.join(canary_id);
    if tokio::fs::remove_dir_all(&dir).await.is_err() && dir.exists() {
        tracing::warn!("a canary bundle could not be removed");
    }
}

/// Bundles of finished requests go, then the oldest beyond `KO_DEV_CANARY_KEEP`.
async fn prune(dev: &DevSettings) {
    let Ok(stored) = dev.requests.canaries().await else {
        return;
    };
    let mut kept = Vec::new();
    for c in stored {
        let finished = match c.status {
            None => true,
            Some(s) => matches!(
                s,
                RequestStatus::Merged | RequestStatus::Closed | RequestStatus::Cancelled
            ),
        };
        if finished {
            remove_bundle(dev, &c.canary_id).await;
            let _ = dev.requests.delete_canary(&c.canary_id).await;
        } else {
            kept.push(c);
        }
    }
    let over = kept.len().saturating_sub(dev.limits.canary_keep);
    for c in kept.into_iter().take(over) {
        remove_bundle(dev, &c.canary_id).await;
        let _ = dev.requests.delete_canary(&c.canary_id).await;
    }
}

/// `PUT /v1/dev/requests/{id}/canary/{canary_id}` (R22): the UI built for a try.
pub(super) async fn bundle(
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path((id, canary_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dev = &extras.dev;
    let Some(root) = root_of(dev) else {
        return Err(ApiError::not_found());
    };
    if !valid_request_id(&id)
        || canary_id.len() != 32
        || !canary_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        // The signature covers the path; a path that cannot be a bundle's is no route.
        return Err(ApiError::not_found());
    }
    let path = format!("/v1/dev/requests/{id}/canary/{canary_id}");
    let bytes = signed_body(dev, &headers, body, MAX_BUNDLE_BYTES, Some(&path)).await?;
    let now = dev.clock.now();
    if hex(&Sha256::digest(&bytes))[..32] != canary_id {
        return Err(invalid("the canary id is not the bundle's own"));
    }
    let r = dev
        .requests
        .get(&id)
        .await
        .map_err(|e| store_error(e, now))?;
    if matches!(
        r.status,
        RequestStatus::Merged | RequestStatus::Closed | RequestStatus::Cancelled
    ) {
        return Err(wrong_state(r.status));
    }
    let dest = root.join(&canary_id);
    if tokio::fs::symlink_metadata(&dest).await.is_ok() {
        // Content addressed: the same id is the same bundle.
        let _ = dev
            .requests
            .add_canary(&canary_id, &id, bytes.len() as u64, now)
            .await
            .map_err(|e| store_error(e, now))?;
        return Ok((StatusCode::OK, Json(json!({ "canary_id": canary_id }))));
    }
    let declared = check_archive(&bytes).map_err(invalid)?;
    let floor = dev.limits.min_free_mb.saturating_mul(1024 * 1024);
    if let Some(free) = (dev.free_space)(&root)
        && floor > 0
        && free.saturating_sub(declared) < floor
    {
        return Err(ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "no_room",
            "there is not enough room on the server for this preview",
        ));
    }
    let token = ko_auth::random_token(12).ok_or_else(ApiError::internal)?;
    let tmp = root.join(format!(".tmp-{}", token.replace(['-', '_'], "x")));
    let unpacked = {
        let bytes = bytes.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir(&tmp).map_err(|_| "the bundle could not be stored")?;
            unpack(&bytes, &tmp)
        })
        .await
        .unwrap_or(Err("the bundle could not be stored"))
    };
    if let Err(message) = unpacked {
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        return Err(invalid(message));
    }
    if tokio::fs::rename(&tmp, &dest).await.is_err() {
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        if tokio::fs::symlink_metadata(&dest).await.is_err() {
            tracing::error!("a canary bundle could not be put in place");
            return Err(ApiError::internal());
        }
    }
    dev.requests
        .add_canary(&canary_id, &id, bytes.len() as u64, now)
        .await
        .map_err(|e| store_error(e, now))?;
    prune(dev).await;
    Ok((StatusCode::CREATED, Json(json!({ "canary_id": canary_id }))))
}

/// `PUT /v1/dev/requests/{id}/iterations/{n}/screenshots/{before|after}` (R23).
pub(super) async fn screenshot(
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path((id, n, which)): Path<(String, String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    if dev.callback.is_none() {
        return Err(ApiError::not_found());
    }
    let iteration: u32 = n
        .parse()
        .ok()
        .filter(|i| (1..=super::MAX_ITERATION).contains(i) && i.to_string() == n)
        .ok_or_else(ApiError::not_found)?;
    if !valid_request_id(&id) || !matches!(which.as_str(), "before" | "after") {
        return Err(ApiError::not_found());
    }
    let path = format!("/v1/dev/requests/{id}/iterations/{iteration}/screenshots/{which}");
    let bytes = signed_body(dev, &headers, body, MAX_PICTURE_BYTES, Some(&path)).await?;
    if !bytes.starts_with(PNG_MAGIC) {
        return Err(invalid("the picture is not a PNG"));
    }
    let now = dev.clock.now();
    let r = dev
        .requests
        .get(&id)
        .await
        .map_err(|e| store_error(e, now))?;
    if matches!(
        r.status,
        RequestStatus::Merged | RequestStatus::Closed | RequestStatus::Cancelled
    ) {
        return Err(wrong_state(r.status));
    }
    if iteration != r.iteration {
        return Ok(Json(json!({ "stored": false, "stale": true })));
    }
    dev.requests
        .put_screenshot(&id, &which, iteration, bytes.to_vec(), now)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(Json(json!({ "stored": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_relative() {
        for ok in [
            "index.html",
            "assets/app-1.js",
            "a/b/c/d/e/f.txt",
            "x.y_z-1",
        ] {
            assert!(plain_name(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "a\\b",
            "./a",
            "a/b/c/d/e/f/g",
            "sp ace",
            "ü.txt",
        ] {
            assert!(!plain_name(bad), "{bad}");
        }
        assert!(!plain_name(&"a".repeat(201)));
    }
}
