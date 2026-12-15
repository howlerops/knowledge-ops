//! Starting builds and telling people (specs 0220, 0222).
//!
//! [`pump`] is the only place builds start: it marks lost builds failed, then lets the store
//! choose the next waiting requests under one lock (never more than `KO_DEV_MAX_RUNNING` at
//! once, across processes) and dispatches each with the inputs of C10. It runs after a result
//! callback, a cancel, an approval or a change asked for, and once after start.
//!
//! [`mail`] sends the notifications a change wrote, best effort, after the store write.

use chrono::Duration;
use ko_auth::Mail;
use serde_json::json;

use super::dispatch::{DispatchAction, DispatchRequest};
use super::store::{
    ChangeRequest, Effects, EventKind, NotificationKind, Notify, RequestStatus, RequestsError,
};
use super::{DISPATCH_FAILED, DevSettings, ledger_system_quiet, shape};
use crate::ApiState;

/// The dispatch of a request's build (`build`, or `revise` on its branch) or of `ready`.
pub(super) fn dispatch_request(r: &ChangeRequest, action: DispatchAction) -> DispatchRequest {
    let plan = r
        .shape
        .as_ref()
        .and_then(|s| s.plan.as_ref())
        .map(shape::render_plan)
        .unwrap_or_default();
    let pointed = r
        .pointed
        .as_ref()
        .map(shape::render_pointed)
        .unwrap_or_default();
    let follow_up = match action {
        DispatchAction::Ready => String::new(),
        _ => r.follow_up.clone().unwrap_or_default(),
    };
    DispatchRequest {
        request_id: r.id.clone(),
        title: r.title.clone(),
        description: r.description.clone(),
        route: r.route.clone(),
        requested_by: r.person,
        action,
        lane: r.lane,
        iteration: r.iteration,
        plan,
        follow_up,
        pointed,
    }
}

/// `revise` when a change was asked for on a request that has a branch, else `build`.
pub(super) fn build_action(r: &ChangeRequest) -> DispatchAction {
    if r.follow_up.is_some() && r.branch.is_some() {
        DispatchAction::Revise
    } else {
        DispatchAction::Build
    }
}

/// The notification to the requester, if their address is known.
pub(super) fn to_requester(r: &ChangeRequest, kind: NotificationKind) -> Vec<Notify> {
    if r.requester_email.is_empty() {
        return Vec::new();
    }
    vec![Notify {
        kind,
        tenant_slug: r.requester_slug.clone(),
        email: r.requester_email.clone(),
    }]
}

/// Every engineer (server settings and the in-app list) but the requester.
pub(super) async fn to_engineers(
    dev: &DevSettings,
    r: &ChangeRequest,
    kind: NotificationKind,
) -> Result<Vec<Notify>, RequestsError> {
    let mut out: Vec<Notify> = Vec::new();
    let mut add = |slug: &str, email: &str| {
        let requester = slug == r.requester_slug && email == r.requester_email;
        if !requester
            && !out
                .iter()
                .any(|n| n.tenant_slug == slug && n.email == email)
        {
            out.push(Notify {
                kind,
                tenant_slug: slug.to_owned(),
                email: email.to_owned(),
            });
        }
    };
    for (slug, email) in dev.access.entries() {
        add(slug, email);
    }
    for row in dev.requests.access_list().await? {
        if row.role == "engineer" {
            add(&row.tenant_slug, &row.email);
        }
    }
    Ok(out)
}

/// Looks at waiting builds: lost ones become failed, then waiting ones start while there is a
/// slot. Errors are logged; the requests stay as they are and the next pump tries again.
pub(super) async fn pump(state: &ApiState, dev: &DevSettings) {
    let max = if dev.dispatcher.configured() {
        dev.limits.max_running
    } else {
        // Nothing can build: only lost builds are looked at.
        0
    };
    // A failed dispatch frees its slot: look again, a bounded number of times.
    for _ in 0..8 {
        let now = dev.clock.now();
        let stale_before = now - Duration::minutes(dev.limits.stale_minutes);
        let claimed = match dev.requests.claim(max, stale_before, now).await {
            Ok(c) => c,
            Err(_) => {
                tracing::error!("waiting dev requests could not be looked at");
                return;
            }
        };
        for r in &claimed.lost {
            ledger_system_quiet(
                state,
                r.tenant,
                "dev_request.failed",
                json!({ "request_id": r.id, "status": r.status, "code": "lost" }),
            )
            .await;
            mail(dev, r, &to_requester(r, NotificationKind::NeedsYou)).await;
        }
        let mut freed = false;
        for r in &claimed.started {
            if !start(state, dev, r).await {
                freed = true;
            }
        }
        if !freed {
            return;
        }
    }
}

