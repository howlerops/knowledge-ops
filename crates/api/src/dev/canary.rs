//! Canary UI bundles (spec 0100, ADR 0015 decision 2).
//!
//! `KO_UI_CANARY_DIR` holds one built UI per sub-directory, named by canary id. A person with dev
//! access can switch their own session to the bundle of one of their own change requests; the
//! switch is the `ko_canary` cookie, and the UI file handler honours it only while all of these
//! hold, on every request:
//!
//! 1. the path is not the API's (`/v1/**`, `/mcp`, `/healthz`, `/auth/**`, `/scim/**`);
//! 2. the request carries a valid session (or bearer token) of a person;
//! 3. that person has dev access now (a person removed from `KO_DEV_ACCESS` is back on the normal
//!    UI at their next request);
//! 4. the cookie holds a canary id of the exact shape `^[a-z0-9]{8,40}$` that one of *that
//!    person's own* change requests holds (the cookie is not signed, so it is checked, not
//!    trusted);
//! 5. the id names a real directory of the canary directory (not a symlink, not elsewhere) with
//!    an `index.html` inside.
//!
//! Anything else serves the normal UI and ignores the cookie without a word. Files are looked up
//! like the normal UI's: the request path is a relative path without `..`, and the file's real
//! path must stay inside the bundle, so a symlink out of a bundle is not served.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::extract::FromRequestParts;
use axum::http::header::{CACHE_CONTROL, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::callback::valid_canary_id;
use super::{ApiResult, DevAuthed, DevSettings, has_access};
use crate::audit;
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::signin::cookie_value;
use crate::{ApiExtras, ApiState};

/// The cookie that names the canary a person's session is switched to.
pub const COOKIE: &str = "ko_canary";
/// How long a switch lasts: eight hours.
pub const COOKIE_MAX_AGE_SECONDS: u32 = 8 * 60 * 60;

/// The canary directory is not usable. Names the variable, never the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("KO_UI_CANARY_DIR must be a directory, or a new one in an existing directory")]
pub struct CanaryDirError;

/// A directory of canary bundles, checked once at start.
#[derive(Debug, Clone)]
pub struct CanaryDir {
    root: PathBuf,
}

impl CanaryDir {
    /// Opens the directory, creating it (mode 0700) when it is missing and its parent exists
    /// (spec 0222).
    pub fn open(dir: &Path) -> Result<Self, CanaryDirError> {
        if std::fs::symlink_metadata(dir).is_err() {
            let parent_ok = dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .is_some_and(Path::is_dir);
            if !parent_ok {
                return Err(CanaryDirError);
            }
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir).map_err(|_| CanaryDirError)?;
        }
        let root = std::fs::canonicalize(dir).map_err(|_| CanaryDirError)?;
        if !root.is_dir() {
            return Err(CanaryDirError);
        }
        Ok(Self { root })
    }

    /// The directory's real path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The real path of bundle `id`, if there is one: `id` has the canary shape, names a
    /// directory (not a symlink) directly under the canary directory, and the directory has an
    /// `index.html` that is a regular file inside it.
    pub async fn bundle(&self, id: &str) -> Option<PathBuf> {
        if !valid_canary_id(id) {
            return None;
        }
        let candidate = self.root.join(id);
        let meta = tokio::fs::symlink_metadata(&candidate).await.ok()?;
        if !meta.file_type().is_dir() {
            return None;
        }
        let real = tokio::fs::canonicalize(&candidate).await.ok()?;
        if real.parent() != Some(self.root.as_path()) {
            return None;
        }
        crate::ui::regular_file(&real, &real.join("index.html")).await?;
        Some(real)
    }
}

/// The bundle a request is served from.
#[derive(Debug, Clone)]
pub(crate) struct Active {
    pub id: String,
    pub root: PathBuf,
}

