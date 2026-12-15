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
//! Binary uploads (a UI bundle, a screenshot; spec 0222) do not name the request in their
//! body, so they sign the method and the exact path too:
//!
//! ```text
//! v1 = HMAC-SHA256(secret, "<t>" + "." + "PUT " + <path> + "." + <raw body>)
//! ```
//!
//! The server rebuilds `<path>` from the route parameters it parsed, not from the raw URI.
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

use super::flow;
use super::store::{
    ChangeRequest, CiStart, Effects, EventKind, NotificationKind, Notify, RequestsError,
};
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
        self.verify_with(header, now_unix, |t| self.mac(t, body))
    }

    /// Whether `header` is a valid, fresh signature of an upload of `body` to `path`.
    fn verify_upload(&self, header: &str, path: &str, body: &[u8], now_unix: i64) -> bool {
        self.verify_with(header, now_unix, |t| self.upload_mac(t, path, body))
    }

    fn verify_with(
        &self,
        header: &str,
        now_unix: i64,
        mac_of: impl Fn(i64) -> Option<HmacSha256>,
    ) -> bool {
        let Some((t, sig)) = parse_header(header) else {
            return false;
        };
        let Some(sig) = unhex(sig) else {
            return false;
        };
        let Some(mac) = mac_of(t) else {
            return false;
        };
        if mac.verify_slice(&sig).is_err() {
            return false;
        }
        let age = now_unix - t;
        (-MAX_SKEW_SECONDS..=MAX_AGE_SECONDS).contains(&age)
    }

    /// The MAC of `"<t>.PUT <path>.<body>"`.
    fn upload_mac(&self, unix_seconds: i64, path: &str, body: &[u8]) -> Option<HmacSha256> {
        let mut mac = HmacSha256::new_from_slice(self.secret.expose().as_bytes()).ok()?;
        mac.update(unix_seconds.to_string().as_bytes());
        mac.update(b".PUT ");
        mac.update(path.as_bytes());
        mac.update(b".");
        mac.update(body);
        Some(mac)
    }

    /// `https://github.com/<owner>/<name>/actions/runs/<n>` for the configured repository,
    /// rebuilt from its parts; anything else is `None`.
    fn run_url(&self, raw: &str) -> Option<String> {
        let rest = raw.strip_prefix("https://github.com/")?;
        let mut parts = rest.split('/');
        let (owner, name, actions, runs, number) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        if parts.next().is_some() || actions != "actions" || runs != "runs" {
            return None;
        }
        if !owner.eq_ignore_ascii_case(&self.owner) || !name.eq_ignore_ascii_case(&self.name) {
            return None;
        }
        let n: u64 = number.parse().ok().filter(|n| *n > 0)?;
        (n.to_string() == number).then(|| {
            format!(
                "https://github.com/{}/{}/actions/runs/{n}",
                self.owner, self.name
            )
        })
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

/// The body of `result.json` (`scripts/dev/write_result.py`, `scripts/dev/callback.py`).
/// Unknown fields are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultBody {
    request_id: Option<String>,
    outcome: String,
    #[serde(default)]
    iteration: Option<u32>,
    branch: Option<String>,
    pull_request_url: Option<String>,
    check: Option<String>,
    reason: Option<String>,
    canary_id: Option<String>,
    #[serde(default)]
    run_url: Option<String>,
    #[serde(default)]
    ci: Option<String>,
}

