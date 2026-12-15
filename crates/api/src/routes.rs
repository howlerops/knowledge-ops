//! The `/v1` JSON API. Every handler authenticates, builds the caller's context and
//! delegates to `ko-worker`'s runtime.

use std::collections::BTreeSet;
use std::convert::Infallible;

use async_trait::async_trait;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use chrono::{DateTime, Utc};
use futures::Stream;
use ko_answer::{Step, StepSink};
use ko_graph::View;
use ko_kernel::{
    BranchName, ClaimId, ConflictId, EdgeId, InterviewId, InterviewMode, Node, NodeId, Person,
    ScopeId, ScopeKind,
};
use ko_policy::{Action, Resource, ScopeResolver};
use ko_store::{Choice, Item, ItemValue, MergeOutcome, MergeResolution, Ref};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::ApiError;
use crate::quota::{self, Use};
use crate::views::{self, node_json, parse_id};
use crate::{ApiExtras, ApiState};

type ApiResult<T> = Result<T, ApiError>;

const MAX_TEXT_BYTES: usize = 64 * 1024;
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;
/// How often a merge into `main` is tried when other writers keep moving the head (spec 0093).
const MERGE_TRIES: usize = 10;

/// The only way this crate builds a `ko_worker::Worker` for the running server (spec 0179).
///
/// It has the pass clock (spec 0170), so a pack refresh that falls due while a long pass runs
/// is leased next, not after the pass: the drains a request starts need it as much as the
/// background ones. `tests/request_drain_clock.rs` fails if another `Worker::new` appears in
/// `src`. Tests that fix the time build their own workers.
pub(crate) fn server_worker(runtime: ko_worker::Runtime) -> ko_worker::Worker {
    ko_worker::Worker::new(runtime).with_pass_clock(ko_worker::monotonic_clock())
}

/// With `worker_inline`, runs queued jobs to idle before the caller responds.
///
/// Every request that writes calls this, so many drains run at once; the worker keeps one job
/// of a tenant running at a time (spec 0093), so they do not race each other. A drain that
/// finds the tenant's lane busy leaves its job to the drain that holds the lane and returns:
/// the job is not lost, it runs before that drain returns. A write acknowledged here is stored
/// (the request's own commit) and its follow-up work is queued, never dropped.
///
/// The drain runs in a task of its own (spec 0106), and the request waits for that task. A
/// client that goes away drops the request's future, which only stops the waiting: the task
/// is detached and finishes the job it is running, so a dropped request never leaves a job
/// leased (in the in-memory queue, forever) or half done.
pub(crate) async fn settle(state: &ApiState) {
    if state.worker_inline {
        let runtime = state.runtime.clone();
        let drain = tokio::spawn(async move {
            server_worker(runtime).run_until_idle(Utc::now()).await;
        });
        if let Err(e) = drain.await {
            // A panic inside a job; the worker's own accounting has the job. Never its content.
            tracing::error!(error = %e, "the drain of a request ended abnormally");
        }
    }
}

/// What a save response says about its follow-up work (spec 0106): `"stored"` when nothing of
/// the tenant's is waiting or being worked, `"accepted"` when jobs of the tenant are still on
/// the queue, so what the person saved may not be searchable yet. Another request's job of the
/// same tenant counts too: the answer errs toward "accepted". Uses `JobQueue::has_unfinished_due`
/// (one question about this tenant, not a list of every tenant's jobs, spec 0136; a job held
/// back until its time does not count, spec 0164); a queue that cannot answer reports none,
/// which reads as stored.
pub(crate) async fn work_state(state: &ApiState, tenant: ko_kernel::TenantId) -> &'static str {
    // A pack refresh that is only waiting for its time is not work on what was saved (spec
    // 0164): the claims are searchable and answerable at once.
    let waiting = state
        .runtime
        .queue()
        .has_unfinished_due(tenant, Utc::now())
        .await;
    if waiting { "accepted" } else { "stored" }
}

/// With `worker_inline`, starts a background run of the queue and returns at once: the
/// interview routes answer 202 while the job is worked (spec 0062).
pub(crate) fn spawn_worker(state: &ApiState) {
    if state.worker_inline {
        let runtime = state.runtime.clone();
        tokio::spawn(async move {
            server_worker(runtime).run_until_idle(Utc::now()).await;
        });
    }
}

