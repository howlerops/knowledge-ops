//! The audit ledger: a record of every administrative action, and the admin export of it.
//!
//! Every action of spec 0048 leaves a commit on `main`. Actions that already write to the graph
//! (erasure, a role change, an interview reply) are their own entry. Actions that would
//! otherwise leave nothing (a reindex, an export, a mapping change, an erasure that found the
//! source already erased) write an `AuditEntry` node: who, what, and ids only, never content.

use std::collections::BTreeSet;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ko_graph::GraphError;
use ko_kernel::{Actor, BranchName, Cause, CommitId, Label, LabelSet, Node, NodeId, TypeName};
use ko_store::{Ref, StoreError};
use ko_worker::TenantRuntime;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{ApiQuery, Authed};
use crate::error::ApiError;
use crate::skills::require_admin;

type ApiResult<T> = Result<T, ApiError>;

/// The graph node type of an audit entry.
pub(crate) const AUDIT_TYPE: &str = "AuditEntry";

const DEFAULT_PAGE: usize = 100;
const MAX_PAGE: usize = 1000;
/// Commits examined by one export request, so a narrow time window cannot scan forever.
const MAX_EXAMINED: usize = 20_000;
/// Header carrying the cursor of the next page, absent on the last one.
pub const NEXT_CURSOR_HEADER: &str = "x-next-cursor";

/// How many times a ledger commit is tried against the moving head (the bound of
/// `ko_worker::JobRetry::head_moved_retries`). Each loss means another commit landed, so the
/// system progressed; a writer that loses this many times in a row is not just unlucky.
pub(crate) const LEDGER_TRIES: usize = 100;

/// Runs `attempt` (which begins a transaction on the current head, puts its node and commits)
/// again whenever it only lost the race for the head of `main`, up to [`LEDGER_TRIES`] times.
/// This is the one place a ledger write retries (audit, SCIM, model settings, CI results).
///
/// The write a ledger entry describes is already stored when this runs, so the bound being hit
/// is not an internal error: the answer says the change was stored and only its entry was not
/// written (`503 ledger_busy`). Any other error is returned as it is.
pub(crate) async fn commit_retrying<F, Fut>(what: &str, mut attempt: F) -> ApiResult<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), GraphError>>,
{
    for _ in 0..LEDGER_TRIES {
        match attempt().await {
            Err(GraphError::Store(StoreError::HeadMoved { .. })) => continue,
            other => return Ok(other?),
        }
    }
    tracing::error!(
        what,
        tries = LEDGER_TRIES,
        "ledger commit kept losing the head race"
    );
    Err(ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "ledger_busy",
        "the change was stored, but its entry in the audit ledger could not be written because \
         the branch kept changing; try the request again to record it",
    ))
}

/// Writes the audit entry of an action by the caller: one commit on `main`, with the actor
/// recorded as the caller. `detail` holds ids and counts only.
pub(crate) async fn record(auth: &Authed, action: &str, detail: Value) -> ApiResult<()> {
    record_by(
        &auth.rt,
        Actor::Person(auth.identity.person),
        action,
        None,
        detail,
    )
    .await
}

/// [`record`] with a short note in the ledger line (`audit: <action> (<note>)`), because the
/// export shows the message and not the detail. The note holds ids and codes only.
pub(crate) async fn record_noted(
    auth: &Authed,
    action: &str,
    note: &str,
    detail: Value,
) -> ApiResult<()> {
    record_by(
        &auth.rt,
        Actor::Person(auth.identity.person),
        action,
        Some(note),
        detail,
    )
    .await
}