/// The canary of an authenticated caller whose dev access (`dev_access`) is already known, if
/// the cookie names one they may use now (steps 3 to 5 above).
pub(crate) async fn active_for(
    dev: &DevSettings,
    auth: &Authed,
    headers: &HeaderMap,
    dev_access: bool,
) -> Option<Active> {
    let dir = dev.canary_dir.as_ref()?;
    let id = cookie_value(headers, COOKIE)?;
    if !dev_access || !valid_canary_id(id) {
        return None;
    }
    let own = dev
        .requests
        .with_canary(auth.identity.tenant, auth.identity.person, id)
        .await
        .ok()??;
    let root = dir.bundle(own.canary_id.as_deref()?).await?;
    Some(Active {
        id: id.to_owned(),
        root,
    })
}

/// The canary for a UI request, from its own credentials (all five steps). Any failure, of any
/// kind, is `None`: the normal UI is served and nothing says why.
pub(crate) async fn active(
    state: &ApiState,
    extras: &ApiExtras,
    parts: &mut Parts,
) -> Option<Active> {
    let dev = &extras.dev;
    dev.canary_dir.as_ref()?;
    let id = cookie_value(&parts.headers, COOKIE)?;
    if !valid_canary_id(id) {
        return None;
    }
    let auth = Authed::from_request_parts(parts, state).await.ok()?;
    let allowed = has_access(dev, &auth).await.ok()?;
    active_for(dev, &auth, &parts.headers, allowed).await
}

/// Whether the client reached the server over https (directly, or behind a proxy that says so).
fn https(headers: &HeaderMap, uri: &Uri) -> bool {
    uri.scheme_str() == Some("https")
        || headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

fn cookie(value: &str, max_age: u32, secure: bool) -> Option<HeaderValue> {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE}={value}; HttpOnly{secure}; SameSite=Lax; Path=/; Max-Age={max_age}"
    ))
    .ok()
}

fn with_cookie(mut response: Response, cookie: Option<HeaderValue>) -> ApiResult<Response> {
    let cookie = cookie.ok_or_else(ApiError::internal)?;
    let h = response.headers_mut();
    h.append(SET_COOKIE, cookie);
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Select {
    canary_id: String,
}

/// `POST /v1/dev/canary { "canary_id" }`: dev access only. The id must have the canary shape
/// (422 otherwise), be one of the caller's own requests' canaries and exist on disk (both 404,
/// the same answer, so nothing says whether someone else's canary exists). On success the
/// `ko_canary` cookie is set (HttpOnly, SameSite=Lax, 8 hours, Secure over https) and the ledger
/// gets `dev_canary.selected` with the request and canary ids.
pub(super) async fn select(
    DevAuthed(auth, _): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    headers: HeaderMap,
    uri: Uri,
    ApiJson(body): ApiJson<Select>,
) -> ApiResult<Response> {
    let dev = &extras.dev;
    let dir = dev.canary_dir.as_ref().ok_or_else(ApiError::not_found)?;
    if !valid_canary_id(&body.canary_id) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            "the canary id is not valid",
        ));
    }
    let now = dev.clock.now();
    let request = dev
        .requests
        .with_canary(auth.identity.tenant, auth.identity.person, &body.canary_id)
        .await
        .map_err(|e| super::store_error(e, now))?
        .ok_or_else(ApiError::not_found)?;
    dir.bundle(&body.canary_id)
        .await
        .ok_or_else(ApiError::not_found)?;
    audit::record(
        &auth,
        "dev_canary.selected",
        json!({ "request_id": request.id, "canary_id": body.canary_id }),
    )
    .await?;
    let response = axum::Json(json!({
        "canary_id": body.canary_id,
        "request_id": request.id,
    }))
    .into_response();
    with_cookie(
        response,
        cookie(
            &body.canary_id,
            COOKIE_MAX_AGE_SECONDS,
            https(&headers, &uri),
        ),
    )
}

/// `DELETE /v1/dev/canary`: back to the normal UI. Dev access only (a person who lost it is on
/// the normal UI already, and their cookie is ignored until it expires).
pub(super) async fn clear(
    DevAuthed(_auth, _): DevAuthed,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult<Response> {
    let response = axum::Json(json!({ "canary_id": null })).into_response();
    with_cookie(response, cookie("", 0, https(&headers, &uri)))
}