fn now() -> DateTime<Utc> {
    Utc::now()
}

fn non_empty(text: &str, what: &str) -> ApiResult<()> {
    if text.trim().is_empty() {
        return Err(ApiError::bad_request(format!("{what} must not be empty")));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(ApiError::bad_request(format!("{what} is too long")));
    }
    Ok(())
}

pub async fn healthz() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

// ---------------------------------------------------------------- me

pub async fn me(
    axum::extract::State(state): axum::extract::State<ApiState>,
    auth: Authed,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Json<Value>> {
    // Dev role, operator flag and unread count (specs 0220 to 0223).
    let (dev_access, dev) = crate::dev::me_fields(&state, &extras.dev, &auth).await?;
    // The canary the UI is being served from for this person right now, if any (spec 0100).
    let canary = crate::dev::active_for(&extras.dev, &auth, &headers, dev_access)
        .await
        .map(|c| c.id);
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let principal = view.principal();
    let person = view.record::<Person>(auth.identity.person.into()).await?;
    let name = person.as_ref().map(|p| p.value.display_name.clone());
    // The name was made from the start of the address at sign-in, not given by anyone (spec 0208): the UI then
    // leaves it out of the greeting and asks the person what to call them.
    let name_from_email = person.as_ref().is_some_and(|p| {
        p.value
            .email
            .as_deref()
            .and_then(|e| e.split('@').next())
            .is_some_and(|local| {
                !local.is_empty() && local.eq_ignore_ascii_case(p.value.display_name.trim())
            })
    });
    // What the person may do, so the UI does not have to guess from role names.
    let authz = auth.rt.graph.authorizer();
    let can: Vec<&str> = [
        ("merge", Action::Merge, "Branch"),
        ("resolve_conflict", Action::ResolveConflict, "Conflict"),
        ("manage_skill", Action::ManageSkill, "Skill"),
        ("admin", Action::Admin, "Connector"),
    ]
    .into_iter()
    .filter(|(_, action, ty)| {
        authz
            .authorize(principal, *action, &Resource::of_type(ty), ())
            .is_ok()
    })
    .map(|(name, _, _)| name)
    .collect();
    // The tenant's local-mods policy, so the client needs no extra request (spec 0119).
    let (local_mods, _, _) = crate::local_mods::read(&auth.rt, &ctx).await?;
    let mut teams = Vec::new();
    for id in &principal.teams {
        if let Some(t) = view.record::<ko_kernel::Team>((*id).into()).await? {
            teams.push(json!({ "id": id, "name": t.value.name }));
        }
    }
    Ok(Json(json!({
        "person": auth.identity.person,
        "display_name": name,
        "name_from_email": name_from_email,
        "teams": teams,
        "roles": principal.roles,
        "can": can,
        "dev_access": dev_access,
        "dev_role": dev["dev_role"],
        "dev_operator": dev["dev_operator"],
        "dev_unread": dev["dev_unread"],
        "canary": canary,
        "local_mods": local_mods.as_str(),
        "tenant": { "slug": auth.rt.tenant.slug, "name": auth.rt.tenant.name },
    })))
}

// ---------------------------------------------------------------- interviews

#[derive(Deserialize)]
pub struct NewInterview {
    topic: String,
    #[serde(default = "default_mode")]
    mode: InterviewMode,
    #[serde(default = "default_language")]
    language: String,
}

fn default_mode() -> InterviewMode {
    InterviewMode::Text
}

pub(crate) fn default_language() -> String {
    "en".to_owned()
}

pub async fn create_interview(
    auth: Authed,
    ApiJson(body): ApiJson<NewInterview>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    non_empty(&body.topic, "topic")?;
    // One commit, begun on the current head each time: a lost race stored nothing, so the
    // whole call is run again (a new interview id each time; the person is checked again).
    let ctx = auth.ctx();
    let at = now();
    let record = crate::retry::retrying(crate::retry::WRITE_TRIES, || {
        auth.rt
            .sessions
            .self_start(&ctx, &body.topic, body.mode.clone(), &body.language, at)
    })
    .await?;
    let iv = &record.value;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": iv.id, "status": iv.status, "topic": iv.topic,
            "mode": iv.mode, "language": iv.language,
        })),
    ))
}