/// Writes an audit entry in `rt`'s tenant with `actor` as who acted: the sign-in entries of
/// spec 0217, which happen before anyone is authenticated. `detail` and `note` hold ids, counts
/// and codes only, never an address or a token.
pub(crate) async fn record_by(
    rt: &TenantRuntime,
    actor: Actor,
    action: &str,
    note: Option<&str>,
    detail: Value,
) -> ApiResult<()> {
    let internal = |what: &str, e: &dyn std::fmt::Display| {
        tracing::error!(error = %e, "{what}");
        ApiError::internal()
    };
    let sys = rt.system_ctx();
    let label = Label::new("internal").map_err(|e| internal("audit label", &e))?;
    let mut props = std::collections::BTreeMap::new();
    props.insert("action".to_owned(), json!(action));
    if let Actor::Person(person) = &actor {
        props.insert("by".to_owned(), json!(person));
    }
    props.insert("detail".to_owned(), detail);
    let message = match note {
        Some(n) => format!("audit: {action} ({n})"),
        None => format!("audit: {action}"),
    };
    let cause = match actor {
        Actor::System => Cause::System {
            job: "sign-in".to_owned(),
        },
        _ => Cause::Human,
    };
    commit_retrying("audit", || async {
        let mut tx = rt
            .graph
            .tx_on_behalf(&sys, &BranchName::main(), actor.clone())
            .await?;
        tx.put_node(Node {
            id: NodeId::new(),
            ty: TypeName::new(AUDIT_TYPE),
            props: props.clone(),
            labels: LabelSet::from_labels([label.clone()]),
            scopes: BTreeSet::new(),
        })?;
        tx.commit_at(cause.clone(), &message, Vec::new(), Utc::now())
            .await?;
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
pub struct AuditParams {
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

fn instant(raw: &Option<String>, what: &str) -> ApiResult<Option<DateTime<Utc>>> {
    match raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => DateTime::parse_from_rfc3339(s)
            .map(|d| Some(d.with_timezone(&Utc)))
            .map_err(|_| ApiError::bad_request(format!("{what} is not an RFC 3339 timestamp"))),
    }
}

/// `GET /v1/audit?since=&until=&cursor=&limit=`: the ledger of `main`, newest first, as JSON
/// lines (`application/x-ndjson`), one commit per line. `since` is inclusive, `until`
/// exclusive. A page that is not the last carries `X-Next-Cursor`; pass it back as `cursor`.
/// Commit times are taken to be non-decreasing along the ledger, which is how the server writes
/// them. Admin only. Each export is itself an audit entry.
pub async fn export(auth: Authed, ApiQuery(p): ApiQuery<AuditParams>) -> ApiResult<Response> {
    require_admin(&auth).await?;
    let since = instant(&p.since, "since")?;
    let until = instant(&p.until, "until")?;
    let limit = p.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let sys = auth.rt.system_ctx();
    let store = auth.rt.graph.system_store(&sys)?;

    let (mut at, mut skip_first) = match p.cursor.as_deref().map(str::trim) {
        None | Some("") => (Ref::main(), false),
        Some(c) => {
            if c.len() > 128 || c.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
                return Err(ApiError::bad_request("the cursor is not valid"));
            }
            (Ref::Commit(CommitId::new(c)), true)
        }
    };

    let mut out: Vec<Value> = Vec::new();
    let mut last_returned: Option<CommitId> = None;
    let mut next: Option<String> = None;
    let mut examined = 0usize;
    'scan: loop {
        let batch = store.log(&sys, &at, 200).await.map_err(|e| match e {
            StoreError::CommitNotFound(_) | StoreError::BranchNotFound(_) => {
                ApiError::bad_request("the cursor is not valid")
            }
            other => other.into(),
        })?;
        if batch.is_empty() {
            break;
        }
        let full = batch.len() == 200;
        let mut tail: Option<CommitId> = None;
        for (i, commit) in batch.iter().enumerate() {
            if skip_first && i == 0 {
                continue;
            }
            tail = Some(commit.id.clone());
            examined += 1;
            let when = commit.meta.at;
            if since.is_some_and(|s| when < s) {
                break 'scan;
            }
            if until.is_none_or(|u| when < u) {
                if out.len() == limit {
                    // One more match exists: the page is not the last.
                    next = last_returned.as_ref().map(|c| c.as_str().to_owned());
                    break 'scan;
                }
                out.push(json!({
                    "id": commit.id.as_str(),
                    "at": commit.meta.at,
                    "actor": commit.meta.actor,
                    "cause": commit.meta.cause,
                    "message": ko_graph::ledger_message(&commit.meta.message),
                }));
                last_returned = Some(commit.id.clone());
            }
            if examined >= MAX_EXAMINED {
                // Give the caller a cursor to carry on from where the scan stopped.
                next = Some(commit.id.as_str().to_owned());
                break 'scan;
            }
        }
        if !full {
            break;
        }
        match tail {
            Some(t) => {
                at = Ref::Commit(t);
                skip_first = true;
            }
            None => break,
        }
    }

    record(
        &auth,
        "audit_export",
        json!({ "returned": out.len(), "paged": p.cursor.is_some() }),
    )
    .await?;

    let mut body = String::new();
    for line in &out {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // A browser asked to open the address saves it as a file instead of showing it.
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"audit.ndjson\""),
    );
    if let Some(c) = next
        && let Ok(v) = HeaderValue::from_str(&c)
    {
        headers.insert(NEXT_CURSOR_HEADER, v);
    }
    Ok(response)
}
