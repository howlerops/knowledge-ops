//! What CI reports back for a change request (spec 0100).
//!
//! `POST /v1/dev/requests/{id}/result` carries the `result.json` of `scripts/dev/write_result.py`.
//! The caller is the repository's workflow, not a person, so it is authenticated by a signature
//! with a shared secret (`KO_DEV_CALLBACK_SECRET`):
//!
//! ```text
//! X-KO-Signature: t=<unix seconds>,v1=<lowercase hex>
//! v1 = HMAC-SHA256(secret, "<t>" + "." + <raw request body>)
//! ```
//!
//! The timestamp is inside the signed bytes, so it cannot be changed; the server refuses a
//! timestamp more than ten minutes old (or more than a minute ahead) by its injectable clock.
//! The body names the request id, so a signed body cannot be replayed against another request
//! either. A replay of an accepted body inside the window changes nothing and writes nothing.
//!
//! The secret never leaves its [`Secret`]; it is not logged, not in any error and not in any
//! response. Every refusal of the signature is the same answer.

use std::sync::Arc;

use axum::Extension;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::CONTENT_LENGTH;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use hmac::{Hmac, Mac};
use ko_auth::Secret;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use super::store::{Reported, RequestsError, ResultReport};
use super::{ApiResult, RequestStatus, store_error};
use crate::error::ApiError;
use crate::{ApiExtras, ApiState};

/// The header that carries the timestamp and the signature.
pub const SIGNATURE_HEADER: &str = "x-ko-signature";
/// A signed request older than this is refused.
pub const MAX_AGE_SECONDS: i64 = 600;
/// A signed request dated further ahead than this is refused (clock skew allowance).
pub const MAX_SKEW_SECONDS: i64 = 60;
/// The shortest secret accepted at start.
pub const MIN_SECRET_BYTES: usize = 32;
/// The whole body of a result (the real one is a few hundred bytes).
const MAX_BODY: usize = 16 * 1024;

type HmacSha256 = Hmac<Sha256>;

/// A setting of the callback that is not usable. Names the variable, never its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CallbackConfigError {
    #[error("KO_DEV_CALLBACK_SECRET must be at least 32 characters")]
    Secret,
    #[error("KO_DEV_CALLBACK_SECRET needs KO_DEV_REPO (pull request links are checked against it)")]
    Repo,
}

/// The secret CI signs with, and the repository its pull requests must be on.
#[derive(Clone)]
pub struct CallbackConfig {
    secret: Secret,
    owner: String,
    name: String,
}

impl std::fmt::Debug for CallbackConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallbackConfig")
            .field("repo", &format_args!("{}/{}", self.owner, self.name))
            .field("secret", &self.secret)
            .finish()
    }
}