#[derive(Deserialize)]
pub struct StartBody {
    #[serde(default)]
    consent: bool,
}

pub async fn start_interview(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<StartBody>,
) -> ApiResult<Json<Value>> {
    auth.refuse_if_erased().await?;
    let id: InterviewId = parse_id(&id)?;
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    let (interviewer, done) =
        crate::interviews::start_retrying(&auth, id, body.consent, now()).await?;
    Ok(Json(json!({ "interviewer": interviewer, "done": done })))
}

#[derive(Clone, Copy)]
enum InterviewAction {
    Decline,
    Approve,
    Reject,
}

pub async fn decline_interview(
    state: State<ApiState>,
    auth: Authed,
    id: Path<String>,
) -> ApiResult<Json<Value>> {
    interview_action(state, auth, id, InterviewAction::Decline).await
}

pub async fn approve_interview(
    state: State<ApiState>,
    auth: Authed,
    id: Path<String>,
) -> ApiResult<Json<Value>> {
    interview_action(state, auth, id, InterviewAction::Approve).await
}

pub async fn reject_interview(
    state: State<ApiState>,
    auth: Authed,
    id: Path<String>,
) -> ApiResult<Json<Value>> {
    interview_action(state, auth, id, InterviewAction::Reject).await
}

async fn interview_action(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    action: InterviewAction,
) -> ApiResult<Json<Value>> {
    let id: InterviewId = parse_id(&id)?;
    let ctx = auth.ctx();
    let at = now();
    // Each is one commit that loads the interview, checks the caller (the interviewee, or the
    // right to approve) and the status, and commits on the head it began on. A lost race
    // stored nothing and the run after it decides again on the new head, so a stale decision
    // (an interview already declined or approved by someone else, a role taken away) is
    // refused as it would be on a first try.
    let tries = crate::retry::WRITE_TRIES;
    let result = match action {
        InterviewAction::Decline => {
            crate::retry::retrying(tries, || auth.rt.sessions.decline(&ctx, id, at)).await?;
            "declined"
        }
        InterviewAction::Approve => {
            crate::retry::retrying(tries, || auth.rt.sessions.approve(&ctx, id, at)).await?;
            "approved"
        }
        InterviewAction::Reject => {
            crate::retry::retrying(tries, || auth.rt.sessions.reject(&ctx, id, at)).await?;
            "rejected"
        }
    };
    settle(&state).await;
    Ok(Json(json!({ "id": id, "result": result })))
}

// ---------------------------------------------------------------- agenda

pub async fn questions(auth: Authed) -> ApiResult<Json<Value>> {
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    let ranked = auth.rt.agenda.ranked(&view).await?;
    let mut items: Vec<Value> = Vec::new();
    for (q, score) in &ranked {
        // How many times people hit this gap (the answer engine counts repeats).
        let asks = match view.node(q.value.id.into()).await? {
            Some(n) => n.get().props.get("asks").and_then(Value::as_u64),
            None => None,
        };
        items.push(json!({
            "id": q.value.id, "text": q.value.text, "status": q.value.status,
            "priority": q.value.priority, "score": score, "target": q.value.target,
            "asks": asks.unwrap_or(1),
        }));
    }
    Ok(Json(json!({ "questions": items })))
}

// ---------------------------------------------------------------- ask (SSE)

#[derive(Deserialize)]
pub struct AskBody {
    question: String,
}

/// Sends each step of an answer to the client as an SSE event. With a reader set
/// ([`ChannelSink::quoting_for`]), an answer's citations carry what their sources quote for that
/// reader (spec 0214).
pub(crate) struct ChannelSink {
    tx: mpsc::Sender<Result<Event, Infallible>>,
    reader: Option<(ko_files::Files, ko_kernel::TenantCtx)>,
}

impl ChannelSink {
    pub(crate) fn new(tx: mpsc::Sender<Result<Event, Infallible>>) -> Self {
        Self { tx, reader: None }
    }

    /// Quotes cited sources as `auth`'s caller may read them; nothing when the server has no
    /// vault.
    pub(crate) fn quoting_for(mut self, auth: &Authed) -> Self {
        self.reader = auth.rt.files().ok().map(|f| (f.clone(), auth.ctx()));
        self
    }
}

