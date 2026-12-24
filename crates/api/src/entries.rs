//! Shared entries (spec 0235, ADR 0025): decisions, plans and ideas a person keeps, for another
//! product (Laelaps) to read and to keep a working copy of.
//!
//! - `POST /v1/entries`, `PATCH /v1/entries/{id}`, `POST /v1/entries/{id}/retire`: writes, as the
//!   caller. The author is always the caller; no field names one.
//! - `GET /v1/entries/{id}`, `GET /v1/entries`, `GET /v1/entries/changes`: reads.
//!
//! These routes and `/mcp` are the only ones a personal token opens (`auth::personal_token`).
//! An entry is a company document (`ko_files::entries`): the Vault shows, edits and erases it,
//! and every such change is in the change list. No model reads an entry by itself.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{NaiveDate, SecondsFormat, Utc};
use ko_files::{
    DocError, EntryChange, EntryFilter, EntryKind, EntryRow, EntrySaved, EntryState, EntryView,
    Files, ItemId, MAX_ENTRY_NAME_CHARS, MAX_ENTRY_TEXT_BYTES, NewEntry, Saved,
};
use ko_graph::View;
use ko_kernel::PersonId;
use ko_store::Ref;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::ApiError;
use crate::files::{follow_up, person_name, stored_bytes};
use crate::routes::spawn_worker;
use crate::views::parse_id;
use crate::{ApiExtras, ApiState, audit, quota};

type ApiResult<T> = Result<T, ApiError>;

const MAX_URL_CHARS: usize = 2000;
const DEFAULT_LIST: usize = 50;
const MAX_LIST: usize = 100;

// ---------------------------------------------------------------- fields

fn line(what: &str, raw: &str) -> ApiResult<String> {
    let s = raw.trim();
    let n = s.chars().count();
    if n == 0 || n > MAX_ENTRY_NAME_CHARS || s.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!(
            "{what} must be one line of 1 to {MAX_ENTRY_NAME_CHARS} characters"
        )));
    }
    Ok(s.to_owned())
}

fn text(raw: String) -> ApiResult<String> {
    if raw.trim().is_empty() {
        return Err(ApiError::bad_request("text must not be empty"));
    }
    if raw.len() > MAX_ENTRY_TEXT_BYTES {
        return Err(ApiError::bad_request("text is longer than 64 KiB"));
    }
    Ok(raw)
}

fn kind(raw: &str) -> ApiResult<EntryKind> {
    EntryKind::parse(raw)
        .ok_or_else(|| ApiError::bad_request("kind must be decision, plan or idea"))
}

fn date(raw: &str) -> ApiResult<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        // `%Y` also reads years of other lengths and signs; the answer is always ten characters.
        .filter(|d| d.format("%Y-%m-%d").to_string() == raw)
        .ok_or_else(|| ApiError::bad_request("date must be a day like 2026-12-24"))
}

/// An absolute http(s) address with a host and no user name or password in it.
fn source_url(raw: &str) -> ApiResult<String> {
    let bad = || {
        ApiError::bad_request(
            "source_url must be an http or https address of up to 2000 characters",
        )
    };
    let s = raw.trim();
    if s.chars().count() > MAX_URL_CHARS || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad());
    }
    let url = url::Url::parse(s).map_err(|_| bad())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(bad());
    }
    Ok(s.to_owned())
}

fn limit(raw: Option<usize>, default: usize) -> ApiResult<usize> {
    match raw {
        None => Ok(default),
        Some(n) if (1..=MAX_LIST).contains(&n) => Ok(n),
        Some(_) => Err(ApiError::bad_request("limit must be 1 to 100")),
    }
}

// ---------------------------------------------------------------- rendering

/// Names of people for one answer, each looked up once. A person who was erased has none, and is
/// shown as `null`.
struct People<'a> {
    auth: &'a Authed,
    view: View,
    seen: BTreeMap<PersonId, Value>,
}

impl<'a> People<'a> {
    async fn new(auth: &'a Authed) -> ApiResult<Self> {
        Ok(Self {
            auth,
            view: auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?,
            seen: BTreeMap::new(),
        })
    }

    async fn show(&mut self, id: Option<PersonId>) -> ApiResult<Value> {
        let Some(id) = id else {
            return Ok(Value::Null);
        };
        if let Some(v) = self.seen.get(&id) {
            return Ok(v.clone());
        }
        let system = self.auth.rt.system_ctx();
        let v = if self
            .auth
            .rt
            .graph
            .person_standing(&system, id)
            .await?
            .erased
        {
            Value::Null
        } else {
            json!({ "id": id, "name": person_name(&self.view, id).await })
        };
        self.seen.insert(id, v.clone());
        Ok(v)
    }

