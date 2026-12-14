//! Sign-in by emailed link (spec 0208, ADR 0022).
//!
//! - `POST /auth/magic/start {email}`: always 202 with one fixed body, for any well-formed
//!   address, known or not. A known, active member gets a one-time token and a mail (sent from a
//!   background task); everyone else gets nothing. It never answers sooner than a floor, so the
//!   time says nothing either.
//! - `GET /auth/magic/verify?token=`: signs nobody in (mail scanners follow links). It only
//!   redirects into the app at `/?magic=<token>`, where a button calls finish.
//! - `POST /auth/magic/finish {token}`: spends the token (once, atomically), checks the person
//!   is still allowed in, and opens the same cookie session as OpenID Connect.
//!
//! A token, its hash, the link and the address are never logged and never in an error.

use std::time::Duration as StdDuration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Duration;
use ko_auth::{
    Directory, EMAIL_LINK_TTL, MAX_LIVE_TOKENS, MagicToken, SessionId, normalize_email,
    sign_in_mail,
};
use ko_kernel::{PersonId, TenantId};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::ApiState;
use crate::auth::{ApiJson, Identity, check_standing};
use crate::error::ApiError;
use crate::signin::{
    ClientAddr, SESSION_COOKIE, SignIn, erased_at_sign_in, no_store, not_configured, redirect,
};

/// The least time `start` takes (see [`SignIn::with_start_floor`]).
pub const START_FLOOR: StdDuration = StdDuration::from_millis(250);
/// Starts per client address per minute.
const START_PER_ADDRESS: u32 = 10;
/// Starts per email per window: the sixth in a quarter of an hour sends nothing.
const START_PER_EMAIL: u32 = 5;
const START_EMAIL_WINDOW: Duration = Duration::minutes(15);
/// Mails being sent at once; past this a new one is dropped (the token expires unused).
const MAX_MAIL_IN_FLIGHT: usize = 64;
const MAX_EMAIL_CHARS: usize = 254;

/// The same text for every address.
fn accepted() -> Response {
    no_store(
        (
            StatusCode::ACCEPTED,
            Json(json!({ "status": "check_your_email" })),
        )
            .into_response(),
    )
}

fn gone() -> ApiError {
    ApiError::new(
        StatusCode::GONE,
        "link_invalid",
        "this sign-in link has expired or was already used; ask for a new one",
    )
}

/// An address with one `@`, something each side, no whitespace or control characters.
pub(crate) fn plausible_email(email: &str) -> bool {
    email.len() <= MAX_EMAIL_CHARS
        && !email.chars().any(|c| c.is_control() || c.is_whitespace())
        && email
            .split_once('@')
            .is_some_and(|(l, d)| !l.is_empty() && d.contains('.') && !d.contains('@'))
}

/// The link for `token`: absolute when the app's or the public URL is configured, a path otherwise.
pub(crate) fn link_for(si: &SignIn, token: &MagicToken) -> String {
    format!(
        "{}/auth/magic/verify?token={}",
        si.link_origin().unwrap_or_default(),
        token.expose()
    )
}

/// A one-time link for `person`: `None` when they already have the most live ones.
pub(crate) async fn issue_link(
    si: &SignIn,
    tenant: TenantId,
    person: PersonId,
    ttl: Duration,
) -> Result<Option<MagicToken>, ApiError> {
    si.magic
        .issue(tenant, person, si.now(), ttl, MAX_LIVE_TOKENS)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "could not issue a sign-in link");
            ApiError::internal()
        })
}

/// Sends the sign-in mail in the background. Never blocks the caller on the provider.
pub(crate) async fn send_in_background(si: &SignIn, to: &str, token: &MagicToken, ttl: Duration) {
    if si.public_origin().is_none() {
        tracing::error!("a sign-in mail needs KO_PUBLIC_URL; none was sent");
        return;
    }
    send_mail_in_background(si, sign_in_mail(to, &link_for(si, token), ttl)).await;
}

/// Hands `mail` to the mail provider from a background task (nothing when no mail provider is
/// configured). Failures are logged without the address.
pub(crate) async fn send_mail_in_background(si: &SignIn, mail: ko_auth::Mail) {
    let Some(mailer) = si.mailer.clone() else {
        return;
    };
    let mut tasks = si.mail_tasks.lock().await;
    // Forget what finished; refuse to pile up.
    while tasks.try_join_next().is_some() {}
    if tasks.len() >= MAX_MAIL_IN_FLIGHT {
        tracing::warn!("too many sign-in mails in flight; one was dropped");
        return;
    }
    tasks.spawn(async move {
        if let Err(e) = mailer.send(mail).await {
            tracing::warn!(reason = %e, "a sign-in mail was not sent");
        }
    });
}

impl SignIn {
    /// Waits until the mails handed to the provider so far have been sent (or failed). For tests
    /// and for a clean shutdown.
    pub async fn flush_mail(&self) {
        let mut tasks = self.mail_tasks.lock().await;
        while tasks.join_next().await.is_some() {}
    }
}

fn hash_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Deserialize)]
pub struct StartBody {
    email: String,
}