pub(crate) fn event<T: serde::Serialize>(name: &str, payload: &T) -> Event {
    let e = Event::default().event(name);
    match e.clone().json_data(payload) {
        Ok(e) => e,
        Err(_) => e.data("{}"),
    }
}

/// The SSE event name and JSON payload of a step.
pub(crate) fn step_parts(step: &Step) -> (&'static str, Value) {
    match step {
        Step::Ack { text } => ("ack", json!({ "text": text })),
        Step::Tool { tool, detail } => ("tool", json!({ "tool": tool, "detail": detail })),
        Step::Clarify { question } => ("clarify", json!({ "question": question })),
        Step::Answer(a) => ("answer", json!(a)),
        Step::Unanswered {
            text,
            question,
            reason,
        } => (
            "unanswered",
            json!({ "text": text, "question": question, "reason": reason }),
        ),
        Step::Noted { text, kind } => ("noted", json!({ "text": text, "kind": kind.as_str() })),
    }
}

fn step_event(step: &Step) -> Event {
    let (name, data) = step_parts(step);
    event(name, &data)
}

#[async_trait]
impl StepSink for ChannelSink {
    async fn emit(&self, step: Step) {
        let event = match (&step, &self.reader) {
            (Step::Answer(_), Some((files, ctx))) => {
                let (name, mut data) = step_parts(&step);
                crate::quotes::quote_answer(files, ctx, &mut data).await;
                event(name, &data)
            }
            _ => step_event(&step),
        };
        // A closed receiver means the client left; the engine finishes regardless.
        let _ = self.tx.send(Ok(event)).await;
    }
}

pub async fn ask(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    ApiJson(body): ApiJson<AskBody>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    non_empty(&body.question, "question")?;
    quota::enforce(&state, &extras, &auth, Use::Question).await?;
    let (tx, rx) = mpsc::channel(64);
    let ctx = auth.ctx();
    tokio::spawn(async move {
        let sink = ChannelSink::new(tx.clone()).quoting_for(&auth);
        if let Err(e) = auth.rt.ask(&ctx, &body.question, &sink, now()).await {
            let api: ApiError = e.into();
            let _ = tx.send(Ok(event("error", &api.body()))).await;
        }
    });
    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

// ---------------------------------------------------------------- conflicts

#[derive(Deserialize)]
pub struct ConflictParams {
    /// `closed` lists the conflicts that are no longer open instead of the open ones.
    #[serde(default)]
    include: Option<String>,
    /// Most conflicts in the page: 1 to 200, 50 when absent.
    #[serde(default)]
    limit: Option<usize>,
    /// Where the page starts: the `next_cursor` of the page before.
    #[serde(default)]
    cursor: Option<String>,
    /// `1` answers `{ "open": n }`, the number of open conflicts the caller may read, instead
    /// of the list.
    #[serde(default)]
    count: Option<String>,
}

pub async fn list_conflicts(
    auth: Authed,
    ApiQuery(p): ApiQuery<ConflictParams>,
) -> ApiResult<Json<Value>> {
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    let count = match p.count.as_deref() {
        None | Some("0" | "false" | "") => false,
        Some("1" | "true") => true,
        Some(_) => return Err(ApiError::bad_request("invalid query string")),
    };
    if count {
        return Ok(Json(
            json!({ "open": views::open_conflict_count(&view).await? }),
        ));
    }
    let closed = p.include.as_deref() == Some("closed");
    let limit = match p.limit {
        None => views::CONFLICTS_DEFAULT_LIMIT,
        Some(0) => return Err(ApiError::bad_request("limit must be at least 1")),
        Some(n) => n.min(views::CONFLICTS_MAX_LIMIT),
    };
    let page = views::conflicts_page(&view, closed, p.cursor.as_deref(), limit).await?;
    let mut items = page.items;
    // Files attached as evidence, as the caller may read them.
    let asked: Vec<(ConflictId, Vec<ClaimId>)> = items
        .iter()
        .filter_map(|item| {
            let conflict: ConflictId = item["id"].as_str().and_then(|s| s.parse().ok())?;
            let sides: Vec<ClaimId> = item["claims"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c["id"].as_str().and_then(|s| s.parse().ok()))
                        .collect()
                })
                .unwrap_or_default();
            Some((conflict, sides))
        })
        .collect();
    let evidence = crate::files::conflicts_evidence_json(&auth, &asked).await;
    for (item, evidence) in items.iter_mut().zip(evidence) {
        item["evidence"] = evidence;
    }
    let mut body = json!({ "conflicts": items });
    if let Some(next) = page.next_cursor {
        body["next_cursor"] = json!(next);
    }
    Ok(Json(body))
}

