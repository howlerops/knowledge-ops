//! Threads, captures, corrections, ratings and personal memory (specs 0032 and 0033).
//!
//! Thin: access is enforced by the graph inside `ko-chat`. A thread the caller is not in is
//! a 404, never a 403, and nobody else's memories are reachable from here at all.

use std::collections::BTreeMap;
use std::convert::Infallible;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use chrono::{DateTime, Utc};
use futures::Stream;
use ko_chat::{
    CaptureProposal, Feedback, ForkMode, Memory, MemoryKind, OriginKind, ProposalKind,
    ProposalStatus, Rating, SideSummary, Thread, ThreadId, ThreadRole, ThreadView, Turn, TurnId,
    TurnView,
};
use ko_kernel::{ClaimId, Person, PersonId};
use ko_store::Ref;
use ko_worker::RuntimeError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::ApiError;
use crate::retry::settled;
use crate::routes::{settle, step_parts, work_state};
use crate::runs::{Run, RunSink, RunState};
use crate::views::parse_id;

type ApiResult<T> = Result<T, ApiError>;

const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 200;
const PEOPLE_LIMIT: usize = 20;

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

fn role_str(role: ThreadRole) -> &'static str {
    match role {
        ThreadRole::Owner => "owner",
        ThreadRole::Participant => "participant",
        ThreadRole::Viewer => "viewer",
    }
}

// ---------------------------------------------------------------- views

fn thread_summary(thread: &Thread, role: ThreadRole) -> Value {
    json!({
        "id": thread.id,
        "title": thread.title,
        "role": role_str(role),
        "owner": thread.owner,
        "shared": !thread.participants.is_empty() || !thread.viewers.is_empty(),
        "created_at": thread.created_at,
        "updated_at": thread.updated_at,
    })
}

fn origin_kind_str(kind: OriginKind) -> &'static str {
    match kind {
        OriginKind::Branch => "branch",
        OriginKind::Split => "split",
        OriginKind::Side => "side",
    }
}

/// A list row: the summary plus where the thread came from (spec 0227). `parent_title` is the
/// parent's title only when the caller can read the parent.
fn thread_row(thread: &Thread, role: ThreadRole, parent_title: Option<&str>) -> Value {
    let mut row = thread_summary(thread, role);
    row["origin_kind"] = json!(thread.origin.as_ref().map(|o| origin_kind_str(o.kind)));
    row["parent_title"] = json!(parent_title);
    row
}

/// The parent's title, when the caller is in the parent thread.
async fn parent_title(auth: &Authed, thread: &Thread) -> ApiResult<Option<String>> {
    let Some(origin) = &thread.origin else {
        return Ok(None);
    };
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    Ok(view
        .record::<Thread>(origin.parent.into())
        .await?
        .filter(|p| p.value.role_of(auth.identity.person).is_some())
        .map(|p| p.value.title.clone()))
}

/// Where a thread came from, as rule 13 of spec 0227 gives it.
fn origin_json(thread: &Thread, parent_title: Option<&str>) -> Value {
    match &thread.origin {
        None => Value::Null,
        Some(o) => json!({
            "kind": origin_kind_str(o.kind),
            "parent": o.parent,
            "turn": o.turn,
            "at_index": o.at_index,
            "parent_title": parent_title,
        }),
    }
}

pub(crate) fn capture_json(p: &CaptureProposal) -> Value {
    let (kind, claim) = match &p.kind {
        ProposalKind::Statement => ("statement", None),
        ProposalKind::Correction { claim } => ("correction", Some(*claim)),
    };
    let status = match &p.status {
        ProposalStatus::Offered => "offered",
        ProposalStatus::Saved { .. } => "saved",
        ProposalStatus::Dismissed => "dismissed",
    };
    json!({
        "id": p.id, "turn": p.turn, "text": p.text, "kind": kind, "claim": claim,
        "status": status,
    })
}

fn rating_str(r: Rating) -> &'static str {
    match r {
        Rating::Helpful => "helpful",
        Rating::NotHelpful => "not_helpful",
    }
}