/// The reasons the workflow can send, and the fixed text shown for each (C3).
pub(super) fn reason_text(code: &str) -> Option<&'static str> {
    Some(match code {
        "invalid_request" => "The build could not read the request. Try sending it again.",
        "not_configured" => "Building is not set up yet. An engineer needs to finish the setup.",
        "agent_failed" => {
            "The assistant stopped before it finished. Try asking again, with more detail."
        }
        "no_changes" => "Nothing was changed. The request may need more detail.",
        "patch_refused" => "The change touched files it may not change, so it was not used.",
        "outside_lane" => "The change went beyond the app's screens. An engineer can allow that.",
        "patch_does_not_apply" => "The change no longer fits the latest app. Try asking again.",
        "push_failed" => "The change could not be saved to its branch. An engineer needs to look.",
        "pull_request_failed" => {
            "The change was saved but could not be put up for review. An engineer needs to look."
        }
        "branch_changed" => "Someone changed this request's branch meanwhile. Try asking again.",
        "ready_failed" => super::READY_FAILED,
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

/// What a result says, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Started,
    /// `opened`, `check_failed`, `refused` or `failed`.
    Built(RequestStatus),
    ReadyForReview,
    ReadyFailed,
    Merged,
    Closed,
}

#[derive(Debug, Clone)]
struct Report {
    outcome: Outcome,
    iteration: u32,
    reason: Option<String>,
    branch: Option<String>,
    pull_request_url: Option<String>,
    canary_id: Option<String>,
    run_url: Option<String>,
    ci: Option<CiStart>,
}

fn validate(cfg: &CallbackConfig, id: &str, body: ResultBody) -> ApiResult<Report> {
    if body.request_id.as_deref() != Some(id) {
        return Err(invalid("the result is for another request"));
    }
    let check = body.check.as_deref();
    let outcome = match (body.outcome.as_str(), check) {
        ("opened", None | Some("passed" | "not_run")) => Outcome::Built(RequestStatus::Opened),
        ("opened", Some("failed")) | ("check_failed", None | Some("failed")) => {
            Outcome::Built(RequestStatus::CheckFailed)
        }
        ("refused", None | Some("not_run")) => Outcome::Built(RequestStatus::Refused),
        ("failed", None | Some("not_run")) => Outcome::Built(RequestStatus::Failed),
        ("started", None | Some("not_run")) => Outcome::Started,
        ("ready_for_review", None | Some("not_run")) => Outcome::ReadyForReview,
        ("ready_failed", None | Some("not_run")) => Outcome::ReadyFailed,
        ("merged", None | Some("not_run")) => Outcome::Merged,
        ("closed", None | Some("not_run")) => Outcome::Closed,
        _ => return Err(invalid("the outcome is not one of the known results")),
    };
    let iteration = body.iteration.unwrap_or(1);
    if !(1..=super::MAX_ITERATION).contains(&iteration) {
        return Err(invalid("the iteration is out of range"));
    }
    let pr_made = matches!(
        outcome,
        Outcome::Built(RequestStatus::Opened | RequestStatus::CheckFailed)
    );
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
    if outcome == Outcome::ReadyForReview && pull_request_url.is_none() {
        return Err(invalid("a review result needs its pull request link"));
    }
    let reason_allowed = matches!(
        outcome,
        Outcome::Built(RequestStatus::Refused | RequestStatus::Failed) | Outcome::ReadyFailed
    );
    let reason = match body.reason {
        None if outcome == Outcome::ReadyFailed => Some(super::READY_FAILED.to_owned()),
        None => None,
        Some(code) if reason_allowed => {
            let text =
                reason_text(&code).ok_or_else(|| invalid("the reason is not a known one"))?;
            if (outcome == Outcome::ReadyFailed) != (code == "ready_failed") {
                return Err(invalid("the reason is not a known one"));
            }
            Some(text.to_owned())
        }
        Some(_) => return Err(invalid("this result has no reason")),
    };
    let canary_id = match body.canary_id {
        None => None,
        Some(c) if pr_made && valid_canary_id(&c) => Some(c),
        Some(_) => return Err(invalid("the canary id is not valid here")),
    };
    let run_url = match body.run_url {
        None => None,
        Some(url) => Some(
            cfg.run_url(&url)
                .ok_or_else(|| invalid("the run link is not on the configured repository"))?,
        ),
    };
    let ci = match body.ci.as_deref() {
        None => None,
        Some(v) => Some(CiStart::parse(v).ok_or_else(|| invalid("ci is not a known value"))?),
    };
    Ok(Report {
        outcome,
        iteration,
        reason,
        branch,
        pull_request_url,
        canary_id,
        run_url,
        ci,
    })
}

fn already_reported() -> RequestsError {
    RequestsError::Conflict {
        code: "already_reported",
        message: "the change request already has a different result",
    }
}

/// C10's table: what `report` does to `row`. `Ok(None)`: an identical replay, nothing written.
fn apply(
    row: &mut ChangeRequest,
    report: &Report,
    now: chrono::DateTime<chrono::Utc>,
    engineers: &[Notify],
) -> Result<Option<Effects>, RequestsError> {
    use RequestStatus as S;
    let mut fx = Effects::default();
    let set_run = |row: &mut ChangeRequest| {
        if report.run_url.is_some() {
            row.run_url.clone_from(&report.run_url);
        }
        if report.ci.is_some() {
            row.ci = report.ci;
        }
    };
    match &report.outcome {
        Outcome::Merged => {
            if row.status == S::Merged {
                return Ok(None);
            }
            if !matches!(
                row.status,
                S::Opened | S::CheckFailed | S::InReview | S::Cancelled
            ) {
                return Err(already_reported());
            }
            row.status = S::Merged;
            row.handoff = false;
            if report.pull_request_url.is_some() {
                row.pull_request_url.clone_from(&report.pull_request_url);
            }
            fx.events.push((EventKind::Shipped, None));
            fx.notify = flow::to_requester(row, NotificationKind::Shipped);
            fx.drop_files = true;
        }
        Outcome::Closed => {
            if row.status == S::Closed {
                return Ok(None);
            }
            if row.status == S::Merged {
                return Err(already_reported());
            }
            row.status = S::Closed;
            row.handoff = false;
            row.dispatched_at = None;
            fx.events.push((EventKind::NotShipped, None));
            fx.notify = flow::to_requester(row, NotificationKind::NotShipped);
            fx.drop_files = true;
        }
        Outcome::Started => {
            if row.status == S::Dispatched {
                if report.run_url.is_none() || row.run_url == report.run_url {
                    return Ok(None);
                }
                set_run(row);
            } else if row.status != S::Cancelled
                && row.run_url.is_some()
                && row.run_url == report.run_url
            {
                return Ok(None);
            } else {
                return Err(already_reported());
            }
        }
        Outcome::Built(status) => {
            let status = *status;
            let same = row.status == status
                && row.branch == report.branch
                && row.pull_request_url == report.pull_request_url
                && row.reason == report.reason;
            if matches!(row.status, S::Queued | S::Dispatched) {
                row.status = status;
                row.reason.clone_from(&report.reason);
                row.branch = report.branch.clone().or(row.branch.take());
                if report.pull_request_url.is_some() {
                    row.pull_request_url.clone_from(&report.pull_request_url);
                }
                row.canary_id.clone_from(&report.canary_id);
                row.dispatched_at = None;
                set_run(row);
                let (event, notify) = match status {
                    S::Opened => (EventKind::Built, NotificationKind::ReadyToTry),
                    S::CheckFailed => (EventKind::BuiltWithProblems, NotificationKind::ReadyToTry),
                    S::Refused => (EventKind::NotBuilt, NotificationKind::NeedsYou),
                    _ => (EventKind::Failed, NotificationKind::NeedsYou),
                };
                fx.events.push((event, None));
                if report.canary_id.is_some() {
                    fx.events.push((EventKind::PreviewReady, None));
                }
                fx.notify = flow::to_requester(row, notify);
            } else if same && row.canary_id == report.canary_id {
                return Ok(None);
            } else if same
                && matches!(status, S::Opened | S::CheckFailed)
                && row.canary_id.is_none()
                && report.canary_id.is_some()
            {
                // 0100's late canary.
                row.canary_id.clone_from(&report.canary_id);
                set_run(row);
                fx.events.push((EventKind::PreviewReady, None));
            } else {
                return Err(already_reported());
            }
        }
        Outcome::ReadyForReview => {
            if row.status == S::InReview {
                return Ok(None);
            }
            if !(matches!(row.status, S::Opened | S::CheckFailed) && row.handoff) {
                return Err(already_reported());
            }
            row.status = S::InReview;
            row.handoff = false;
            row.pull_request_url.clone_from(&report.pull_request_url);
            fx.events.push((EventKind::ReadyForReview, None));
            fx.notify = engineers.to_vec();
        }
        Outcome::ReadyFailed => {
            if matches!(row.status, S::Opened | S::CheckFailed) && row.handoff {
                row.handoff = false;
                row.reason.clone_from(&report.reason);
                fx.notify = flow::to_requester(row, NotificationKind::NeedsYou);
            } else if matches!(row.status, S::Opened | S::CheckFailed)
                && row.reason == report.reason
            {
                return Ok(None);
            } else {
                return Err(already_reported());
            }
        }
    }
    row.updated_at = now;
    Ok(Some(fx))
}

/// Reads and checks a signed body: no secret configured is a 404 like any unknown path; then
/// the body is read (bounded), then the signature is checked over `signed_prefix` and the body.
pub(super) async fn signed_body(
    dev: &super::DevSettings,
    headers: &HeaderMap,
    body: Body,
    max: usize,
    path: Option<&str>,
) -> ApiResult<axum::body::Bytes> {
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
    if declared.is_some_and(|n| n > max) {
        return Err(too_large());
    }
    let bytes = axum::body::to_bytes(body, max)
        .await
        .map_err(|_| too_large())?;
    let now = dev.clock.now();
    let signed = headers
        .get(SIGNATURE_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| match path {
            None => cfg.verify(h, &bytes, now.timestamp()),
            Some(p) => cfg.verify_upload(h, p, &bytes, now.timestamp()),
        });
    if !signed {
        return Err(bad_signature());
    }
    Ok(bytes)
}

/// `POST /v1/dev/requests/{id}/result` (R21).
pub(super) async fn result(
    State(state): State<ApiState>,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let bytes = signed_body(dev, &headers, body, MAX_BODY, None).await?;
    let Some(cfg) = dev.callback.as_ref() else {
        return Err(ApiError::not_found());
    };
    let now = dev.clock.now();
    if !valid_request_id(&id) {
        return Err(ApiError::not_found());
    }
    let body: ResultBody = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::bad_request("the body is not a valid result"))?;
    let report = validate(cfg, &id, body)?;
    // A result that names a bundle must name one stored by R22 (0222 rule 5).
    if let Some(canary) = &report.canary_id {
        let stored = match dev.canary_dir.as_ref() {
            Some(dir) => dir.bundle(canary).await.is_some(),
            None => false,
        };
        if !stored {
            return Err(invalid("the canary id names no stored bundle"));
        }
    }
    let row = dev
        .requests
        .get(&id)
        .await
        .map_err(|e| store_error(e, now))?;
    let engineers = if report.outcome == Outcome::ReadyForReview {
        flow::to_engineers(dev, &row, NotificationKind::ReadyForReview)
            .await
            .map_err(|e| store_error(e, now))?
    } else {
        Vec::new()
    };
    let mut stale = false;
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        // Merged and closed come from a workflow that cannot know the try (0222 rule 15).
        if !matches!(report.outcome, Outcome::Merged | Outcome::Closed) {
            if report.iteration < row.iteration {
                stale = true;
                return Ok(None);
            }
            if report.iteration > row.iteration {
                return Err(already_reported());
            }
        }
        apply(row, &report, now, &engineers)
    };
    let updated = dev
        .requests
        .update(&id, None, now, &mut go)
        .await
        .map_err(|e| store_error(e, now))?;
    for canary in &updated.dropped_canaries {
        super::upload::remove_bundle(dev, canary).await;
    }
    let row = updated.row;
    if updated.written {
        let event = match row.status {
            RequestStatus::Opened => "dev_request.opened",
            RequestStatus::CheckFailed => "dev_request.check_failed",
            RequestStatus::Refused => "dev_request.refused",
            RequestStatus::Dispatched => "dev_request.started",
            RequestStatus::InReview => "dev_request.in_review",
            RequestStatus::Merged => "dev_request.merged",
            RequestStatus::Closed => "dev_request.closed",
            _ => "dev_request.failed",
        };
        let detail = json!({
            "request_id": id,
            "status": row.status,
            "iteration": report.iteration,
            "reason": report.reason,
            "branch": report.branch,
            "pull_request_url": report.pull_request_url,
            "canary_id": report.canary_id,
            "source": "ci",
        });
        let rt = state.runtime.tenant(row.tenant).await.map_err(|e| {
            tracing::error!(error = %e, "dev result: tenant unavailable");
            ApiError::internal()
        })?;
        super::ledger_system(&rt, event, detail).await?;
        flow::mail(dev, &row, &updated.notified).await;
    }
    flow::pump(&state, dev).await;
    let mut out = json!({ "id": row.id, "status": row.status, "changed": updated.written });
    if stale && let Some(map) = out.as_object_mut() {
        map.insert("stale".to_owned(), json!(true));
    }
    Ok(Json(out))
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
    fn the_signature_vectors_match_the_scripts() {
        let c = cfg();
        let json = c.mac(1_000, b"{}").unwrap().finalize().into_bytes();
        assert_eq!(
            hex(&json),
            "df498cd3cfb8f137d6e03a7e90921a383f1ec6690804841eaf3400d551fb75e9"
        );
        let path = "/v1/dev/requests/cr_AAAAAAAAAAAAAAAAAAAAAA/iterations/1/screenshots/after";
        let png = b"\x89PNG\r\n\x1a\n";
        let upload = c
            .upload_mac(1_000, path, png)
            .unwrap()
            .finalize()
            .into_bytes();
        assert_eq!(
            hex(&upload),
            "2801ae5b0ed7b7d40529da16fcb66f5166f31d9a48a4a1cb932127a05f51c839"
        );
        let header = format!("t=1000,v1={}", hex(&upload));
        assert!(c.verify_upload(&header, path, png, 1_000));
        assert!(!c.verify_upload(&header, "/v1/dev/requests/x", png, 1_000));
        assert!(!c.verify(&header, png, 1_000));
    }

    #[test]
    fn only_runs_of_the_configured_repository_pass() {
        let c = cfg();
        assert_eq!(
            c.run_url("https://github.com/Acme/App/actions/runs/42")
                .unwrap(),
            "https://github.com/acme/app/actions/runs/42"
        );
        for bad in [
            "https://github.com/acme/other/actions/runs/42",
            "https://github.com/acme/app/actions/runs/42/attempts/1",
            "https://github.com/acme/app/actions/runs/042",
            "https://github.com/acme/app/pull/42",
            "http://github.com/acme/app/actions/runs/42",
        ] {
            assert!(c.run_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn reasons_are_plain_sentences() {
        for code in [
            "invalid_request",
            "not_configured",
            "agent_failed",
            "no_changes",
            "patch_refused",
            "outside_lane",
            "patch_does_not_apply",
            "push_failed",
            "pull_request_failed",
            "branch_changed",
            "ready_failed",
        ] {
            let text = reason_text(code).unwrap();
            assert!(text.ends_with('.'), "{code}");
            assert!(text.chars().next().unwrap().is_uppercase(), "{code}");
            assert!(!text.contains('_') && !text.contains("http"), "{code}");
        }
        assert!(reason_text("other").is_none());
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