#[derive(Deserialize)]
pub struct ResolveBody {
    #[serde(default)]
    winner: Option<ClaimId>,
    #[serde(default)]
    note: String,
}

pub async fn resolve_conflict(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<ResolveBody>,
) -> ApiResult<Json<Value>> {
    let id: ConflictId = parse_id(&id)?;
    if body.note.len() > MAX_TEXT_BYTES {
        return Err(ApiError::bad_request("note is too long"));
    }
    let commit = auth
        .rt
        .resolve_conflict(&auth.ctx(), id, body.winner, &body.note, now())
        .await?;
    settle(&state).await;
    Ok(Json(json!({
        "id": id, "status": "resolved", "winner": body.winner, "commit": commit.id.as_str(),
    })))
}

// ---------------------------------------------------------------- search and nodes

#[derive(Deserialize)]
pub struct SearchParams {
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

pub async fn search(auth: Authed, ApiQuery(p): ApiQuery<SearchParams>) -> ApiResult<Json<Value>> {
    non_empty(&p.q, "q")?;
    let limit = p.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    let nodes = views::search(&auth.rt, &view, &p.q, limit).await?;
    Ok(Json(json!({ "nodes": nodes })))
}

pub async fn get_node(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id: NodeId = parse_id(&id)?;
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    views::node_with_edges(&view, id)
        .await?
        .map(Json)
        .ok_or_else(ApiError::not_found)
}

// ---------------------------------------------------------------- ontology

pub async fn get_ontology(auth: Authed) -> ApiResult<Json<Value>> {
    let sys = auth.rt.system_ctx();
    let store = auth.rt.graph.system_store(&sys)?;
    let ontology = ko_ontology::load(&*store, &sys, &Ref::main()).await?;
    Ok(Json(json!({ "ontology": ontology })))
}

#[derive(Deserialize)]
pub struct ProposalBody {
    transcript: String,
    slug: String,
}

pub async fn propose_ontology(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    ApiJson(body): ApiJson<ProposalBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    non_empty(&body.transcript, "transcript")?;
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    let proposal = auth
        .rt
        .propose_ontology(&auth.ctx(), &body.transcript, &body.slug, now())
        .await?;
    settle(&state).await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "branch": proposal.branch.as_str(),
            "commit": proposal.commit.id.as_str(),
            "rationale": proposal.rationale,
            "ontology": proposal.ontology,
            "diff": proposal.diff.render(),
        })),
    ))
}

// ---------------------------------------------------------------- branches and ledger

/// Branch, diff, merge and ledger views expose cross-person metadata, so they need the
/// merge permission (leads and admins).
async fn require_reviewer(auth: &Authed) -> ApiResult<View> {
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    auth.rt.graph.authorizer().authorize(
        view.principal(),
        Action::Merge,
        &Resource::of_type("Branch"),
        (),
    )?;
    Ok(view)
}

pub async fn list_branches(auth: Authed) -> ApiResult<Json<Value>> {
    require_reviewer(&auth).await?;
    let sys = auth.rt.system_ctx();
    let store = auth.rt.graph.system_store(&sys)?;
    let branches: Vec<Value> = store
        .branches(&sys)
        .await?
        .iter()
        .map(|b| json!({ "name": b.name.as_str(), "head": b.head.as_str() }))
        .collect();
    Ok(Json(json!({ "branches": branches })))
}

/// Resolves scope ids through the caller's view.
struct ViewScopes<'a>(&'a View);

impl ScopeResolver for ViewScopes<'_> {
    fn kind(&self, scope: ScopeId) -> Option<ScopeKind> {
        self.0.scope_kind(scope)
    }
}

fn branch_name(raw: &str) -> ApiResult<BranchName> {
    BranchName::new(raw).map_err(|_| ApiError::bad_request("invalid branch name"))
}