/// A stored turn: the steps replay the stream as `{event, data}` frames.
pub(crate) fn turn_json(
    turn: &Turn,
    capture: Option<&CaptureProposal>,
    rating: Option<Rating>,
) -> Value {
    let mut steps: Vec<Value> = turn
        .steps
        .iter()
        .map(|s| {
            let (name, data) = step_parts(s);
            json!({ "event": name, "data": data })
        })
        .collect();
    // Spec 0231: a bring-back turn stores its summary only as its outcome; it is sent as the
    // `noted` frame a stored noted turn replays, so a reader sees what was brought back.
    if turn.from_side.is_some()
        && steps.is_empty()
        && let ko_answer::Outcome::Noted { text } = &turn.outcome
    {
        steps.push(json!({ "event": "noted", "data": { "text": text, "kind": "knowledge" } }));
    }
    json!({
        "id": turn.id,
        "index": turn.index,
        "asker": turn.asker,
        "at": turn.at,
        "message": turn.message,
        "standalone_question": turn.standalone_question,
        "intent": turn.intent,
        "noted": turn.noted,
        "steps": steps,
        "capture": capture.map(capture_json),
        "rating": rating.map(rating_str),
        // Spec 0231: the side chat a bring-back turn summarises; `title` is filled in by
        // `fill_from_side` for a reader who can read that side chat.
        "from_side": turn.from_side.as_ref().map(|f| json!({ "thread": f.thread, "title": null })),
    })
}

/// The title of the side chat `side`, when the caller can read it (it lives in its parent's
/// scope, so a reader of the parent reads it).
async fn side_title(
    view: &ko_graph::View,
    person: PersonId,
    side: ThreadId,
) -> ApiResult<Option<String>> {
    let Some(rec) = view.record::<Thread>(side.into()).await? else {
        return Ok(None);
    };
    let Some(parent) = rec
        .value
        .origin
        .as_ref()
        .filter(|o| o.kind == OriginKind::Side)
        .map(|o| o.parent)
    else {
        return Ok(None);
    };
    let readable = view
        .record::<Thread>(parent.into())
        .await?
        .is_some_and(|p| p.value.role_of(person).is_some());
    Ok(readable.then(|| rec.value.title.clone()))
}

/// Sets `from_side.title` on each turn JSON whose turn brought a side chat back, as the caller
/// may read it.
async fn fill_from_side(auth: &Authed, turns: &mut [&mut Value]) -> ApiResult<()> {
    if !turns.iter().any(|t| t["from_side"].is_object()) {
        return Ok(());
    }
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    for t in turns.iter_mut() {
        let Some(side) = t["from_side"]["thread"]
            .as_str()
            .and_then(|s| s.parse::<ThreadId>().ok())
        else {
            continue;
        };
        let title = side_title(&view, auth.identity.person, side).await?;
        t["from_side"]["title"] = json!(title);
    }
    Ok(())
}

fn memory_json(m: &Memory) -> Value {
    json!({
        "id": m.id, "kind": m.kind, "text": m.text, "from_thread": m.from_thread,
        "created_at": m.created_at, "updated_at": m.updated_at,
    })
}

/// A person's display name as the caller may read it.
async fn display_names(
    auth: &Authed,
    ids: Vec<PersonId>,
) -> ApiResult<BTreeMap<PersonId, Option<String>>> {
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    let mut out = BTreeMap::new();
    for id in ids {
        let name = view
            .record::<Person>(id.into())
            .await?
            .map(|p| p.value.display_name.clone());
        out.insert(id, name);
    }
    Ok(out)
}