    async fn entry(&mut self, e: &EntryView) -> ApiResult<Value> {
        let at = |t: chrono::DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Millis, true);
        Ok(json!({
            "id": e.item.id,
            "rev": e.info.rev,
            "state": e.info.state.as_str(),
            "kind": e.info.kind.as_str(),
            "project": e.info.project,
            "title": e.item.title,
            "text": e.text,
            "date": e.info.date.format("%Y-%m-%d").to_string(),
            "source_url": e.info.source_url,
            "author": self.show(Some(e.item.uploader)).await?,
            "created_at": at(e.item.uploaded_at),
            "updated_at": at(e.info.changed_at),
            "updated_by": self.show(e.info.changed_by).await?,
            "version": e.version,
            "replaces": e.info.replaces,
            "replaced_by": e.info.replaced_by,
            "can_edit": e.editable,
        }))
    }
}

async fn current(auth: &Authed, files: &Files, id: ItemId) -> ApiResult<Value> {
    let entry = files.entry(&auth.ctx(), id).await?;
    People::new(auth).await?.entry(&entry).await
}

/// The answer to a refused change. A 409 about the entry's own state carries the entry as it is
/// now in `current`, so the caller can show both versions.
async fn refused(auth: &Authed, files: &Files, id: ItemId, e: DocError) -> ApiResult<Response> {
    let with_current = matches!(e, DocError::RevConflict | DocError::EntryNotActive);
    let e = ApiError::from(e);
    if !with_current {
        return Err(e);
    }
    let mut body = e.body();
    body["current"] = current(auth, files, id).await?;
    Ok((e.status, Json(body)).into_response())
}

// ---------------------------------------------------------------- writes

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBody {
    #[serde(default)]
    id: Option<String>,
    kind: String,
    project: String,
    title: String,
    text: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    replaces: Option<String>,
}

/// What a write still needs once it is stored: the follow-up of the text it replaced, and the
/// audit entry (ids, sizes and the state; never the title, project or text). The queue is worked
/// in the background: nothing the caller reads back waits for it.
async fn finish(state: &ApiState, auth: &Authed, saved: &Saved, action: &str) -> ApiResult<()> {
    follow_up(state, auth, saved).await?;
    let info = saved.item.entry.as_ref();
    audit::record(
        auth,
        action,
        json!({
            "item": saved.item.id, "size": saved.item.size, "version": saved.version,
            "rev": info.map(|i| i.rev), "state": info.map(|i| i.state.as_str()),
            "replaces": info.and_then(|i| i.replaces),
        }),
    )
    .await?;
    spawn_worker(state);
    Ok(())
}

/// `POST /v1/entries`: saves an entry. 201 with it; 200 with the stored one when the caller
/// already saved an entry under `id` (a save sent twice).
pub async fn create(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    ApiJson(body): ApiJson<NewBody>,
) -> ApiResult<Response> {
    auth.refuse_if_erased().await?;
    let now = Utc::now();
    let new = NewEntry {
        id: body.id.as_deref().map(id_field).transpose()?,
        kind: kind(&body.kind)?,
        project: line("project", &body.project)?,
        title: line("title", &body.title)?,
        text: text(body.text)?,
        date: match body.date.as_deref() {
            Some(d) => date(d)?,
            None => now.date_naive(),
        },
        source_url: body.source_url.as_deref().map(source_url).transpose()?,
        replaces: body.replaces.as_deref().map(parse_id).transpose()?,
        now,
    };
    let files = auth.rt.files()?;
    let stored = stored_bytes(&auth, files).await?;
    quota::enforce_storage(&extras, stored, new.text.len() as u64)?;
    let replaces = new.replaces;
    let (status, id) = match files.create_entry(&auth.ctx(), new).await {
        Ok(EntrySaved::Created(saved)) => {
            finish(&state, &auth, &saved, "create_entry").await?;
            (StatusCode::CREATED, saved.item.id)
        }
        Ok(EntrySaved::Already(id)) => (StatusCode::OK, id),
        Err(e) => {
            return match replaces {
                Some(old) => refused(&auth, files, old, e).await,
                None => Err(e.into()),
            };
        }
    };
    Ok((status, Json(current(&auth, files, id).await?)).into_response())
}

/// The caller's own id for a new entry: any UUID but the nil one.
fn id_field(raw: &str) -> ApiResult<ItemId> {
    uuid::Uuid::parse_str(raw)
        .ok()
        .filter(|u| !u.is_nil())
        .map(|u| ItemId::from(ko_kernel::NodeId::from_uuid(u)))
        .ok_or_else(|| ApiError::bad_request("id must be a UUID"))
}

/// A field that may be absent, `null` or a value.
fn nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    base_rev: u64,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    source_url: Option<Option<String>>,
}