impl CallbackConfig {
    /// `repo` is `owner/name`, as `KO_DEV_REPO`.
    pub fn new(secret: Secret, repo: &str) -> Result<Self, CallbackConfigError> {
        if secret.expose().len() < MIN_SECRET_BYTES {
            return Err(CallbackConfigError::Secret);
        }
        let (owner, name) = repo.split_once('/').ok_or(CallbackConfigError::Repo)?;
        if !super::dispatch::name_part(owner) || !super::dispatch::name_part(name) {
            return Err(CallbackConfigError::Repo);
        }
        Ok(Self {
            secret,
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    /// The MAC of `"<t>.<body>"`. `None` (never, for HMAC) means no key could be made, and the
    /// caller then refuses: there is no fallback key.
    fn mac(&self, unix_seconds: i64, body: &[u8]) -> Option<HmacSha256> {
        let mut mac = HmacSha256::new_from_slice(self.secret.expose().as_bytes()).ok()?;
        mac.update(unix_seconds.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        Some(mac)
    }

    /// Whether `header` is a valid, fresh signature of `body`. The comparison is constant time
    /// (`Mac::verify_slice`).
    fn verify(&self, header: &str, body: &[u8], now_unix: i64) -> bool {
        let Some((t, sig)) = parse_header(header) else {
            return false;
        };
        let Some(sig) = unhex(sig) else {
            return false;
        };
        let Some(mac) = self.mac(t, body) else {
            return false;
        };
        if mac.verify_slice(&sig).is_err() {
            return false;
        }
        let age = now_unix - t;
        (-MAX_SKEW_SECONDS..=MAX_AGE_SECONDS).contains(&age)
    }

    /// `https://github.com/<owner>/<name>/pull/<n>` for the configured repository, rebuilt from
    /// its parts; anything else (another host, repository, path, query, fragment, port or user
    /// part) is `None`.
    fn pull_request_url(&self, raw: &str) -> Option<String> {
        let rest = raw.strip_prefix("https://github.com/")?;
        let mut parts = rest.split('/');
        let (owner, name, kind, number) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || kind != "pull" {
            return None;
        }
        if !owner.eq_ignore_ascii_case(&self.owner) || !name.eq_ignore_ascii_case(&self.name) {
            return None;
        }
        let n: u64 = number.parse().ok().filter(|n| *n > 0)?;
        (n.to_string() == number)
            .then(|| format!("https://github.com/{}/{}/pull/{n}", self.owner, self.name))
    }
}

/// `t=<digits>,v1=<hex>` and nothing else.
fn parse_header(header: &str) -> Option<(i64, &str)> {
    let (first, second) = header.trim().split_once(',')?;
    let t = first.strip_prefix("t=")?;
    let sig = second.strip_prefix("v1=")?;
    if t.is_empty() || t.len() > 12 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((t.parse().ok()?, sig))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) || bytes.len() > 128 {
        return None;
    }
    bytes
        .chunks(2)
        .map(|pair| {
            let digit = |c: u8| match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            };
            Some(digit(pair[0])? << 4 | digit(*pair.get(1)?)?)
        })
        .collect()
}

fn bad_signature() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "invalid_signature",
        "the signature is not valid",
    )
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_result", message)
}

/// The body of `result.json` (`scripts/dev/write_result.py`). Unknown fields are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultBody {
    request_id: Option<String>,
    outcome: String,
    branch: Option<String>,
    pull_request_url: Option<String>,
    check: Option<String>,
    reason: Option<String>,
    canary_id: Option<String>,
}

/// The reasons `write_result.py` can send, and the fixed text shown for each.
fn reason_text(code: &str) -> Option<&'static str> {
    Some(match code {
        "invalid_request" => "the request was not valid",
        "not_configured" => "the workflow is not configured",
        "agent_failed" => "the agent did not finish",
        "no_changes" => "the agent made no changes",
        "patch_refused" => "the change was refused by the safety checks",
        "patch_does_not_apply" => "the change did not apply to the branch",
        "push_failed" => "the branch could not be pushed",
        "pull_request_failed" => "the pull request could not be opened",
        _ => return None,
    })
}