/// In a stored answer, replaces the names of attached files the reader may not read with null
/// (the position stays, so `[A2]` still means the second).
fn scrub_attachments_used(turn: &mut Value, readable: &std::collections::BTreeSet<String>) {
    let Some(steps) = turn.get_mut("steps").and_then(Value::as_array_mut) else {
        return;
    };
    for step in steps {
        let Some(used) = step
            .get_mut("data")
            .and_then(|d| d.get_mut("attachments_used"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for name in used.iter_mut() {
            let visible = name.as_str().is_some_and(|n| readable.contains(n));
            if !visible {
                *name = Value::Null;
            }
        }
    }
}

/// Which `[A1]` marker each used file carries. The answer engine numbers the files it read
/// in the order of the conversation's attachments that had text; that is rebuilt here from
/// the files this reader can see. It is exact only for the asker when nothing is hidden from
/// them: otherwise the marker is null and the UI names the file without a number.
fn attachment_refs(
    turn: &Value,
    thread_files: Option<&ko_files::Attachments>,
    exact: bool,
) -> Value {
    let used: Vec<Option<String>> = turn
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("data")?.get("attachments_used")?.as_array())
        .flatten()
        .map(|n| n.as_str().map(str::to_owned))
        .collect();
    let numbered: Vec<&str> = thread_files
        .map(|t| {
            t.items
                .iter()
                .filter(|i| matches!(i.extraction, ko_files::Extraction::Done { .. }))
                .map(|i| i.title.as_str())
                .collect()
        })
        .unwrap_or_default();
    let exact = exact && thread_files.is_some_and(|t| t.hidden == 0);
    let refs: Vec<Value> = used
        .iter()
        .map(|name| {
            let marker = match name {
                Some(n) if exact => numbered
                    .iter()
                    .position(|t| t == n)
                    .map(|i| format!("A{}", i + 1)),
                _ => None,
            };
            json!({ "marker": marker, "name": name })
        })
        .collect();
    json!(refs)
}

async fn thread_detail(auth: &Authed, view: ThreadView) -> ApiResult<Value> {
    let me = auth.identity.person;
    let ctx = auth.ctx();
    // Proposals live in the asker's private scope and ratings in the thread's: reading them
    // through the caller's own view returns only what they may see.
    let graph_view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let mut captures: BTreeMap<ko_chat::TurnId, CaptureProposal> = BTreeMap::new();
    for p in graph_view.records::<CaptureProposal>().await? {
        if p.value.person == me && p.value.thread == view.thread.id {
            captures.insert(p.value.turn, p.value.clone());
        }
    }
    let mut ratings: BTreeMap<ko_chat::TurnId, Rating> = BTreeMap::new();
    for f in graph_view.records::<Feedback>().await? {
        if f.value.person == me && f.value.thread == view.thread.id {
            ratings.insert(f.value.turn, f.value.rating);
        }
    }

    let t = &view.thread;
    // A side chat's audience is its parent's (spec 0231): its people are the parent's.
    let audience = match t.origin.as_ref().filter(|o| o.kind == OriginKind::Side) {
        Some(o) => graph_view
            .record::<Thread>(o.parent.into())
            .await?
            .map(|p| p.value.clone())
            .unwrap_or_else(|| t.clone()),
        None => t.clone(),
    };
    let mut members = vec![(audience.owner, ThreadRole::Owner)];
    members.extend(
        audience
            .participants
            .iter()
            .map(|p| (*p, ThreadRole::Participant)),
    );
    members.extend(audience.viewers.iter().map(|p| (*p, ThreadRole::Viewer)));
    let names = display_names(auth, members.iter().map(|m| m.0).collect()).await?;
    let people: Vec<Value> = members
        .iter()
        .map(|(p, role)| {
            json!({
                "person": p, "display_name": names.get(p).cloned().flatten(),
                "role": role_str(*role),
            })
        })
        .collect();

    // Files on the conversation and on each turn, as this reader may see them. A name the
    // reader may not see never leaves the server: an answer that used such a file shows a
    // null in its `attachments_used`, and the turn counts it under `hidden`.
    let thread_files = crate::files::thread_attachments(auth, t.id).await;
    let mut turns: Vec<Value> = Vec::new();
    for turn in &view.turns {
        turns.push(match turn {
            TurnView::Visible(turn) => {
                let mut v = turn_json(turn, captures.get(&turn.id), ratings.get(&turn.id).copied());
                if let Some(files) = crate::files::turn_attachments(auth, turn.id).await {
                    let mut readable: std::collections::BTreeSet<String> =
                        files.items.iter().map(|i| i.title.clone()).collect();
                    if let Some(tf) = &thread_files {
                        readable.extend(tf.items.iter().map(|i| i.title.clone()));
                    }
                    scrub_attachments_used(&mut v, &readable);
                    v["attachment_refs"] =
                        attachment_refs(&v, thread_files.as_ref(), turn.asker == me);
                    v["attachments"] = crate::files::attachments_json(&files);
                }
                v
            }
            TurnView::Hidden { index, asker, at } => {
                json!({ "hidden": true, "index": index, "asker": asker, "at": at })
            }
        });
    }

    // What the cited sources of each answer quote, as this reader may read them (spec 0214).
    if let Ok(files) = auth.rt.files() {
        let mut visible: Vec<&mut Value> = turns
            .iter_mut()
            .filter(|t| t.get("hidden").is_none())
            .collect();
        crate::quotes::quote_turns(files, &ctx, &mut visible).await;
    }
    {
        let mut visible: Vec<&mut Value> = turns
            .iter_mut()
            .filter(|t| t.get("hidden").is_none())
            .collect();
        fill_from_side(auth, &mut visible).await?;
    }

    let mut out = thread_summary(t, view.role);
    out["shared"] = json!(!audience.participants.is_empty() || !audience.viewers.is_empty());
    out["people"] = json!(people);
    out["turns"] = json!(turns);
    if let Some(files) = &thread_files {
        out["attachments"] = crate::files::attachments_json(files);
    }

    // Spec 0227: where it came from, the summary it carries, and the forks made from it, each
    // as this reader may read them.
    let parent = parent_title(auth, t).await?;
    out["origin"] = origin_json(t, parent.as_deref());
    out["carried"] = json!(auth.rt.chat.carried(&ctx, t.id).await?);
    let forks: Vec<Value> = auth
        .rt
        .chat
        .forks_of(&ctx, t.id)
        .await?
        .iter()
        .map(|(f, _)| {
            json!({
                "id": f.id,
                "title": f.title,
                "kind": f.origin.as_ref().map(|o| origin_kind_str(o.kind)),
                "updated_at": f.updated_at,
            })
        })
        .collect();
    out["forks"] = json!(forks);
    Ok(out)
}

// ---------------------------------------------------------------- threads

#[derive(Deserialize)]
pub struct NewThread {
    #[serde(default)]
    title: Option<String>,
}

pub async fn create_thread(
    auth: Authed,
    ApiJson(body): ApiJson<NewThread>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if let Some(t) = &body.title
        && t.chars().count() > MAX_TITLE_CHARS
    {
        return Err(ApiError::bad_request("title is too long"));
    }
    // The engine tries the commit again while it loses the race for the head (100 times;
    // each try begins on the current head and checks that the person exists, and a lost race
    // stored nothing, so there is never a second thread). A race still lost after that is a
    // retryable 503, not a 409 (spec 0114).
    let thread = settled(
        auth.rt
            .chat
            .create_thread(&auth.ctx(), body.title.as_deref(), now())
            .await,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(thread_summary(&thread, ThreadRole::Owner)),
    ))
}