/// `POST /auth/magic/start`
pub async fn start(
    State(state): State<ApiState>,
    ClientAddr(addr): ClientAddr,
    ApiJson(body): ApiJson<StartBody>,
) -> Result<Response, ApiError> {
    let si = state.auth.sign_in().ok_or_else(not_configured)?;
    si.rate_limit(&addr)?;
    // Per client address; a limit on who is asking says nothing about whom they ask for.
    si.start_limiter
        .hit_in(&addr, si.now(), START_PER_ADDRESS, Duration::minutes(1))
        .map_err(|wait| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "too many sign-in requests; try again shortly",
            )
            .with_details(json!({ "retry_after_seconds": wait }))
        })?;
    let email = normalize_email(&body.email);
    if !plausible_email(&email) {
        return Err(ApiError::bad_request("that is not an email address"));
    }
    let began = tokio::time::Instant::now();
    if si.mailer.is_some() {
        // Known and unknown addresses do the same lookup, and the limit counts both.
        let within_limit = si
            .email_limiter
            .hit_in(
                &hash_hex(&email),
                si.now(),
                START_PER_EMAIL,
                START_EMAIL_WINDOW,
            )
            .is_ok();
        // The daily caps (spec 0217), kept in Postgres so an idle stop does not reset them. Over a
        // cap the answer is the same and nothing is sent.
        let within_caps = si.within_link_caps(&email, &addr).await;
        let within_limit = within_limit && within_caps;
        let found = si.directory().workspace_of(&email).await;
        match found {
            Ok(Some((tenant, user))) if within_limit && user.active => {
                send_link_to(&state, si, tenant, user.id, &email).await;
            }
            Ok(_) => {}
            Err(e) => tracing::error!(error = %e, "member lookup failed for a sign-in link"),
        }
    }
    let spent = began.elapsed();
    if spent < si.start_floor {
        tokio::time::sleep(si.start_floor - spent).await;
    }
    Ok(accepted())
}

/// Issues a token for a known active member and hands the mail to the background. Failures are
/// logged (without the address) and otherwise invisible: the caller answers the same either way.
async fn send_link_to(
    state: &ApiState,
    si: &SignIn,
    tenant: TenantId,
    person: PersonId,
    email: &str,
) {
    match erased_at_sign_in(state, tenant, person).await {
        Ok(false) => {}
        Ok(true) => return,
        Err(e) => {
            tracing::error!(error = %e.code, "could not check standing for a sign-in link");
            return;
        }
    }
    match issue_link(si, tenant, person, EMAIL_LINK_TTL).await {
        Ok(Some(token)) => send_in_background(si, email, &token, EMAIL_LINK_TTL).await,
        // Already five live links: nothing more is sent.
        Ok(None) => {}
        Err(e) => tracing::error!(error = %e.code, "could not issue a sign-in link"),
    }
}

#[derive(Deserialize)]
pub struct VerifyQuery {
    token: Option<String>,
}

/// `GET /auth/magic/verify?token=`: never signs in. Redirects to the app's landing page, which
/// asks the person to press "Sign in".
pub async fn verify(Query(q): Query<VerifyQuery>) -> Response {
    let target = match q.token.as_deref().and_then(MagicToken::parse) {
        Some(token) => format!("/?magic={}", token.expose()),
        None => "/?signin_error=link_invalid".to_owned(),
    };
    let mut r = redirect(&target, Vec::new());
    // The token is in the address the browser lands on: it must not travel in a Referer.
    r.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}

#[derive(Deserialize)]
pub struct FinishBody {
    token: String,
}

/// `POST /auth/magic/finish`
pub async fn finish(
    State(state): State<ApiState>,
    ClientAddr(addr): ClientAddr,
    parts: Parts,
    ApiJson(body): ApiJson<FinishBody>,
) -> Result<Response, ApiError> {
    let si = state.auth.sign_in().ok_or_else(not_configured)?;
    si.rate_limit(&addr)?;
    // The same cross-site defence as every cookie request: otherwise a hostile page could sign
    // a browser in as someone else.
    si.check_csrf(&parts)?;
    let Some(token) = MagicToken::parse(&body.token) else {
        si.audit_refusal(&state, None, "link_invalid").await;
        return Err(gone());
    };
    let grant = si.magic.redeem(&token, si.now()).await.map_err(|e| {
        tracing::error!(error = %e, "could not redeem a sign-in link");
        ApiError::internal()
    })?;
    let Some(grant) = grant else {
        si.audit_refusal(&state, None, "link_invalid").await;
        return Err(gone());
    };
    let who = Some((grant.tenant, Some(grant.person)));
    // Spent. From here the person must still be allowed in.
    let user = si
        .directory()
        .get_user(grant.tenant, grant.person)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "member lookup failed at sign-in");
            ApiError::internal()
        })?;
    let Some(user) = user else {
        si.audit_refusal(&state, who, "link_invalid").await;
        return Err(gone());
    };
    if !user.active {
        tracing::info!(tenant = %grant.tenant, "sign-in by link refused: deactivated");
        si.audit_refusal(&state, who, "deactivated").await;
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "deactivated",
            "your account in this workspace has been deactivated",
        ));
    }
    let rt = state.runtime.tenant(grant.tenant).await?;
    let identity = Identity {
        tenant: grant.tenant,
        person: grant.person,
    };
    if let Err(e) = check_standing(&rt, &identity, None).await {
        si.audit_refusal(&state, who, e.code).await;
        return Err(e);
    }
    let id: SessionId = si
        .sessions()
        .create(grant.tenant, grant.person)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "could not create a session");
            ApiError::internal()
        })?;
    tracing::info!(tenant = %grant.tenant, person = %grant.person, "signed in by link");
    si.audit_signin(&state, grant.tenant, grant.person, "link")
        .await;
    if let Err(e) = si
        .directory()
        .touch_sign_in(grant.tenant, grant.person, si.now())
        .await
    {
        tracing::warn!(error = %e, "could not record the sign-in time");
    }
    let mut r = Json(json!({ "redirect": "/" })).into_response();
    r.headers_mut().append(
        header::SET_COOKIE,
        si.cookie(
            SESSION_COOKIE,
            id.as_str(),
            "/",
            ko_auth::ABSOLUTE_LIFETIME.num_seconds(),
        ),
    );
    Ok(no_store(r))
}