/// Dispatches one claimed request. False when the dispatch failed (the request is then
/// `failed` with C3's text, its build given back and the requester told).
async fn start(state: &ApiState, dev: &DevSettings, r: &ChangeRequest) -> bool {
    let request = dispatch_request(r, build_action(r));
    let http_status = match dev.dispatcher.dispatch(&request).await {
        Ok(()) => {
            ledger_system_quiet(
                state,
                r.tenant,
                "dev_request.dispatched",
                json!({
                    "request_id": r.id,
                    "status": RequestStatus::Dispatched,
                    "action": request.action.as_str(),
                    "iteration": r.iteration,
                }),
            )
            .await;
            return true;
        }
        Err(super::DispatchError::Refused(code)) => Some(code),
        Err(_) => None,
    };
    let iteration = r.iteration;
    let now = dev.clock.now();
    let mut change = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        // A request cancelled meanwhile, or reported on, stays as it is.
        if row.status != RequestStatus::Dispatched || row.iteration != iteration {
            return Ok(None);
        }
        row.status = RequestStatus::Failed;
        row.reason = Some(DISPATCH_FAILED.to_owned());
        row.dispatched_at = None;
        row.updated_at = now;
        Ok(Some(Effects {
            events: vec![(EventKind::Failed, None)],
            notify: to_requester(row, NotificationKind::NeedsYou),
            give_back_run: true,
            ..Effects::default()
        }))
    };
    match dev.requests.update(&r.id, None, now, &mut change).await {
        Ok(u) if u.written => {
            ledger_system_quiet(
                state,
                r.tenant,
                "dev_request.failed",
                json!({
                    "request_id": r.id,
                    "status": RequestStatus::Failed,
                    "code": "dispatch_failed",
                    "http_status": http_status,
                }),
            )
            .await;
            mail(dev, &u.row, &u.notified).await;
        }
        Ok(_) => {}
        Err(_) => tracing::error!("a failed dev dispatch could not be recorded"),
    }
    false
}

/// The title as mail shows it: at most 120 characters, no control characters.
fn mail_title(title: &str) -> String {
    title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(120)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The fixed words of a notification mail (0222 rule 9): subject and text. Only the title, the
/// app's address and, for review, the pull request link go in.
pub(super) fn mail_words(
    kind: NotificationKind,
    title: &str,
    public_url: &str,
    pull_request_url: Option<&str>,
) -> (String, String) {
    let t = mail_title(title);
    match kind {
        NotificationKind::ReadyToTry => (
            "Your change is ready to try".to_owned(),
            format!(
                "Your change request \"{t}\" is ready. Open the app, choose Dev panel, and try it.\n\n{public_url}"
            ),
        ),
        NotificationKind::NeedsYou => (
            "Your change request needs you".to_owned(),
            format!(
                "Something stopped your change request \"{t}\". Open the app and choose Dev panel to see what happened.\n\n{public_url}"
            ),
        ),
        NotificationKind::Shipped => (
            "Your change has shipped".to_owned(),
            format!("Your change request \"{t}\" is now in the app for everyone.\n\n{public_url}"),
        ),
        NotificationKind::NotShipped => (
            "Your change request was closed".to_owned(),
            format!(
                "Your change request \"{t}\" was closed without shipping. Open the app and choose Dev panel to see it.\n\n{public_url}"
            ),
        ),
        NotificationKind::ReadyForReview => (
            "A change request is ready for review".to_owned(),
            format!(
                "A change request, \"{t}\", is ready for review.\n\n{}\n\n{public_url}",
                pull_request_url.unwrap_or("")
            ),
        ),
    }
}

/// Mails what a change notified, best effort: a failure is logged without the address and
/// never fails the caller.
pub(super) async fn mail(dev: &DevSettings, r: &ChangeRequest, notified: &[Notify]) {
    let (Some(mailer), Some(public_url)) = (dev.mailer.as_ref(), dev.public_url.as_deref()) else {
        return;
    };
    for n in notified {
        let (subject, text) =
            mail_words(n.kind, &r.title, public_url, r.pull_request_url.as_deref());
        let html = text
            .split("\n\n")
            .map(|p| format!("<p>{}</p>", escape_html(p)))
            .collect::<String>();
        let sent = mailer
            .send(Mail {
                to: n.email.clone(),
                subject,
                text,
                html,
            })
            .await;
        if sent.is_err() {
            tracing::warn!(kind = n.kind.as_str(), "a dev notification mail failed");
        }
    }
}