/// The threads the caller is in. Each row says whether the caller has an answer running there
/// and when the newest turn they can read was stored (spec 0229).
pub async fn list_threads(
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    auth: Authed,
) -> ApiResult<Json<Value>> {
    let ctx = auth.ctx();
    let listed = auth.rt.chat.list_threads(&ctx).await?;
    // The list holds every thread the caller is in, so a parent they can read is in it.
    let titles: BTreeMap<ThreadId, &str> = listed
        .iter()
        .map(|(t, _)| (t.id, t.title.as_str()))
        .collect();
    let ids: Vec<ThreadId> = listed.iter().map(|(t, _)| t.id).collect();
    let last = auth.rt.chat.last_turn_times(&ctx, &ids).await?;
    let running = extras
        .runs
        .running_threads(auth.identity.tenant, auth.identity.person);
    let threads: Vec<Value> = listed
        .iter()
        .map(|(t, role)| {
            let parent = t
                .origin
                .as_ref()
                .and_then(|o| titles.get(&o.parent).copied());
            let mut row = thread_row(t, *role, parent);
            row["running"] = json!(running.contains(&t.id));
            row["last_turn_at"] = json!(last.get(&t.id));
            row
        })
        .collect();
    Ok(Json(json!({ "threads": threads })))
}

pub async fn get_thread(
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_id(&id)?;
    let ctx = auth.ctx();
    let view = auth.rt.chat.thread(&ctx, id).await?;
    let mut out = thread_detail(&auth, view).await?;
    // Only the caller's own run counts (spec 0229): another member's answer in progress is
    // not shown.
    let running = extras
        .runs
        .running_threads(auth.identity.tenant, auth.identity.person);
    out["running"] = json!(running.contains(&id));
    // Spec 0231: the side chats on this conversation's turns the caller can read.
    let sides: Vec<Value> = auth
        .rt
        .chat
        .sides_of(&ctx, id)
        .await?
        .iter()
        .map(|s| side_row(s, running.contains(&s.thread.id)))
        .collect();
    out["sides"] = json!(sides);
    Ok(Json(out))
}