fn changed_props(before: &Node, after: &Node) -> Vec<String> {
    let keys: BTreeSet<&String> = before.props.keys().chain(after.props.keys()).collect();
    keys.into_iter()
        .filter(|k| before.props.get(*k) != after.props.get(*k))
        .cloned()
        .collect()
}

async fn diff_json(auth: &Authed, name: &str) -> ApiResult<Json<Value>> {
    let view = require_reviewer(auth).await?;
    let branch = branch_name(name)?;
    let sys = auth.rt.system_ctx();
    let store = auth.rt.graph.system_store(&sys)?;
    let target = Ref::Branch(branch);
    // The graph's diff shows an erased claim without its statement or value.
    let diff = auth.rt.graph.diff(&sys, &Ref::main(), &target).await?;
    let authz = auth.rt.graph.authorizer();
    let scopes = ViewScopes(&view);
    let readable = |n: &Node| {
        authz
            .authorize_node(view.principal(), Action::Read, &scopes, n.clone())
            .is_ok()
    };

    // Nodes first, so edges can be limited to readable endpoints.
    let mut visible: BTreeSet<NodeId> = BTreeSet::new();
    let mut entries = Vec::new();
    for e in &diff.entries {
        let Item::Node(id) = e.item else { continue };
        let (before, after) = (node_of(&e.before), node_of(&e.after));
        if !before.is_none_or(&readable) || !after.is_none_or(&readable) {
            continue;
        }
        visible.insert(id);
        let change = match (before, after) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            _ => "changed",
        };
        let ty = after.or(before).map(|n| n.ty.as_str().to_owned());
        let props = match (before, after) {
            (Some(b), Some(a)) => Some(changed_props(b, a)),
            _ => None,
        };
        entries.push(json!({
            "kind": "node", "id": id, "change": change, "type": ty, "changed_props": props,
            "before": before.map(node_json), "after": after.map(node_json),
        }));
    }
    for e in &diff.entries {
        let Item::Edge(id) = e.item else { continue };
        let edge = match e.after.as_ref().or(e.before.as_ref()) {
            Some(ItemValue::Edge(edge)) => edge,
            _ => continue,
        };
        let mut ends_ok = true;
        for end in [edge.from, edge.to] {
            ends_ok &= visible.contains(&end) || view.node(end).await?.is_some();
        }
        if !ends_ok {
            continue;
        }
        let change = match (&e.before, &e.after) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            _ => "changed",
        };
        entries.push(json!({
            "kind": "edge", "id": id, "change": change,
            "type": edge.ty.as_str(), "from": edge.from, "to": edge.to,
        }));
    }

    let current = ko_ontology::load(&*store, &sys, &Ref::main()).await;
    let proposed = ko_ontology::load(&*store, &sys, &target).await;
    let ontology_diff = match (current, proposed) {
        (Ok(c), Ok(p)) => Some(c.diff(&p).render()),
        _ => None,
    };
    Ok(Json(
        json!({ "entries": entries, "ontology_diff": ontology_diff }),
    ))
}

fn node_of(v: &Option<ItemValue>) -> Option<&Node> {
    match v {
        Some(ItemValue::Node(n)) => Some(n),
        _ => None,
    }
}