/// `cr_` and 22 characters of URL-safe base64.
pub(super) fn valid_request_id(id: &str) -> bool {
    id.strip_prefix("cr_").is_some_and(|rest| {
        rest.len() == 22
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// `^[a-z0-9]{8,40}$`
pub(crate) fn valid_canary_id(id: &str) -> bool {
    (8..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn validate(cfg: &CallbackConfig, id: &str, body: ResultBody) -> ApiResult<ResultReport> {
    if body.request_id.as_deref() != Some(id) {
        return Err(invalid("the result is for another request"));
    }
    let status = match (body.outcome.as_str(), body.check.as_deref()) {
        ("opened", None | Some("passed" | "not_run")) => RequestStatus::Opened,
        ("opened", Some("failed")) | ("check_failed", None | Some("failed")) => {
            RequestStatus::CheckFailed
        }
        ("refused", None | Some("not_run")) => RequestStatus::Refused,
        ("failed", None | Some("not_run")) => RequestStatus::Failed,
        _ => return Err(invalid("the outcome is not one of the known results")),
    };
    let pr_made = matches!(status, RequestStatus::Opened | RequestStatus::CheckFailed);
    let branch = match body.branch {
        Some(b) if b == format!("dev/{id}") => Some(b),
        Some(_) => return Err(invalid("the branch is not the request's branch")),
        None => None,
    };
    let pull_request_url = match body.pull_request_url {
        Some(url) => Some(
            cfg.pull_request_url(&url)
                .ok_or_else(|| invalid("the pull request is not on the configured repository"))?,
        ),
        None => None,
    };
    if pr_made && (branch.is_none() || pull_request_url.is_none()) {
        return Err(invalid("a pull request result needs its branch and link"));
    }
    let reason = match body.reason {
        None => None,
        Some(code) if !pr_made => Some(
            reason_text(&code)
                .ok_or_else(|| invalid("the reason is not a known one"))?
                .to_owned(),
        ),
        Some(_) => return Err(invalid("a pull request result has no reason")),
    };
    let canary_id = match body.canary_id {
        None => None,
        Some(c) if pr_made && valid_canary_id(&c) => Some(c),
        Some(_) => return Err(invalid("the canary id is not valid here")),
    };
    Ok(ResultReport {
        status,
        reason,
        branch,
        pull_request_url,
        canary_id,
    })
}

/// `POST /v1/dev/requests/{id}/result`.
///
/// Order: no secret configured is a 404 like any unknown path; then the body is read (bounded),
/// then the signature is checked, and only a signed body is parsed or looked up.
pub(super) async fn result(
    State(state): State<ApiState>,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let Some(cfg) = dev.callback.as_ref() else {
        return Err(ApiError::not_found());
    };
    let too_large = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "the request body is too large",
        )
    };
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_BODY) {
        return Err(too_large());
    }
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| too_large())?;
    let now = dev.clock.now();
    let signed = headers
        .get(SIGNATURE_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| cfg.verify(h, &bytes, now.timestamp()));
    if !signed {
        return Err(bad_signature());
    }

    if !valid_request_id(&id) {
        return Err(ApiError::not_found());
    }
    let body: ResultBody = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::bad_request("the body is not a valid result"))?;
    let report = validate(cfg, &id, body)?;
    let detail = json!({
        "request_id": id,
        "status": report.status,
        "reason": report.reason,
        "branch": report.branch,
        "pull_request_url": report.pull_request_url,
        "canary_id": report.canary_id,
        "source": "ci",
    });
    let reported = dev
        .requests
        .report(&id, report, now)
        .await
        .map_err(|e| match e {
            RequestsError::CanaryTaken => ApiError::conflict(
                "canary_taken",
                "that canary id belongs to another change request",
            ),
            RequestsError::WrongState(_) => ApiError::conflict(
                "already_reported",
                "the change request already has a different result",
            ),
            other => store_error(other, now),
        })?;
    let (row, changed) = match reported {
        Reported::Applied(row) => (row, true),
        Reported::Unchanged(row) => (row, false),
    };
    if changed {
        let event = match row.status {
            RequestStatus::Opened => "dev_request.opened",
            RequestStatus::CheckFailed => "dev_request.check_failed",
            RequestStatus::Refused => "dev_request.refused",
            _ => "dev_request.failed",
        };
        let rt = state.runtime.tenant(row.tenant).await.map_err(|e| {
            tracing::error!(error = %e, "dev result: tenant unavailable");
            ApiError::internal()
        })?;
        super::ledger_system(&rt, event, detail).await?;
    }
    Ok(Json(
        json!({ "id": row.id, "status": row.status, "changed": changed }),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn cfg() -> CallbackConfig {
        CallbackConfig::new(Secret::new("s".repeat(40)), "acme/app").unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
    }

    fn sign(c: &CallbackConfig, t: i64, body: &[u8]) -> String {
        let mac = c.mac(t, body).unwrap();
        format!("t={t},v1={}", hex(&mac.finalize().into_bytes()))
    }

    #[test]
    fn the_signature_covers_time_and_body() {
        let c = cfg();
        let header = sign(&c, 1_000, b"{}");
        assert!(c.verify(&header, b"{}", 1_000));
        assert!(c.verify(&header, b"{}", 1_000 + MAX_AGE_SECONDS));
        assert!(!c.verify(&header, b"{}", 1_000 + MAX_AGE_SECONDS + 1));
        assert!(!c.verify(&header, b"{}", 1_000 - MAX_SKEW_SECONDS - 1));
        assert!(!c.verify(&header, b"{ }", 1_000));
        // The timestamp cannot be moved without the secret.
        let moved = header.replacen("t=1000", "t=1001", 1);
        assert!(!c.verify(&moved, b"{}", 1_001));
        for bad in [
            "",
            "t=1000",
            "v1=ab",
            "t=1000,v1=zz",
            "t=,v1=00",
            "x=1,v1=00",
        ] {
            assert!(!c.verify(bad, b"{}", 1_000), "{bad}");
        }
    }

    #[test]
    fn short_secrets_and_bad_repositories_are_refused_without_naming_them() {
        let short = CallbackConfig::new(Secret::new("short"), "acme/app").unwrap_err();
        assert_eq!(short, CallbackConfigError::Secret);
        assert!(!format!("{short}").contains("short"));
        for repo in ["acme", "a/b/c", "../x", "acme/"] {
            assert_eq!(
                CallbackConfig::new(Secret::new("s".repeat(40)), repo).unwrap_err(),
                CallbackConfigError::Repo,
                "{repo}"
            );
        }
        assert!(!format!("{:?}", cfg()).contains(&"s".repeat(8)));
    }

    #[test]
    fn only_pull_requests_of_the_configured_repository_pass() {
        let c = cfg();
        assert_eq!(
            c.pull_request_url("https://github.com/acme/app/pull/17")
                .unwrap(),
            "https://github.com/acme/app/pull/17"
        );
        assert_eq!(
            c.pull_request_url("https://github.com/ACME/App/pull/9")
                .unwrap(),
            "https://github.com/acme/app/pull/9"
        );
        for bad in [
            "http://github.com/acme/app/pull/17",
            "https://github.com/acme/other/pull/17",
            "https://github.com/other/app/pull/17",
            "https://github.com.evil.example/acme/app/pull/17",
            "https://evil.example/acme/app/pull/17",
            "https://user@github.com/acme/app/pull/17",
            "https://github.com:443/acme/app/pull/17",
            "https://github.com/acme/app/pull/17/files",
            "https://github.com/acme/app/pull/17?x=1",
            "https://github.com/acme/app/pull/17#c",
            "https://github.com/acme/app/pull/0",
            "https://github.com/acme/app/pull/017",
            "https://github.com/acme/app/pull/-1",
            "https://github.com/acme/app/issues/17",
            "https://github.com/acme/app/pull/",
            "https://github.com/acme/app",
            "",
        ] {
            assert!(c.pull_request_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn ids_have_their_shapes() {
        assert!(valid_request_id("cr_abcdefghijklmnopqrstuv"));
        assert!(!valid_request_id("cr_short"));
        assert!(!valid_request_id("xx_abcdefghijklmnopqrstuv"));
        assert!(!valid_request_id("cr_abcdefghijklmnopqrst/v"));
        assert!(valid_canary_id("abcd1234"));
        assert!(valid_canary_id(&"a".repeat(40)));
        for bad in [
            "abcd123",
            "ABCD1234",
            "abcd-123",
            "../abcd12",
            "abcd1234/",
            "",
        ] {
            assert!(!valid_canary_id(bad), "{bad}");
        }
        assert!(!valid_canary_id(&"a".repeat(41)));
    }
}