fn side_row(side: &SideSummary, running: bool) -> Value {
    json!({
        "id": side.thread.id,
        "turn": side.anchor,
        "title": side.thread.title,
        "turns": side.turns,
        "updated_at": side.thread.updated_at,
        "running": running,
    })
}

#[derive(Deserialize)]
pub struct SideBody {
    #[serde(default)]
    turn: Option<String>,
}

/// Opens a side chat on one of the thread's turns (spec 0231).
pub async fn open_side(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<SideBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let parent: ThreadId = parse_id(&id)?;
    let turn: TurnId = parse_id(
        body.turn
            .as_deref()
            .ok_or_else(|| ApiError::bad_request("turn is required"))?,
    )?;
    let ctx = auth.ctx();
    let side = settled(auth.rt.chat.open_side(&ctx, parent, turn, now()).await)?;
    let parent_title = parent_title(&auth, &side).await?;
    let mut out = thread_row(&side, ThreadRole::Owner, parent_title.as_deref());
    out["origin"] = origin_json(&side, parent_title.as_deref());
    out["turns"] = json!(0);
    Ok((StatusCode::CREATED, Json(out)))
}

/// Posts a summary of a side chat into its main chat, as a turn of the main chat (spec 0231).
pub async fn bring_back(
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let side: ThreadId = parse_id(&id)?;
    let ctx = auth.ctx();
    let turn = settled(auth.rt.chat.bring_back(&ctx, side, now()).await)?;
    let mut out = turn_json(&turn, None, None);
    fill_from_side(&auth, &mut [&mut out]).await?;
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize)]
pub struct ForkBody {
    #[serde(default)]
    turn: Option<String>,
    #[serde(default)]
    mode: Option<String>,
}