pub async fn branch_get(auth: Authed, Path(rest): Path<String>) -> ApiResult<Json<Value>> {
    match rest.strip_suffix("/diff") {
        Some(name) => diff_json(&auth, name).await,
        None => Err(ApiError::not_found()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireItem {
    Node(NodeId),
    Edge(EdgeId),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireChoice {
    Ours,
    Theirs,
}

#[derive(Deserialize)]
struct WireResolution {
    item: WireItem,
    choice: WireChoice,
}

#[derive(Deserialize)]
pub struct MergeBody {
    #[serde(default)]
    resolutions: Vec<WireResolution>,
}

pub async fn branch_post(
    State(state): State<ApiState>,
    auth: Authed,
    Path(rest): Path<String>,
    ApiJson(body): ApiJson<MergeBody>,
) -> ApiResult<Json<Value>> {
    let Some(name) = rest.strip_suffix("/merge") else {
        return Err(ApiError::not_found());
    };
    let source = branch_name(name)?;
    if source.is_main() {
        return Err(ApiError::bad_request("cannot merge main into itself"));
    }
    let resolutions: Vec<MergeResolution> = body
        .resolutions
        .iter()
        .map(|r| MergeResolution {
            item: match r.item {
                WireItem::Node(n) => Item::Node(n),
                WireItem::Edge(e) => Item::Edge(e),
            },
            choice: match r.choice {
                WireChoice::Ours => Choice::Ours,
                WireChoice::Theirs => Choice::Theirs,
            },
        })
        .collect();
    let message = format!("merge {}", source.as_str());
    // One atomic commit that reads both branches again on each try: when it fails because
    // another writer moved `main`, nothing was stored and it is safe to run it again. After
    // the last try the caller gets the `409 head_moved` error, never a success.
    let mut tries = 1;
    let outcome = loop {
        match auth
            .rt
            .graph
            .merge(
                &auth.ctx(),
                &source,
                &BranchName::main(),
                &resolutions,
                &message,
            )
            .await
        {
            Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. }))
                if tries < MERGE_TRIES =>
            {
                tries += 1;
                tokio::task::yield_now().await;
            }
            other => break other?,
        }
    };
    let result = match outcome {
        MergeOutcome::UpToDate => json!({ "outcome": "up_to_date" }),
        MergeOutcome::FastForward(c) => json!({ "outcome": "fast_forward", "commit": c.as_str() }),
        MergeOutcome::Merged(c) => json!({ "outcome": "merged", "commit": c.id.as_str() }),
        MergeOutcome::Conflicts(conflicts) => {
            let list: Vec<Value> = conflicts
                .iter()
                .map(|c| {
                    let item = match c.item {
                        Item::Node(n) => json!({ "node": n }),
                        Item::Edge(e) => json!({ "edge": e }),
                    };
                    json!({ "item": item, "fields": c.fields })
                })
                .collect();
            return Err(ApiError::conflict(
                "merge_conflicts",
                "the branch conflicts with main; supply resolutions",
            )
            .with_details(json!({ "conflicts": list })));
        }
    };
    settle(&state).await;
    Ok(Json(result))
}

#[derive(Deserialize)]
pub struct LedgerParams {
    #[serde(default)]
    limit: Option<usize>,
}

pub async fn ledger(auth: Authed, ApiQuery(p): ApiQuery<LedgerParams>) -> ApiResult<Json<Value>> {
    require_reviewer(&auth).await?;
    let limit = p.limit.unwrap_or(50).clamp(1, 500);
    let sys = auth.rt.system_ctx();
    let store = auth.rt.graph.system_store(&sys)?;
    let commits: Vec<Value> = store
        .log(&sys, &Ref::main(), limit)
        .await?
        .iter()
        .map(|c| {
            json!({
                "id": c.id.as_str(), "actor": c.meta.actor, "cause": c.meta.cause,
                // Never a person's name, even in commits written before spec 0218.
                "message": ko_graph::ledger_message(&c.meta.message), "at": c.meta.at,
            })
        })
        .collect();
    Ok(Json(json!({ "commits": commits })))
}

#[cfg(test)]
mod tests {
    use ko_answer::{NotedKind, Step};

    use super::step_parts;

    #[test]
    fn unanswered_event_carries_its_reason() {
        use ko_answer::UnansweredReason;
        let (name, data) = step_parts(&Step::Unanswered {
            text: "no".into(),
            question: None,
            reason: Some(UnansweredReason::LowConfidence {
                confidence: 0.2,
                min_confidence: 0.4,
            }),
        });
        assert_eq!(name, "unanswered");
        assert_eq!(data["reason"]["kind"], "low_confidence");
        assert_eq!(data["reason"]["min_confidence"], 0.4);
        let (_, data) = step_parts(&Step::Unanswered {
            text: "no".into(),
            question: None,
            reason: None,
        });
        assert!(data["reason"].is_null());
    }

    #[test]
    fn noted_event_carries_its_kind() {
        let (name, data) = step_parts(&Step::Noted {
            text: "ok".into(),
            kind: NotedKind::Preference,
        });
        assert_eq!(name, "noted");
        assert_eq!(data["kind"], "preference");
        let (_, data) = step_parts(&Step::Noted {
            text: "ok".into(),
            kind: NotedKind::Knowledge,
        });
        assert_eq!(data["kind"], "knowledge");
    }
}