/// `PATCH /v1/entries/{id}`: changes the fields given. 200 with the entry; one that would change
/// nothing writes nothing. 409 `rev_conflict` when `base_rev` is not its current `rev`.
pub async fn update(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<UpdateBody>,
) -> ApiResult<Response> {
    auth.refuse_if_erased().await?;
    let id: ItemId = parse_id(&id)?;
    let change = EntryChange {
        kind: body.kind.as_deref().map(kind).transpose()?,
        project: body
            .project
            .as_deref()
            .map(|p| line("project", p))
            .transpose()?,
        title: body
            .title
            .as_deref()
            .map(|t| line("title", t))
            .transpose()?,
        text: body.text.map(text).transpose()?,
        date: body.date.as_deref().map(date).transpose()?,
        source_url: match body.source_url {
            None => None,
            Some(None) => Some(None),
            Some(Some(u)) => Some(Some(source_url(&u)?)),
        },
    };
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    // One the caller cannot read is a 404 before anything else is said about it.
    files.entry(&ctx, id).await?;
    if let Some(t) = &change.text {
        let stored = stored_bytes(&auth, files).await?;
        quota::enforce_storage(&extras, stored, t.len() as u64)?;
    }
    match files
        .update_entry(&ctx, id, body.base_rev, change, Utc::now())
        .await
    {
        Ok(Some(saved)) => finish(&state, &auth, &saved, "update_entry").await?,
        Ok(None) => {}
        Err(e) => return refused(&auth, files, id, e).await,
    }
    Ok(Json(current(&auth, files, id).await?).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetireBody {
    base_rev: u64,
}

/// `POST /v1/entries/{id}/retire`: the entry no longer stands; it stays readable. 200 with it,
/// also when it was retired already.
pub async fn retire(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<RetireBody>,
) -> ApiResult<Response> {
    auth.refuse_if_erased().await?;
    let id: ItemId = parse_id(&id)?;
    let files = auth.rt.files()?;
    match files
        .retire_entry(&auth.ctx(), id, body.base_rev, Utc::now())
        .await
    {
        Ok(Some(saved)) => finish(&state, &auth, &saved, "retire_entry").await?,
        Ok(None) => {}
        Err(e) => return refused(&auth, files, id, e).await,
    }
    Ok(Json(current(&auth, files, id).await?).into_response())
}

// ---------------------------------------------------------------- reads

/// `GET /v1/entries/{id}`. A document that is not an entry is a 404.
pub async fn get(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id: ItemId = parse_id(&id)?;
    let files = auth.rt.files()?;
    Ok(Json(current(&auth, files, id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    before: Option<u64>,
}

/// `GET /v1/entries`: last changed first. `state` is `active` unless given (`all` for every one).
/// `next` is what to pass as `before` for the following page, or null on the last.
pub async fn list(auth: Authed, ApiQuery(q): ApiQuery<ListQuery>) -> ApiResult<Json<Value>> {
    let filter = EntryFilter {
        project: q.project.map(|p| p.trim().to_owned()),
        kind: q.kind.as_deref().map(kind).transpose()?,
        state: match q.state.as_deref() {
            None => Some(EntryState::Active),
            Some("all") => None,
            Some(s) => Some(EntryState::parse(s).ok_or_else(|| {
                ApiError::bad_request("state must be active, retired, replaced or all")
            })?),
        },
        before: q.before,
    };
    let files = auth.rt.files()?;
    let (found, next) = files
        .entries(&auth.ctx(), &filter, limit(q.limit, DEFAULT_LIST)?)
        .await?;
    let mut people = People::new(&auth).await?;
    let mut entries = Vec::with_capacity(found.len());
    for e in &found {
        entries.push(people.entry(e).await?);
    }
    Ok(Json(json!({ "entries": entries, "next": next })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangesQuery {
    #[serde(default)]
    since: u64,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /v1/entries/changes?since=`: every entry changed after `since`, oldest change first, once
/// each and as it is now, in every state; an erased one is its id, `rev` and `state` only. The
/// caller keeps `next` and sends it as `since`. 409 `cursor_ahead` for a `since` this workspace
/// never gave.
pub async fn changes(auth: Authed, ApiQuery(q): ApiQuery<ChangesQuery>) -> ApiResult<Json<Value>> {
    let files = auth.rt.files()?;
    let page = files
        .entry_changes(&auth.ctx(), q.since, limit(q.limit, MAX_LIST)?)
        .await?;
    let mut people = People::new(&auth).await?;
    let mut entries = Vec::with_capacity(page.rows.len());
    for row in &page.rows {
        entries.push(match row {
            EntryRow::Live(e) => people.entry(e).await?,
            EntryRow::Erased { id, rev } => json!({ "id": id, "rev": rev, "state": "erased" }),
        });
    }
    Ok(Json(json!({
        "workspace": { "slug": auth.rt.tenant.slug, "name": auth.rt.tenant.name },
        "me": people.show(Some(auth.identity.person)).await?,
        "entries": entries,
        "next": page.next,
        "more": page.more,
    })))
}