/// Branch from here (`mode: "branch"`) or New chat from here (`mode: "split"`), spec 0227.
pub async fn fork_thread(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<ForkBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let parent: ThreadId = parse_id(&id)?;
    let turn: TurnId = parse_id(
        body.turn
            .as_deref()
            .ok_or_else(|| ApiError::bad_request("turn is required"))?,
    )?;
    let (mode, mode_str) = match body.mode.as_deref() {
        Some("branch") => (ForkMode::Branch, "branch"),
        Some("split") => (ForkMode::Split, "split"),
        _ => return Err(ApiError::bad_request("mode must be branch or split")),
    };
    let ctx = auth.ctx();
    let forked = settled(auth.rt.chat.fork(&ctx, parent, turn, mode, now()).await)?;
    let new = forked.thread.id;
    // The files on the parent the forker can read go with a branch, so the copied answers keep
    // their file names. Best effort: the branch is stored either way.
    if mode == ForkMode::Branch
        && let Some(files) = crate::files::thread_attachments(&auth, parent).await
        && !files.items.is_empty()
    {
        match auth.rt.files() {
            Ok(vault) => {
                let target = ko_files::Target::Thread(ko_files::ThreadId::from(
                    ko_kernel::NodeId::from(new),
                ));
                for item in &files.items {
                    if let Err(e) = vault.attach(&ctx, item.id, target).await {
                        let api: ApiError = e.into();
                        tracing::warn!(
                            error_kind = api.code,
                            "a parent file was not attached to the branch"
                        );
                    }
                }
            }
            Err(e) => {
                let api: ApiError = e.into();
                tracing::warn!(
                    error_kind = api.code,
                    "the branch's files were not attached"
                );
            }
        }
    }
    // Ids only.
    if let Err(e) = crate::audit::record(
        &auth,
        "fork_thread",
        json!({ "from": parent, "to": new, "mode": mode_str }),
    )
    .await
    {
        tracing::warn!(
            error_kind = e.code,
            "the fork was stored; its audit entry was not"
        );
    }
    let parent_title = parent_title(&auth, &forked.thread).await?;
    let mut out = thread_row(&forked.thread, ThreadRole::Owner, parent_title.as_deref());
    out["origin"] = origin_json(&forked.thread, parent_title.as_deref());
    out["carried"] = json!(forked.carried);
    out["left_out"] = json!(forked.left_out);
    out["carried_text"] = match mode {
        ForkMode::Split => json!(auth.rt.chat.carried(&ctx, new).await?),
        ForkMode::Branch => Value::Null,
    };
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize)]
pub struct RenameBody {
    title: String,
}

pub async fn rename_thread(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<RenameBody>,
) -> ApiResult<Json<Value>> {
    let id = parse_id(&id)?;
    non_empty(&body.title, "title")?;
    if body.title.chars().count() > MAX_TITLE_CHARS {
        return Err(ApiError::bad_request("title is too long"));
    }
    let ctx = auth.ctx();
    settled(auth.rt.chat.rename(&ctx, id, &body.title, now()).await)?;
    let view = auth.rt.chat.thread(&ctx, id).await?;
    Ok(Json(thread_summary(&view.thread, view.role)))
}

