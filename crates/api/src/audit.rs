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

/// Writes the audit entry of an action by the caller: one commit on `main`, with the actor
/// recorded as the caller. `detail` holds ids and counts only.
pub(crate) async fn record(auth: &Authed, action: &str, detail: Value) -> ApiResult<()> {
    let internal = |what: &str, e: &dyn std::fmt::Display| {
        tracing::error!(error = %e, "{what}");
        ApiError::internal()
    };
    let sys = auth.rt.system_ctx();
    let actor = Actor::Person(auth.identity.person);
    let label = Label::new("internal").map_err(|e| internal("audit label", &e))?;
    let mut props = std::collections::BTreeMap::new();
    props.insert("action".to_owned(), json!(action));
    props.insert("by".to_owned(), json!(auth.identity.person));
    props.insert("detail".to_owned(), detail);
    let message = format!("audit: {action}");
    for _ in 0..5 {
        let mut tx = auth
            .rt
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
        match tx
            .commit_at(Cause::Human, &message, Vec::new(), Utc::now())
            .await
        {
            Err(GraphError::Store(StoreError::HeadMoved { .. })) => continue,
            other => {
                other?;
                return Ok(());
            }
        }
    }
    Err(internal("audit commit", &"head kept moving"))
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
                    "message": commit.meta.message,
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