pub async fn delete_thread(auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let id = parse_id(&id)?;
    settled(auth.rt.chat.delete_thread(&auth.ctx(), id, now()).await)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct ShareBody {
    role: String,
}

pub async fn share_thread(
    auth: Authed,
    Path((id, person)): Path<(String, String)>,
    ApiJson(body): ApiJson<ShareBody>,
) -> ApiResult<Json<Value>> {
    let id = parse_id(&id)?;
    let person: PersonId = parse_id(&person)?;
    let role = match body.role.as_str() {
        "viewer" => ThreadRole::Viewer,
        "participant" => ThreadRole::Participant,
        _ => return Err(ApiError::bad_request("role must be viewer or participant")),
    };
    settled(
        auth.rt
            .chat
            .share(&auth.ctx(), id, person, role, now())
            .await,
    )?;
    Ok(Json(json!({ "person": person, "role": role_str(role) })))
}

pub async fn unshare_thread(
    auth: Authed,
    Path((id, person)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let id = parse_id(&id)?;
    let person: PersonId = parse_id(&person)?;
    settled(auth.rt.chat.unshare(&auth.ctx(), id, person, now()).await)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct ThreadAskBody {
    message: String,
    /// Files (item ids) to attach to the thread and read for this question. The asker must be
    /// able to read each; anything else is a 404 before a model is called.
    #[serde(default)]
    attachments: Vec<String>,
}

/// Asks in a thread as a run the server owns (spec 0229): the run is registered before it is
/// spawned, and the response follows it. Closing the response never stops the run.
pub async fn ask_thread(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<ThreadAskBody>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    auth.refuse_if_erased().await?;
    let id = parse_id(&id)?;
    non_empty(&body.message, "message")?;
    crate::quota::enforce(&state, &extras, &auth, crate::quota::Use::Question).await?;
    let ctx = auth.ctx();
    // Fail before streaming: a thread the caller is not in is a 404, a viewer is refused.
    let view = auth.rt.chat.thread(&ctx, id).await?;
    if view.role == ThreadRole::Viewer {
        return Err(ko_chat::ChatError::ReadOnly.into());
    }
    let attach = crate::files::checked_attachments(&auth, &body.attachments).await?;
    // Files already attached to the thread are read for every later question too; a thread
    // with none is asked exactly as before.
    let with_files = !attach.is_empty()
        || crate::files::thread_attachments(&auth, id)
            .await
            .is_some_and(|a| !a.items.is_empty());
    let run = extras.runs.start(
        auth.identity.tenant,
        auth.identity.person,
        id,
        body.message.trim(),
    )?;
    let stream = Run::follow(run.clone());
    tokio::spawn(async move {
        let sink = RunSink::new(run.clone(), &auth);
        let stop = run.stop_signal().clone();
        let asked = if with_files {
            auth.rt
                .chat_ask_with_files(&ctx, id, &body.message, &attach, &sink, &stop, now())
                .await
        } else {
            auth.rt
                .chat_ask(&ctx, id, &body.message, &sink, &stop, now())
                .await
        };
        let (end, turn) = match asked {
            Ok(asked) => {
                if !attach.is_empty() {
                    // Ids only: never the files' names or text.
                    let _ = crate::audit::record(
                        &auth,
                        "attach_file",
                        json!({ "items": attach, "to": "thread", "target": id }),
                    )
                    .await;
                }
                let mut turn = turn_json(&asked.turn, asked.capture.as_ref(), None);
                if let Ok(files) = auth.rt.files() {
                    crate::quotes::quote_turns(files, &ctx, &mut [&mut turn]).await;
                }
                run.push("turn", turn);
                if let Some(capture) = &asked.capture {
                    run.push("capture", capture_json(capture));
                }
                (RunState::Done, Some(asked.turn.id))
            }
            Err(RuntimeError::Chat(ko_chat::ChatError::Stopped)) => {
                run.push("stopped", json!({}));
                (RunState::Stopped, None)
            }
            Err(e) => {
                let api: ApiError = e.into();
                run.push("error", api.body());
                (RunState::Error, None)
            }
        };
        // With an inline worker the queued `Remember` runs before the stream closes, so a
        // memory made from this turn exists once the client sees the end of the stream.
        settle(&state).await;
        run.finish(end, turn);
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// ---------------------------------------------------------------- captures, corrections, ratings

#[derive(Deserialize)]
pub struct SaveBody {
    #[serde(default)]
    confidential: bool,
}

pub async fn save_capture(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<SaveBody>,
) -> ApiResult<Json<Value>> {
    auth.refuse_if_erased().await?;
    let id = parse_id(&id)?;
    let saved = settled(
        auth.rt
            .save_capture(&auth.ctx(), id, body.confidential, now())
            .await,
    )?;
    settle(&state).await;
    let work = work_state(&state, auth.identity.tenant).await;
    Ok(Json(
        json!({ "id": id, "status": "saved", "source": saved.source, "work": work }),
    ))
}

pub async fn dismiss_capture(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_id(&id)?;
    settled(auth.rt.chat.dismiss_capture(&auth.ctx(), id, now()).await)?;
    Ok(Json(json!({ "id": id, "status": "dismissed" })))
}

#[derive(Deserialize)]
pub struct CorrectionBody {
    claim: ClaimId,
    correction: String,
    #[serde(default)]
    confidential: bool,
}

pub async fn correct_turn(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<CorrectionBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let id = parse_id(&id)?;
    non_empty(&body.correction, "correction")?;
    let saved = settled(
        auth.rt
            .correct(
                &auth.ctx(),
                id,
                body.claim,
                &body.correction,
                body.confidential,
                now(),
            )
            .await,
    )?;
    settle(&state).await;
    let work = work_state(&state, auth.identity.tenant).await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "source": saved.source, "claim": saved.claim, "work": work })),
    ))
}

#[derive(Deserialize)]
pub struct RatingBody {
    rating: Rating,
    #[serde(default)]
    comment: Option<String>,
}

pub async fn rate_turn(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<RatingBody>,
) -> ApiResult<Json<Value>> {
    let id = parse_id(&id)?;
    if body
        .comment
        .as_deref()
        .is_some_and(|c| c.len() > MAX_TEXT_BYTES)
    {
        return Err(ApiError::bad_request("comment is too long"));
    }
    settled(
        auth.rt
            .chat
            .rate(&auth.ctx(), id, body.rating, body.comment.as_deref(), now())
            .await,
    )?;
    Ok(Json(
        json!({ "turn": id, "rating": rating_str(body.rating) }),
    ))
}

// ---------------------------------------------------------------- memory

pub async fn list_memory(auth: Authed) -> ApiResult<Json<Value>> {
    let memories: Vec<Value> = auth
        .rt
        .chat
        .memories(&auth.ctx())
        .await?
        .iter()
        .map(memory_json)
        .collect();
    Ok(Json(json!({ "memories": memories })))
}

#[derive(Deserialize)]
pub struct NewMemory {
    #[serde(default = "default_kind")]
    kind: MemoryKind,
    text: String,
}

fn default_kind() -> MemoryKind {
    MemoryKind::AboutMe
}

pub async fn add_memory(
    auth: Authed,
    ApiJson(body): ApiJson<NewMemory>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    non_empty(&body.text, "text")?;
    let memory = settled(
        auth.rt
            .chat
            .add_memory(&auth.ctx(), body.kind, &body.text, now())
            .await,
    )?;
    Ok((StatusCode::CREATED, Json(memory_json(&memory))))
}

#[derive(Deserialize)]
pub struct EditMemory {
    text: String,
}

pub async fn update_memory(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<EditMemory>,
) -> ApiResult<Json<Value>> {
    let id = parse_id(&id)?;
    non_empty(&body.text, "text")?;
    let memory = settled(
        auth.rt
            .chat
            .update_memory(&auth.ctx(), id, &body.text, now())
            .await,
    )?;
    Ok(Json(memory_json(&memory)))
}

pub async fn delete_memory(auth: Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let id = parse_id(&id)?;
    settled(auth.rt.chat.delete_memory(&auth.ctx(), id, now()).await)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn memory_settings(auth: Authed) -> ApiResult<Json<Value>> {
    let enabled = auth.rt.chat.memory_enabled(&auth.ctx()).await?;
    Ok(Json(json!({ "enabled": enabled })))
}

#[derive(Deserialize)]
pub struct SettingsBody {
    enabled: bool,
}

pub async fn set_memory_settings(
    auth: Authed,
    ApiJson(body): ApiJson<SettingsBody>,
) -> ApiResult<Json<Value>> {
    settled(
        auth.rt
            .chat
            .set_memory_enabled(&auth.ctx(), body.enabled, now())
            .await,
    )?;
    Ok(Json(json!({ "enabled": body.enabled })))
}

// ---------------------------------------------------------------- people

#[derive(Deserialize)]
pub struct PeopleParams {
    #[serde(default)]
    q: String,
}

/// People to share a thread with: id and display name only, never the caller.
pub async fn people(auth: Authed, ApiQuery(p): ApiQuery<PeopleParams>) -> ApiResult<Json<Value>> {
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    let needle = p.q.trim().to_lowercase();
    let mut found: Vec<(String, PersonId)> = view
        .records::<Person>()
        .await?
        .iter()
        .filter(|r| r.value.id != auth.identity.person)
        .filter(|r| r.value.display_name.to_lowercase().contains(&needle))
        .map(|r| (r.value.display_name.clone(), r.value.id))
        .collect();
    found.sort();
    found.truncate(PEOPLE_LIMIT);
    let people: Vec<Value> = found
        .into_iter()
        .map(|(name, id)| json!({ "id": id, "display_name": name }))
        .collect();
    Ok(Json(json!({ "people": people })))
}
