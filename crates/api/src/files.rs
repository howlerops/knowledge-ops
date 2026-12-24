//! The upload vault over HTTP (spec 0052): upload, list, read, download, perceptions, sharing,
//! labels and erasure of files, and their attachment to interviews, chats and conflicts.
//!
//! Thin: every operation is a `ko-files` / runtime call made as the caller, so the graph
//! decides who may read what. An item the caller may not read is a 404 everywhere, never a
//! 403, so existence does not leak. Every route that changes something leaves an audit entry
//! of ids, sizes and counts, never a file name or any content.
//!
//! The upload route is ordered for safety like the voice route: who (the token), the
//! declared size against the limit and the tenant's storage quota, and only then is the body
//! read, bounded again while it streams.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ko_files::{
    Attachments, CHUNK_BYTES, ContentReader, DocError, DocKind, DocState, Extraction, FileGroup,
    FilePos, FileQuery, FileSort, Files, FilesError, Item, ItemFilter, ItemId, Match,
    MediaSettings, NewDocument, NewUpload, Origin, PART_BYTES, PerceptionScope, Placement,
    PlacementKind, ReadState, Saved, SearchIn, Target, ThreadId, TurnId, TypeTerm, Upload,
    UploadError, UploadId, UploadState,
};
use ko_graph::{ROLE_ADMIN, View};
use ko_kernel::{
    Cause, Claim, ClaimId, ClaimStatus, ConflictId, DERIVED_FROM, Interview, InterviewId, Label,
    LabelSet, NodeId, Person, PersonId, Team,
};
use ko_policy::{Action, Resource};
use ko_store::Ref;
use ko_worker::Job;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::audit;
use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::{ApiError, too_large_file};
use crate::quota;
use crate::routes::{settle, work_state};
use crate::views::parse_id;
use crate::{ApiExtras, ApiState};
use sha2::Digest as _;

type ApiResult<T> = Result<T, ApiError>;

/// Room for the multipart framing around a file at the size limit.
const FRAMING_SLACK: usize = 256 * 1024;
/// The body cap of the upload route itself. The per-tenant limit (`Files::limits`) is enforced
/// exactly, in the handler; this only bounds what a request may ever make the server read.
pub(crate) const UPLOAD_HARD_CAP: usize = 128 * 1024 * 1024;
const MAX_FIELD_BYTES: usize = 8 * 1024;
const MAX_FIELDS: usize = 16;
const MAX_PERCEPTION_BYTES: usize = 16 * 1024;
const PAGE: usize = 50;
const MAX_PAGE: usize = 200;
const MAX_CLAIMS: usize = 50;
/// Files that may be attached to one question.
pub(crate) const MAX_ATTACHMENTS_PER_ASK: usize = 10;

pub(crate) fn upload_limit_layer() -> DefaultBodyLimit {
    DefaultBodyLimit::max(UPLOAD_HARD_CAP)
}

// ---------------------------------------------------------------- renderings

pub(crate) fn placement_str(p: &Placement) -> String {
    match p {
        Placement::Personal => "personal".to_owned(),
        Placement::Team(t) => format!("team:{t}"),
        Placement::Company => "company".to_owned(),
        Placement::Interview(i) => format!("interview:{i}"),
        Placement::Thread(t) => format!("thread:{t}"),
    }
}

fn kind_str(p: &Placement) -> &'static str {
    match p.kind() {
        PlacementKind::Personal => "personal",
        PlacementKind::Team => "team",
        PlacementKind::Company => "company",
        PlacementKind::Interview => "interview",
        PlacementKind::Thread => "thread",
    }
}

fn parse_placement(raw: &str) -> ApiResult<Placement> {
    let raw = raw.trim();
    let bad = || {
        ApiError::bad_request(
            "placement must be personal, company, team:<id>, interview:<id> or thread:<id>",
        )
    };
    match raw.split_once(':') {
        None => match raw {
            "personal" => Ok(Placement::Personal),
            "company" => Ok(Placement::Company),
            _ => Err(bad()),
        },
        Some(("team", id)) => Ok(Placement::Team(id.parse().map_err(|_| bad())?)),
        Some(("interview", id)) => Ok(Placement::Interview(id.parse().map_err(|_| bad())?)),
        Some(("thread", id)) => Ok(Placement::Thread(id.parse().map_err(|_| bad())?)),
        Some(_) => Err(bad()),
    }
}

fn parse_scope(raw: &str) -> ApiResult<PerceptionScope> {
    let raw = raw.trim();
    let bad = || ApiError::bad_request("scope must be item, personal, company or team:<id>");
    match raw.split_once(':') {
        None => match raw {
            "" | "item" => Ok(PerceptionScope::Item),
            "personal" => Ok(PerceptionScope::Personal),
            "company" => Ok(PerceptionScope::Company),
            _ => Err(bad()),
        },
        Some(("team", id)) => Ok(PerceptionScope::Team(id.parse().map_err(|_| bad())?)),
        Some(_) => Err(bad()),
    }
}

pub(crate) fn parse_labels(names: &[String]) -> ApiResult<LabelSet> {
    let mut set = LabelSet::empty();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        set.insert(Label::new(name).map_err(|_| ApiError::bad_request("a label is not valid"))?);
    }
    Ok(set)
}

fn extraction_json(e: &Extraction) -> Value {
    match e {
        Extraction::Pending => json!({ "state": "pending" }),
        Extraction::Done { chars, parts } => {
            json!({ "state": "done", "chars": chars, "parts": parts })
        }
        Extraction::None { why } => json!({ "state": "none", "why": why }),
        Extraction::Failed { why } => json!({ "state": "failed", "why": why }),
    }
}

pub(crate) async fn person_name(view: &View, id: PersonId) -> Option<String> {
    view.record::<Person>(id.into())
        .await
        .ok()
        .flatten()
        .map(|p| p.value.display_name.clone())
}

/// An item as the caller sees it. `names` holds display names already looked up.
pub(crate) fn item_json(
    item: &Item,
    me: PersonId,
    names: &BTreeMap<PersonId, Option<String>>,
) -> Value {
    json!({
        "id": item.id,
        "name": item.title,
        "mime": item.mime,
        "size": item.size,
        "uploader": item.uploader,
        "uploader_name": names.get(&item.uploader).cloned().flatten(),
        "mine": item.uploader == me,
        "placement": placement_str(&item.placement),
        "placement_kind": kind_str(&item.placement),
        "labels": item.labels.iter().map(Label::as_str).collect::<Vec<_>>(),
        "extraction": extraction_json(&item.extraction),
        "uploaded_at": item.uploaded_at,
    })
}

/// A short rendering for chips and lists inside other payloads (a turn, an interview).
fn chip_json(item: &Item) -> Value {
    json!({
        "id": item.id, "name": item.title, "mime": item.mime, "size": item.size,
        "extraction": extraction_json(&item.extraction),
    })
}

/// What a target shows of its attachments: the items the reader may read, and how many more
/// are attached that they may not.
pub(crate) fn attachments_json(a: &Attachments) -> Value {
    json!({
        "items": a.items.iter().map(chip_json).collect::<Vec<_>>(),
        "hidden": a.hidden,
    })
}

async fn names_of(view: &View, items: &[Item]) -> BTreeMap<PersonId, Option<String>> {
    let mut out = BTreeMap::new();
    for item in items {
        if let std::collections::btree_map::Entry::Vacant(slot) = out.entry(item.uploader) {
            slot.insert(person_name(view, item.uploader).await);
        }
    }
    out
}

// ---------------------------------------------------------------- upload

fn declared_length(headers: &HeaderMap) -> Option<usize> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
}

/// The bytes the tenant keeps in uploaded files now (erased files count nothing), and the
/// sizes its unfinished uploads in parts declared (spec 0216: an upload counts from the moment
/// it begins, so many open ones cannot pass the limit together; expired ones are swept first).
pub(crate) async fn stored_bytes(auth: &Authed, files: &Files) -> ApiResult<u64> {
    let sys = auth.rt.system_ctx();
    let kept: u64 = files
        .list(&sys, &ItemFilter::default())
        .await?
        .iter()
        .map(|i| i.size)
        .sum();
    let open = files.open_upload_bytes(&sys, Utc::now()).await?;
    Ok(kept.saturating_add(open.declared))
}

/// The 507 of a data volume too full for a file (spec 0216), in plain words.
fn no_space(e: &ko_files::NoSpace) -> ApiError {
    tracing::warn!(
        needed = e.needed,
        available = e.available,
        floor = e.floor,
        "an upload was refused: the data volume is nearly full"
    );
    ApiError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "insufficient_storage",
        ko_files::NO_SPACE_MESSAGE,
    )
}

/// Refuses `incoming` bytes that would leave the data volume under its floor (507).
async fn check_space(files: &Files, auth: &Authed, incoming: u64) -> ApiResult<()> {
    files
        .check_space(&auth.ctx(), incoming)
        .await
        .map_err(|e| no_space(&e))
}

fn multipart_error(e: axum::extract::multipart::MultipartError, limit: usize) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        too_large_file(limit)
    } else {
        ApiError::bad_request("the upload could not be read as a multipart form")
    }
}

struct Form {
    name: String,
    declared: Option<String>,
    bytes: Vec<u8>,
    placement: Placement,
    labels: LabelSet,
}

/// Reads the form. The file is bounded by `limit` while it streams.
async fn read_form(request: Request, limit: usize) -> ApiResult<Form> {
    let mut mp = Multipart::from_request(request, &())
        .await
        .map_err(|_| ApiError::bad_request("the upload is not a valid multipart form"))?;
    let mut file: Option<(String, Option<String>, Vec<u8>)> = None;
    let mut placement: Option<Placement> = None;
    let mut labels = LabelSet::empty();
    let mut fields = 0;
    while let Some(mut field) = mp
        .next_field()
        .await
        .map_err(|e| multipart_error(e, limit))?
    {
        fields += 1;
        if fields > MAX_FIELDS {
            return Err(ApiError::bad_request("the form has too many fields"));
        }
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" => {
                if file.is_some() {
                    return Err(ApiError::bad_request("send one file per upload"));
                }
                let filename = field.file_name().unwrap_or("untitled").to_owned();
                let declared = field.content_type().map(str::to_owned);
                let mut bytes = Vec::new();
                while let Some(chunk) =
                    field.chunk().await.map_err(|e| multipart_error(e, limit))?
                {
                    if bytes.len() + chunk.len() > limit {
                        return Err(too_large_file(limit));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                file = Some((filename, declared, bytes));
            }
            "placement" | "labels" => {
                let mut text = Vec::new();
                while let Some(chunk) =
                    field.chunk().await.map_err(|e| multipart_error(e, limit))?
                {
                    if text.len() + chunk.len() > MAX_FIELD_BYTES {
                        return Err(ApiError::bad_request("a form field is too long"));
                    }
                    text.extend_from_slice(&chunk);
                }
                let text = String::from_utf8(text)
                    .map_err(|_| ApiError::bad_request("a form field is not text"))?;
                if name == "placement" {
                    placement = Some(parse_placement(&text)?);
                } else {
                    // Comma separated, or a JSON array of names.
                    let names: Vec<String> = match serde_json::from_str::<Vec<String>>(&text) {
                        Ok(list) => list,
                        Err(_) => text.split(',').map(str::to_owned).collect(),
                    };
                    labels = parse_labels(&names)?;
                }
            }
            // Unknown fields are skipped (and not buffered).
            _ => {}
        }
    }
    let (name, declared, bytes) = file.ok_or_else(|| {
        ApiError::bad_request("the form has no `file` field with the file to upload")
    })?;
    Ok(Form {
        name,
        declared,
        bytes,
        // Least surprise: a file is only yours until you share it.
        placement: placement.unwrap_or(Placement::Personal),
        labels,
    })
}

/// `POST /v1/files`: multipart with `file`, `placement` (default `personal`) and optional
/// `labels`. 201 with the item; 200 with `duplicate: true` when the same bytes are already in
/// that place.
pub async fn upload(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    request: Request,
) -> ApiResult<(StatusCode, Json<Value>)> {
    // 0. An erased person saves nothing (403, before a byte is read; spec 0189).
    auth.refuse_if_erased().await?;
    // 1. Is there a vault at all (501), and what is its limit.
    let files = auth.rt.files()?;
    let limit = files.limits().max_bytes;

    // 2. The type of the request (415), then the declared size (413) and the quota (429),
    //    all before one byte of the body is read.
    let is_multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim()
                .to_ascii_lowercase()
                .starts_with("multipart/form-data")
        });
    if !is_multipart {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "send the file as multipart/form-data with a `file` field",
        ));
    }
    let declared = declared_length(request.headers());
    if declared.is_some_and(|n| n > limit.saturating_add(FRAMING_SLACK)) {
        return Err(too_large_file(limit));
    }
    let stored = stored_bytes(&auth, files).await?;
    quota::enforce_storage(&extras, stored, 0)?;
    if extras.quotas.storage_bytes.is_some()
        && let Some(n) = declared
    {
        // The body is at least as large as the file inside it.
        quota::enforce_storage(&extras, stored, n.saturating_sub(FRAMING_SLACK) as u64)?;
    }
    // The data volume (507, spec 0216): the file is held in memory and then written sealed, so
    // its size must fit above the floor. Checked on the declared size now and the real one
    // after the body.
    if let Some(n) = declared {
        check_space(files, &auth, n.saturating_sub(FRAMING_SLACK) as u64).await?;
    }

    // 3. Only now the body, bounded again as it streams.
    let form = read_form(request, limit).await?;
    let ctx = auth.ctx();
    let upload = Upload {
        name: form.name,
        declared_mime: form.declared,
        bytes: form.bytes,
        placement: form.placement,
        labels: form.labels,
        now: Utc::now(),
    };
    let uploaded = store_upload(&auth, &extras, files, stored, upload).await?;
    // With an inline worker the file's text is read before the caller answers.
    settle(&state).await;
    let work = work_state(&state, auth.identity.tenant).await;
    let item = files.get(&ctx, uploaded.item.id).await?;
    audit_upload(&auth, &item, uploaded.duplicate, None).await?;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, std::slice::from_ref(&item)).await;
    let mut body = item_json(&item, auth.identity.person, &names);
    body["duplicate"] = json!(uploaded.duplicate);
    // Whether the file's text is already read, or the job that reads it is still waiting.
    body["work"] = json!(work);
    let status = if uploaded.duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(body)))
}

/// Stores the bytes of an upload as the caller, once its size is known: the storage quota (429)
/// and the data volume (507) on the real size, then the write and its extraction job
/// (`TenantRuntime::upload_file`, so perception runs as for any upload). `stored` is
/// [`stored_bytes`] read before the body. Shared by `POST /v1/files` and MCP `save_image`.
pub(crate) async fn store_upload(
    auth: &Authed,
    extras: &ApiExtras,
    files: &Files,
    stored: u64,
    upload: Upload,
) -> ApiResult<ko_files::Uploaded> {
    quota::enforce_storage(extras, stored, upload.bytes.len() as u64)?;
    check_space(files, auth, upload.bytes.len() as u64).await?;
    let ctx = auth.ctx();
    // The write is one commit; a lost race stored nothing and dropped the bytes it had put in
    // the vault, so the whole upload is run again. Each run reads the places, the caller's
    // right to write there and the labels again, and looks for the same bytes again (an
    // identical upload that landed meanwhile makes this one a duplicate, not a second file).
    // Metering and the extraction job come after the commit, once. The files engine already
    // tries 4 times, so the route's bound is the total divided by that.
    crate::retry::retrying(crate::retry::outer(4), || {
        auth.rt.upload_file(&ctx, upload.clone())
    })
    .await
}

/// The audit entry of an upload: ids and sizes, never the name or the bytes. `tool` names the
/// MCP tool when the upload came over MCP.
pub(crate) async fn audit_upload(
    auth: &Authed,
    item: &Item,
    duplicate: bool,
    tool: Option<&str>,
) -> ApiResult<()> {
    let detail = json!({
        "item": item.id, "size": item.size,
        "placement": kind_str(&item.placement), "duplicate": duplicate,
    });
    audit_maybe_mcp(auth, "upload_file", item.id, detail, tool).await
}

/// An audit entry; over MCP it also says `via: "mcp"` and the tool, and its ledger line names
/// the tool and the item (ids and codes only).
pub(crate) async fn audit_maybe_mcp(
    auth: &Authed,
    action: &str,
    item: ItemId,
    mut detail: Value,
    tool: Option<&str>,
) -> ApiResult<()> {
    match tool {
        None => audit::record(auth, action, detail).await,
        Some(tool) => {
            detail["via"] = json!("mcp");
            detail["tool"] = json!(tool);
            audit::record_noted(auth, action, &format!("mcp {tool} {item}"), detail).await
        }
    }
}

// ---------------------------------------------------------------- list and read

#[derive(Deserialize)]
pub struct ListParams {
    /// `personal`, `team`, `company`, `interview` or `thread`.
    #[serde(default)]
    placement: Option<String>,
    /// Text to find: part of a file name, or words of a file's text (see `in`).
    #[serde(default)]
    q: Option<String>,
    /// `mine` (added by the caller) or `others` (shared with the caller).
    #[serde(default)]
    owner: Option<String>,
    /// What kind of file, any of several: a comma-separated list of the groups `pdf`,
    /// `documents`, `spreadsheets`, `images`, `audio` and `other`, or (as before) a media type
    /// prefix such as `application/pdf` or `audio/`. A file matching any term is listed.
    #[serde(default, rename = "type")]
    mime: Option<String>,
    /// Only files added at or after this time (RFC 3339).
    #[serde(default)]
    since: Option<String>,
    /// Only files added before this time (RFC 3339).
    #[serde(default)]
    until: Option<String>,
    /// `ready`, `reading` or `failed`.
    #[serde(default)]
    status: Option<String>,
    /// `newest` (the default), `oldest`, `name` or `size` (largest first).
    #[serde(default)]
    sort: Option<String>,
    /// What `q` looks at: `name`, `content` or `all` (the default).
    #[serde(default, rename = "in")]
    search_in: Option<String>,
    /// Only documents made from this thread (the answer they were saved from). A thread the
    /// caller cannot read gives an empty list, as for a thread nothing was made from.
    #[serde(default)]
    origin_thread: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

fn parse_kind(raw: &str) -> ApiResult<PlacementKind> {
    Ok(match raw {
        "personal" => PlacementKind::Personal,
        "team" => PlacementKind::Team,
        "company" => PlacementKind::Company,
        "interview" => PlacementKind::Interview,
        "thread" => PlacementKind::Thread,
        _ => {
            return Err(ApiError::bad_request(
                "placement must be personal, team, company, interview or thread",
            ));
        }
    })
}

// ---- type groups, status, sort and paging positions

fn parse_types(raw: &str) -> ApiResult<Vec<TypeTerm>> {
    let mut out = Vec::new();
    for term in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        out.push(match FileGroup::parse(term) {
            Some(g) => TypeTerm::Group(g),
            // A media type prefix, as the parameter has always taken.
            None if term.contains('/') => TypeTerm::Prefix(term.to_owned()),
            None => {
                return Err(ApiError::bad_request(
                    "type must be a list of pdf, documents, spreadsheets, images, audio or other",
                ));
            }
        });
    }
    Ok(out)
}

fn parse_status(raw: &str) -> ApiResult<ReadState> {
    match raw {
        "ready" => Ok(ReadState::Done),
        "reading" => Ok(ReadState::Waiting),
        "failed" => Ok(ReadState::Failed),
        _ => Err(ApiError::bad_request(
            "status must be ready, reading or failed",
        )),
    }
}

fn parse_time(raw: &str, what: &str) -> ApiResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| {
            ApiError::bad_request(format!(
                "{what} must be a time such as 2026-12-01T00:00:00Z"
            ))
        })
}

fn parse_sort(raw: &str) -> ApiResult<FileSort> {
    Ok(match raw {
        "newest" => FileSort::Newest,
        "oldest" => FileSort::Oldest,
        "name" => FileSort::Name,
        "size" => FileSort::Size,
        _ => {
            return Err(ApiError::bad_request(
                "sort must be newest, oldest, name or size",
            ));
        }
    })
}

fn sort_tag(sort: FileSort) -> &'static str {
    match sort {
        FileSort::Newest => "newest",
        FileSort::Oldest => "oldest",
        FileSort::Name => "name",
        FileSort::Size => "size",
    }
}

fn parse_search_in(raw: &str) -> ApiResult<SearchIn> {
    Ok(match raw {
        "all" => SearchIn::All,
        "name" => SearchIn::Name,
        "content" => SearchIn::Content,
        _ => return Err(ApiError::bad_request("in must be name, content or all")),
    })
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

/// The position after which the next page starts. The default order keeps the original
/// `<micros>_<id>` form; the others say which order they belong to. (Unchanged by spec 0194:
/// a cursor handed out before it still works.)
fn cursor_of(i: &Item, sort: FileSort) -> String {
    let p = FilePos::of(i, sort);
    match sort {
        FileSort::Newest => format!("{}_{}", p.micros, p.id),
        FileSort::Oldest => format!("oldest:{}_{}", p.micros, p.id),
        FileSort::Name => format!("name:{}_{}", hex(&p.name), p.id),
        FileSort::Size => format!("size:{}_{}", p.size, p.id),
    }
}

fn parse_cursor(raw: &str, sort: FileSort) -> ApiResult<FilePos> {
    let bad = || ApiError::bad_request("the cursor is not valid");
    let (tag, rest) = match raw.split_once(':') {
        Some((tag, rest)) => (tag, rest),
        None => ("newest", raw),
    };
    if tag != sort_tag(sort) {
        return Err(ApiError::bad_request(
            "the cursor belongs to a different sort order",
        ));
    }
    let (key, id) = rest.split_once('_').ok_or_else(bad)?;
    let id: ItemId = id.parse().map_err(|_| bad())?;
    let mut pos = FilePos {
        micros: 0,
        name: String::new(),
        size: 0,
        id,
    };
    match sort {
        FileSort::Newest | FileSort::Oldest => pos.micros = key.parse().map_err(|_| bad())?,
        FileSort::Name => pos.name = unhex(key).ok_or_else(bad)?,
        FileSort::Size => pos.size = key.parse().map_err(|_| bad())?,
    }
    Ok(pos)
}

/// `GET /v1/files?placement=&q=&in=&owner=&type=&since=&until=&status=&sort=&origin_thread=&cursor=&limit=`:
/// the items the caller can read that match every filter, in the chosen order (newest first by
/// default), paged. `next_cursor` is present when more follow; `total` is how many match, before
/// paging. Only items the caller can read are ever looked at, so neither the list nor `total`
/// says anything about a file they may not read.
///
/// `q` matches a part of the file name (`in=name`), every word of the file's extracted text
/// (`in=content`) or either (`in=all`, the default). With `q`, each item carries
/// `match: {in: "name"|"content", snippet}` (`snippet` only for a content hit, cut from the text
/// as it is now). The filters, the order, the cursor and `total` are answered by `ko-files`
/// from its catalog: a page reads its own records, not every file's (spec 0194).
///
/// Every row carries `kind`, `version`, `editable` and `origin` (`{thread, message}` or `null`),
/// as `GET /v1/files/{id}` does; `origin_thread=<thread id>` lists the documents made from that
/// thread (spec 0211). The origin is given only for a thread the caller can read.
pub async fn list(auth: Authed, ApiQuery(p): ApiQuery<ListParams>) -> ApiResult<Json<Value>> {
    let files = auth.rt.files()?;
    let me = auth.identity.person;
    let mut query = FileQuery::default();
    if let Some(k) = p.placement.as_deref().filter(|s| !s.is_empty()) {
        query.placement = Some(parse_kind(k)?);
    }
    query.text = p.q.clone().filter(|q| !q.trim().is_empty());
    query.search_in = match p.search_in.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => parse_search_in(s)?,
        None => SearchIn::All,
    };
    query.types = parse_types(p.mime.as_deref().unwrap_or(""))?;
    match p.owner.as_deref().unwrap_or("") {
        "" => {}
        "mine" => query.uploader = Some(me),
        "others" => query.not_uploader = Some(me),
        _ => return Err(ApiError::bad_request("owner must be mine or others")),
    }
    query.since = match p.since.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_time(s, "since")?),
        None => None,
    };
    query.until = match p.until.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_time(s, "until")?),
        None => None,
    };
    query.status = match p.status.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_status(s)?),
        None => None,
    };
    query.sort = match p.sort.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => parse_sort(s)?,
        None => FileSort::Newest,
    };
    query.origin_thread = match p.origin_thread.as_deref().filter(|s| !s.is_empty()) {
        Some(t) => Some(parse_id::<ThreadId>(t)?),
        None => None,
    };
    query.limit = p.limit.unwrap_or(PAGE).clamp(1, MAX_PAGE);
    query.after = match p.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => Some(parse_cursor(c, query.sort)?),
        None => None,
    };
    let ctx = auth.ctx();
    let page = files.search(&ctx, &query).await?;
    let items: Vec<Item> = page.hits.iter().map(|h| h.item.clone()).collect();
    let next = if page.more {
        items.last().map(|i| cursor_of(i, query.sort))
    } else {
        None
    };
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, &items).await;
    let rows: Vec<Value> = page
        .hits
        .iter()
        .map(|h| {
            let mut row = item_json(&h.item, me, &names);
            add_doc_fields(&mut row, &h.doc);
            match &h.matched {
                Some(Match::Name) => row["match"] = json!({ "in": "name" }),
                Some(Match::Content { snippet }) => {
                    row["match"] = json!({ "in": "content", "snippet": snippet });
                    // A video's snippet starts with the time it was said (spec 0214).
                    if h.item.mime.starts_with("video/")
                        && let Some((at_ms, _)) = ko_files::parse_marker(snippet)
                    {
                        row["match"]["at_ms"] = json!(at_ms);
                    }
                }
                None => {}
            }
            row
        })
        .collect();
    Ok(Json(json!({
        "items": rows,
        "next_cursor": next,
        "total": page.total,
    })))
}

/// Where an item is attached, limited to targets the caller can read.
async fn attached_to(auth: &Authed, view: &View, item: ItemId) -> ApiResult<Vec<Value>> {
    let sys = auth.rt.system_ctx();
    let store = auth.rt.graph.system_store(&sys)?;
    let at = Ref::main();
    let mut out: Vec<Value> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    // The attachment edge is the vault's own (`ko-files` keeps no listing by item).
    for e in store
        .edges_from(&sys, &at, item.into(), Some("attached_to"))
        .await?
    {
        let Some(node) = view.node(e.to).await? else {
            continue;
        };
        let node = node.into_inner();
        // A turn is shown as the conversation it is in.
        let (target, node) = if node.ty.as_str() == "Turn" {
            let thread = node
                .props
                .get("thread")
                .and_then(|v| serde_json::from_value::<NodeId>(v.clone()).ok());
            match thread {
                Some(t) => match view.node(t).await? {
                    Some(n) => (t, n.into_inner()),
                    None => continue,
                },
                None => continue,
            }
        } else {
            (e.to, node)
        };
        if !seen.insert(target) {
            continue;
        }
        let text = |k: &str| node.props.get(k).and_then(Value::as_str).map(str::to_owned);
        out.push(match node.ty.as_str() {
            "Thread" => json!({ "kind": "thread", "id": target, "label": text("title") }),
            "Interview" => json!({ "kind": "interview", "id": target, "label": text("topic") }),
            "Conflict" => json!({ "kind": "conflict", "id": target, "label": text("summary") }),
            _ => continue,
        });
    }
    Ok(out)
}

/// Who can see an item, in plain words.
async fn visibility(view: &View, item: &Item, uploader_name: Option<&str>, me: PersonId) -> Value {
    let who = if item.uploader == me {
        "Only you".to_owned()
    } else {
        format!(
            "Only {}",
            uploader_name.unwrap_or("the person who added it")
        )
    };
    let audience = match &item.placement {
        Placement::Personal => who,
        Placement::Team(t) => {
            let name = view
                .record::<Team>((*t).into())
                .await
                .ok()
                .flatten()
                .map(|t| t.value.name.clone());
            match name {
                Some(n) => format!("People in the {n} team, and admins"),
                None => "People in one team, and admins".to_owned(),
            }
        }
        Placement::Company => "Everyone in the company".to_owned(),
        Placement::Interview(_) => {
            "Everyone in the company (it was shared in an interview)".to_owned()
        }
        Placement::Thread(_) => "The people in the conversation it was added to".to_owned(),
    };
    let labelled: Vec<&str> = item.labels.iter().map(Label::as_str).collect();
    let summary = if labelled.is_empty() {
        audience.clone()
    } else {
        format!(
            "{audience}, and only those cleared for: {}",
            labelled.join(", ")
        )
    };
    json!({ "kind": kind_str(&item.placement), "summary": summary })
}

/// The claims drawn from the item's text that the caller may read.
async fn knowledge(view: &View, item: &Item) -> ApiResult<Vec<Value>> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for source in &item.sources {
        for (_, node) in view.inn((*source).into(), Some(DERIVED_FROM)).await? {
            let Some(claim) = view.record::<Claim>(node.get().id).await? else {
                continue;
            };
            let c = &claim.value;
            if c.status != ClaimStatus::Active || !seen.insert(c.id) {
                continue;
            }
            out.push(json!({
                "id": c.id, "statement": c.statement, "kind": c.kind,
                "probability": c.belief.probability(),
            }));
            if out.len() >= MAX_CLAIMS {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

async fn can_erase(auth: &Authed, view: &View, item: &Item) -> bool {
    if item.uploader == auth.identity.person {
        return true;
    }
    let resource = Resource::of_type("FileItem").with_labels(item.labels.clone());
    auth.rt
        .graph
        .authorizer()
        .authorize(view.principal(), Action::Erase, &resource, ())
        .is_ok()
}

fn is_admin(view: &View) -> bool {
    let p = view.principal();
    p.system || p.roles.contains(ROLE_ADMIN)
}

fn parse_item(raw: &str) -> ApiResult<ItemId> {
    parse_id(raw)
}

/// `GET /v1/files/{id}`: the item, its extraction state, perceptions, where it is attached
/// (only places the caller can read), who can see it, and the knowledge drawn from it.
pub async fn get(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let me = auth.identity.person;
    let item = files.get(&ctx, id).await?;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, std::slice::from_ref(&item)).await;
    let uploader_name = names.get(&item.uploader).cloned().flatten();

    let mut perceptions = Vec::new();
    for p in files.perceptions(&ctx, id).await? {
        let author_name = match p.author {
            Some(a) => person_name(&view, a).await,
            None => None,
        };
        perceptions.push(json!({
            "id": p.claim, "author": p.author, "author_name": author_name,
            "mine": p.author == Some(me), "text": p.text, "at": p.at,
        }));
    }
    let manage = item.uploader == me || is_admin(&view);
    let mut body = item_json(&item, me, &names);
    body["visibility"] = visibility(&view, &item, uploader_name.as_deref(), me).await;
    body["perceptions"] = json!(perceptions);
    body["attached_to"] = json!(attached_to(&auth, &view, id).await?);
    body["knowledge"] = json!(knowledge(&view, &item).await?);
    body["can_share"] = json!(manage && !matches!(item.placement, Placement::Company));
    body["can_relabel"] = json!(manage);
    body["can_erase"] = json!(can_erase(&auth, &view, &item).await);
    add_doc_fields(&mut body, &files.doc_state(&ctx, id).await?);
    Ok(Json(body))
}

/// `GET /v1/files/{id}/text`: the extracted text, or `null` with the reason there is none.
pub async fn text(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let item = files.get(&ctx, id).await?;
    let text = files.text(&ctx, id).await?;
    let mut body = json!({
        "id": id, "extraction": extraction_json(&item.extraction), "text": text,
    });
    add_doc_fields(&mut body, &files.doc_state(&ctx, id).await?);
    Ok(Json(body))
}

/// A file name that is safe inside a `Content-Disposition` header: ASCII, no quotes,
/// backslashes or control characters.
fn ascii_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' && c != '%' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('_').is_empty() {
        "download".to_owned()
    } else {
        cleaned
    }
}

fn percent_encode(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Deserialize)]
pub struct ContentParams {
    /// A one-time ticket from `POST /v1/files/{id}/download-link` (see `download.rs`).
    #[serde(default)]
    ticket: Option<String>,
}

/// `POST /v1/files/{id}/download-link`: a one-time URL for the file's bytes, for a browser
/// that cannot send the caller's bearer token on a navigation. The caller must be able to read
/// the file now (a hidden file is the same 404 as a missing one); the ticket names nothing
/// the caller could not already fetch, and is read again as them when it is used.
pub async fn download_link(
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let ctx = auth.ctx();
    auth.rt.files()?.get(&ctx, id).await?;
    let ticket = extras
        .tickets
        .issue(auth.identity.tenant, auth.identity.person, id)
        .await
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "download_unavailable",
                "downloads are busy; try again in a minute",
            )
        })?;
    Ok(Json(json!({
        "url": format!("/v1/files/{id}/content?ticket={ticket}"),
        "expires_in_seconds": crate::download::TTL.as_secs(),
    })))
}

/// The caller of a download made with a ticket: the person who asked for it, with their own
/// view of the tenant, like any bearer request.
async fn authed_by_ticket(
    state: &ApiState,
    extras: &ApiExtras,
    ticket: &str,
    item: ItemId,
) -> ApiResult<Authed> {
    use ko_kernel::Actor;
    let (tenant, person) = extras
        .tickets
        .take(ticket, item)
        .await
        .ok_or_else(ApiError::unauthorized)?;
    let rt = state.runtime.tenant(tenant).await?;
    // Spec 0196: a ticket is a credential like any other; an erased person's is refused.
    crate::auth::check_standing(&rt, &crate::Identity { tenant, person }, None).await?;
    let ctx = rt.ctx(Actor::Person(person));
    rt.graph.principal(&ctx, &Ref::main()).await?;
    Ok(Authed {
        identity: crate::Identity { tenant, person },
        rt,
        token_digest: sha2::Sha256::digest(ticket.as_bytes()).into(),
    })
}

/// `GET /v1/files/{id}/content`: the original bytes, as a download that can never run in the
/// app's origin: always an attachment, `nosniff`, the type found from the bytes (never the one
/// the uploader declared), and a sandboxing `Content-Security-Policy`. The caller is a bearer
/// token, a cookie session, or (with no `Authorization` header) a one-time `?ticket=`; all
/// three read the file as the person they stand for, and the response is the same.
///
/// A single byte range (`Range: bytes=a-b`, `a-`, `-n`) is answered 206 with `Content-Range`,
/// so a video player can seek (spec 0214); a range past the end is 416; several ranges, or
/// one that does not parse, get the whole file. Every answer says `Accept-Ranges: bytes`.
pub async fn content(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    headers: HeaderMap,
    auth: Result<Authed, ApiError>,
    ApiQuery(params): ApiQuery<ContentParams>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let id = parse_item(&id)?;
    // An `Authorization` header is bearer authentication and nothing else: a bad token is a
    // 401, never a fall-back to a ticket.
    let auth = match (auth, params.ticket) {
        (Ok(auth), _) => auth,
        (Err(_), Some(ticket)) if !headers.contains_key(header::AUTHORIZATION) => {
            authed_by_ticket(&state, &extras, &ticket, id).await?
        }
        (Err(e), _) => return Err(e),
    };
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    // The access check is made once, here; a video is then read chunk by chunk as it is sent.
    let reader = Arc::new(files.reader(&ctx, id).await?);
    let len = reader.len();
    let item = reader.item().clone();
    let (status, start, end) = match range_of(&headers, len) {
        RangeAsk::Whole => (StatusCode::OK, 0, len),
        RangeAsk::Part(start, end) => (StatusCode::PARTIAL_CONTENT, start, end),
        RangeAsk::Unsatisfiable => (StatusCode::RANGE_NOT_SATISFIABLE, 0, 0),
    };
    let mut response = (status, body_of(reader, start, end)).into_response();
    let h = response.headers_mut();
    let set = |h: &mut HeaderMap, k: header::HeaderName, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(h, header::ACCEPT_RANGES, "bytes");
    set(h, header::CONTENT_LENGTH, &(end - start).to_string());
    match status {
        StatusCode::PARTIAL_CONTENT => set(
            h,
            header::CONTENT_RANGE,
            &format!("bytes {start}-{}/{len}", end - 1),
        ),
        StatusCode::RANGE_NOT_SATISFIABLE => {
            set(h, header::CONTENT_RANGE, &format!("bytes */{len}"));
        }
        _ => {}
    }
    if status != StatusCode::RANGE_NOT_SATISFIABLE {
        set(h, header::CONTENT_TYPE, &item.mime);
    }
    set(
        h,
        header::CONTENT_DISPOSITION,
        &format!(
            "attachment; filename=\"{}\"; filename*=UTF-8''{}",
            ascii_name(&item.title),
            percent_encode(&item.title)
        ),
    );
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(
        h,
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'; style-src 'none'; script-src 'none'",
    );
    set(h, header::CACHE_CONTROL, "private, no-store");
    set(
        h,
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    Ok(response)
}

/// What a `Range` header asks of a body of some length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeAsk {
    /// No range, one this server does not serve (several ranges, another unit) or one that
    /// does not parse: the whole body, as RFC 9110 allows.
    Whole,
    /// Bytes `start..end` (end exclusive, within the body).
    Part(u64, u64),
    /// A range that starts past the end: 416.
    Unsatisfiable,
}

fn range_of(headers: &HeaderMap, len: u64) -> RangeAsk {
    let Some(raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return RangeAsk::Whole;
    };
    let Some(spec) = raw.trim().strip_prefix("bytes=") else {
        return RangeAsk::Whole;
    };
    if spec.contains(',') {
        return RangeAsk::Whole;
    }
    let Some((a, b)) = spec.split_once('-') else {
        return RangeAsk::Whole;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // The last `n` bytes.
        let Ok(n) = b.parse::<u64>() else {
            return RangeAsk::Whole;
        };
        if n == 0 || len == 0 {
            return RangeAsk::Unsatisfiable;
        }
        return RangeAsk::Part(len.saturating_sub(n), len);
    }
    let Ok(start) = a.parse::<u64>() else {
        return RangeAsk::Whole;
    };
    let end = if b.is_empty() {
        len
    } else {
        match b.parse::<u64>() {
            Ok(last) if last >= start => last.saturating_add(1).min(len),
            _ => return RangeAsk::Whole,
        }
    };
    if start >= len {
        return RangeAsk::Unsatisfiable;
    }
    RangeAsk::Part(start, end)
}

/// Bytes `start..end` of the content, read a chunk at a time as the client takes them, so a
/// large video is never whole in memory.
fn body_of(reader: Arc<ContentReader>, start: u64, end: u64) -> axum::body::Body {
    let stream = futures::stream::unfold(start, move |pos| {
        let reader = reader.clone();
        async move {
            if pos >= end {
                return None;
            }
            let to = ((pos / CHUNK_BYTES + 1) * CHUNK_BYTES).min(end);
            match reader.read(pos, to).await {
                Ok(bytes) => Some((Ok(axum::body::Bytes::from(bytes)), to)),
                Err(e) => {
                    tracing::warn!(error = %e, "a file's bytes could not be read while sending");
                    // The client sees a cut-off body, never a wrong one.
                    Some((
                        Err(std::io::Error::other("the file could not be read")),
                        end,
                    ))
                }
            }
        }
    });
    axum::body::Body::from_stream(stream)
}

// ---------------------------------------------------------------- change

#[derive(Deserialize)]
pub struct PerceiveBody {
    text: String,
    #[serde(default)]
    scope: Option<String>,
}

/// `POST /v1/files/{id}/perceptions`: the caller's view of the file. Attributed to them and
/// shown as a view, never as a fact.
pub async fn perceive(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<PerceiveBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let id = parse_item(&id)?;
    if body.text.trim().is_empty() {
        return Err(ApiError::bad_request("your view must not be empty"));
    }
    if body.text.len() > MAX_PERCEPTION_BYTES {
        return Err(ApiError::bad_request("your view is too long"));
    }
    let scope = parse_scope(body.scope.as_deref().unwrap_or("item"))?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let claim = files
        .perceive(&ctx, id, &body.text, scope, Utc::now())
        .await?;
    audit::record(
        &auth,
        "perceive_file",
        json!({ "item": id, "claim": claim, "chars": body.text.chars().count() }),
    )
    .await?;
    settle(&state).await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": claim, "item": id })),
    ))
}

#[derive(Deserialize)]
pub struct ShareBody {
    placement: String,
}

/// `POST /v1/files/{id}/share`: widens who sees the file (a team or the company), never
/// narrows. The uploader or an admin.
pub async fn share(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<ShareBody>,
) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let to = parse_placement(&body.placement)?;
    let ctx = auth.ctx();
    let changed = auth.rt.share_file(&ctx, id, to).await?;
    audit::record(
        &auth,
        "share_file",
        json!({ "item": id, "to": kind_str(&changed.item.placement) }),
    )
    .await?;
    settle(&state).await;
    let files = auth.rt.files()?;
    let item = files.get(&ctx, id).await?;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, std::slice::from_ref(&item)).await;
    Ok(Json(item_json(&item, auth.identity.person, &names)))
}

#[derive(Deserialize)]
pub struct LabelsBody {
    labels: Vec<String>,
}

/// `PUT /v1/files/{id}/labels`: replaces the sensitivity labels. Adding is for the uploader;
/// removing one needs clearance for it.
pub async fn put_labels(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<LabelsBody>,
) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    if body.labels.len() > 32 {
        return Err(ApiError::bad_request("too many labels"));
    }
    let labels = parse_labels(&body.labels)?;
    let ctx = auth.ctx();
    let names: Vec<String> = labels.iter().map(|l| l.as_str().to_owned()).collect();
    let changed = auth.rt.relabel_file(&ctx, id, labels).await?;
    audit::record(
        &auth,
        "relabel_file",
        json!({ "item": id, "labels": names, "changed": changed.commit.is_some() }),
    )
    .await?;
    settle(&state).await;
    // Adding a label the uploader is not cleared for hides the file from them too ("labels
    // only restrict"), so the answer is built from what the change returned, not read back.
    let item = changed.item;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let people = names_of(&view, std::slice::from_ref(&item)).await;
    Ok(Json(item_json(&item, auth.identity.person, &people)))
}

/// `DELETE /v1/files/{id}`: erases the file: its bytes, its text and the claims drawn only
/// from it. The uploader, or an admin who can read it.
pub async fn erase(
    State(state): State<ApiState>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    // Unreadable and missing are the same 404.
    let item = files.get(&ctx, id).await?;
    let erased = auth.rt.erase_file(&ctx, id, Utc::now()).await?;
    audit::record(
        &auth,
        "erase_file",
        json!({
            "item": id, "size": item.size,
            "sources_erased": erased.sources_erased,
            "retracted_claims": erased.retracted_claims.len(),
        }),
    )
    .await?;
    settle(&state).await;
    let purge = crate::admin::purge_of(&auth, &[], &erased.commits).await?;
    Ok(Json(json!({
        "id": id,
        "erased": true,
        "sources_erased": erased.sources_erased,
        "retracted_claims": erased.retracted_claims,
        "purge": purge,
        "purge_days": auth.rt.erasure_purge_days(),
    })))
}

// ---------------------------------------------------------------- documents and versions

/// What one JSON body of a document route may hold: the text (5 MB by default) with room for
/// JSON escaping. Larger text is refused by the handler against `Limits::max_text_bytes`.
const DOC_BODY_CAP: usize = 16 * 1024 * 1024;

/// JSON body for the document routes, which carry whole documents (the usual `ApiJson` stops at
/// 1 MiB). Read only after the caller is known: `Authed` comes first in each handler.
pub struct DocJson<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for DocJson<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::to_bytes(req.into_body(), DOC_BODY_CAP)
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload_too_large",
                    "the request body is too large",
                )
            })?;
        serde_json::from_slice(&bytes)
            .map(DocJson)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))
    }
}

impl From<DocError> for ApiError {
    fn from(e: DocError) -> Self {
        use ko_graph::GraphError;
        use ko_store::StoreError;
        match e {
            DocError::Files(FilesError::Graph(GraphError::Store(StoreError::HeadMoved {
                ..
            }))) => crate::retry::busy(),
            DocError::Files(e) => ApiError::from(e),
            DocError::Conflict { current } => version_conflict(current),
            DocError::NotEditable => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "not_editable",
                "only Markdown, plain text and CSV files can be edited here",
            ),
            DocError::NotReady => ApiError::conflict(
                "not_ready",
                "the file's text has not been read yet; try again in a moment",
            ),
            DocError::BadChart => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_chart",
                "the text of a chart must be a JSON object",
            ),
            DocError::NoteTooLong => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "note_too_long",
                "a note is at most 200 characters",
            ),
            DocError::NoSuchVersion => ApiError::not_found(),
            DocError::VersionGone => ApiError::new(
                StatusCode::GONE,
                "version_gone",
                "that version is no longer kept",
            ),
            DocError::BadOrigin => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unknown_origin",
                "that conversation or message does not exist, or you may not read it",
            ),
            // Shared entries (spec 0235).
            DocError::NotAnEntry => ApiError::not_found(),
            DocError::RevConflict => ApiError::conflict(
                "rev_conflict",
                "the entry changed since you read it; look at it again and save again",
            ),
            DocError::EntryNotActive => ApiError::conflict(
                "entry_not_active",
                "this entry was retired or replaced, so it cannot be changed",
            ),
            DocError::IdTaken => {
                ApiError::conflict("id_taken", "that id is in use; choose another")
            }
            DocError::CursorAhead => ApiError::conflict(
                "cursor_ahead",
                "since is newer than this workspace; start again from 0",
            ),
        }
    }
}

fn version_conflict(current: u32) -> ApiError {
    ApiError::conflict(
        "version_conflict",
        "someone saved a newer version first; read it and save again",
    )
    .with_details(json!({ "current": current }))
}

/// The 409 for a stale `base_version`: the usual error body, and `current` beside `details`.
fn conflict_response(current: u32) -> Response {
    let e = version_conflict(current);
    let mut body = e.body();
    body["current"] = json!(current);
    (StatusCode::CONFLICT, Json(body)).into_response()
}

fn add_doc_fields(body: &mut Value, s: &DocState) {
    body["kind"] = json!(s.kind.map(|k| k.as_str()));
    body["version"] = json!(s.version);
    body["editable"] = json!(s.editable);
    body["origin"] = match s.origin {
        Some(o) => json!({ "thread": o.thread, "message": o.message }),
        None => Value::Null,
    };
}

/// The item as the caller sees it, with its document fields.
async fn doc_item_body(auth: &Authed, files: &Files, item: &Item) -> ApiResult<Value> {
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, std::slice::from_ref(item)).await;
    let mut body = item_json(item, auth.identity.person, &names);
    add_doc_fields(&mut body, &files.doc_state(&ctx, item.id).await?);
    Ok(body)
}

/// What a new version still needs after its commit: the settle of each erasure that retracted
/// claims of the text it replaced, and the ingest of the new text (never for a personal or
/// thread item: `saved.ingest`).
pub(crate) async fn follow_up(state: &ApiState, auth: &Authed, saved: &Saved) -> ApiResult<()> {
    let queue = state.runtime.queue();
    let tenant = auth.rt.tenant.id;
    let queued = |e| ApiError::from(ko_worker::RuntimeError::from(e));
    for commit in &saved.erased.commits {
        queue
            .enqueue(Job::Settle {
                tenant,
                commit: commit.clone(),
            })
            .await
            .map_err(queued)?;
    }
    if saved.ingest && !saved.new_sources.is_empty() {
        queue
            .enqueue(Job::Ingest {
                tenant,
                sources: saved.new_sources.clone(),
                cause: Cause::Human,
            })
            .await
            .map_err(queued)?;
    }
    Ok(())
}

fn parse_version(raw: &str) -> ApiResult<u32> {
    raw.parse::<u32>().map_err(|_| ApiError::not_found())
}

#[derive(Deserialize)]
pub struct OriginBody {
    thread: String,
    message: String,
}

#[derive(Deserialize)]
pub struct NewDocumentBody {
    name: String,
    kind: String,
    text: String,
    #[serde(default)]
    placement: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    origin: Option<OriginBody>,
}

impl NewDocumentBody {
    /// A Markdown document in the caller's personal placement (MCP `save_document`, spec 0233):
    /// the same body the Vault's own "new document" sends, so every check is the route's.
    pub(crate) fn personal_markdown(
        name: String,
        text: String,
        labels: Vec<String>,
        note: Option<String>,
    ) -> Self {
        Self {
            name,
            kind: "markdown".to_owned(),
            text,
            placement: None,
            labels,
            note,
            origin: None,
        }
    }
}

/// The checks and the write of a new document, as the caller: erasure (403), the vault (501),
/// kind, name, labels, placement and origin (400), the storage quota (429), then version 1, its
/// follow-up jobs and the audit entry (ids and sizes, never the text; `tool` names the MCP tool
/// when it came over MCP). No settle. Shared by `POST /v1/files/documents` and MCP
/// `save_document`.
pub(crate) async fn store_document(
    state: &ApiState,
    extras: &ApiExtras,
    auth: &Authed,
    body: NewDocumentBody,
    tool: Option<&str>,
) -> ApiResult<Saved> {
    auth.refuse_if_erased().await?;
    let files = auth.rt.files()?;
    let kind = DocKind::parse(&body.kind)
        .ok_or_else(|| ApiError::bad_request("kind must be markdown, table or chart"))?;
    if body.name.trim().is_empty() {
        return Err(ApiError::bad_request("a document needs a name"));
    }
    if body.labels.len() > 32 {
        return Err(ApiError::bad_request("too many labels"));
    }
    let placement = parse_placement(body.placement.as_deref().unwrap_or("personal"))?;
    let labels = parse_labels(&body.labels)?;
    let origin = match &body.origin {
        Some(o) => Some(Origin {
            thread: parse_id::<ThreadId>(&o.thread)?,
            message: parse_id::<TurnId>(&o.message)?,
        }),
        None => None,
    };
    let stored = stored_bytes(auth, files).await?;
    quota::enforce_storage(extras, stored, body.text.len() as u64)?;
    let ctx = auth.ctx();
    let size = body.text.len();
    let saved = files
        .create_document(
            &ctx,
            NewDocument {
                name: body.name,
                kind,
                text: body.text,
                placement,
                labels,
                note: body.note,
                origin,
                now: Utc::now(),
            },
        )
        .await?;
    follow_up(state, auth, &saved).await?;
    let detail = json!({
        "item": saved.item.id, "kind": kind.as_str(), "size": size,
        "placement": kind_str(&saved.item.placement), "from_chat": origin.is_some(),
    });
    audit_maybe_mcp(auth, "create_document", saved.item.id, detail, tool).await?;
    Ok(saved)
}

/// `POST /v1/files/documents`: a document written in the app (or made from a chat) as version
/// 1 of a new item. `kind` is `markdown`, `table` (CSV text) or `chart` (a JSON object); the
/// placement (default `personal`), labels and rights are those of an upload. `origin` names the
/// thread and message it was made from. 201 with the item and its document fields.
pub async fn create_document(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    DocJson(body): DocJson<NewDocumentBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let saved = store_document(&state, &extras, &auth, body, None).await?;
    let files = auth.rt.files()?;
    settle(&state).await;
    let work = work_state(&state, auth.identity.tenant).await;
    let item = files.get(&auth.ctx(), saved.item.id).await?;
    let mut out = doc_item_body(&auth, files, &item).await?;
    out["version"] = json!(saved.version);
    out["work"] = json!(work);
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize)]
pub struct SaveBody {
    text: String,
    base_version: u32,
    #[serde(default)]
    note: Option<String>,
}

/// `PUT /v1/files/{id}/text`: saves `text` as the next version. `base_version` must be the
/// current one, else 409 `version_conflict` with `current`. The owner or an admin who can read
/// the file; an uploaded Markdown, plain text or CSV file becomes version 2 over its upload;
/// anything else is 422. 200 with the item.
pub async fn save_text(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
    DocJson(body): DocJson<SaveBody>,
) -> ApiResult<Response> {
    auth.refuse_if_erased().await?;
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    // An item the caller cannot read is a 404 before anything else is said about it.
    files.get(&ctx, id).await?;
    let stored = stored_bytes(&auth, files).await?;
    quota::enforce_storage(&extras, stored, body.text.len() as u64)?;
    let size = body.text.len();
    let saved = match files
        .save_text(
            &ctx,
            id,
            body.text,
            body.base_version,
            body.note,
            Utc::now(),
        )
        .await
    {
        Ok(saved) => saved,
        Err(DocError::Conflict { current }) => return Ok(conflict_response(current)),
        Err(e) => return Err(e.into()),
    };
    Ok(
        Json(finish_save(&state, &auth, files, &saved, "save_document", size, None).await?)
            .into_response(),
    )
}

/// The follow-up, audit and answer of a save or a restore.
async fn finish_save(
    state: &ApiState,
    auth: &Authed,
    files: &Files,
    saved: &Saved,
    action: &'static str,
    size: usize,
    from: Option<u32>,
) -> ApiResult<Value> {
    follow_up(state, auth, saved).await?;
    audit::record(
        auth,
        action,
        json!({
            "item": saved.item.id, "version": saved.version, "size": size, "from": from,
            "retracted_claims": saved.erased.retracted_claims.len(),
        }),
    )
    .await?;
    settle(state).await;
    let work = work_state(state, auth.identity.tenant).await;
    let item = files.get(&auth.ctx(), saved.item.id).await?;
    let mut out = doc_item_body(auth, files, &item).await?;
    // The number this save made, whatever a later save has made of the item since it was read.
    out["version"] = json!(saved.version);
    out["work"] = json!(work);
    Ok(out)
}

fn version_json(v: &ko_files::VersionInfo, name: Option<String>) -> Value {
    json!({
        "n": v.n, "author": v.author, "author_name": name, "at": v.at, "note": v.note,
        "size": v.size, "current": v.current,
    })
}

/// `GET /v1/files/{id}/versions`: `{ versions: [{ n, author, author_name, at, note, size,
/// current }] }`, newest first. Reads the item once, never a version's text. A person who was
/// erased shows as `author: null` with no note. A file never edited has one version, its upload.
pub async fn versions(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let versions = files.versions(&ctx, id).await?;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let mut names: BTreeMap<PersonId, Option<String>> = BTreeMap::new();
    let mut rows = Vec::new();
    for v in &versions {
        let name = match v.author {
            Some(a) => match names.get(&a) {
                Some(n) => n.clone(),
                None => {
                    let n = person_name(&view, a).await;
                    names.insert(a, n.clone());
                    n
                }
            },
            None => None,
        };
        rows.push(version_json(v, name));
    }
    Ok(Json(json!({ "versions": rows })))
}

/// `GET /v1/files/{id}/versions/{n}`: one version with its exact text. 404 for a number that
/// was never made, 410 `version_gone` for one past the limit of 200 kept.
pub async fn version(
    auth: Authed,
    Path((id, n)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let n = parse_version(&n)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let got = files.version(&ctx, id, n).await?;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let name = match got.info.author {
        Some(a) => person_name(&view, a).await,
        None => None,
    };
    let mut body = version_json(&got.info, name);
    body["text"] = json!(got.text);
    Ok(Json(body))
}

#[derive(Deserialize)]
pub struct RestoreBody {
    base_version: u32,
}

/// `POST /v1/files/{id}/versions/{n}/restore`: saves version `n`'s text as a new version
/// (history is not rewritten). Same rights and 409 as a save. 200 with the item.
pub async fn restore_version(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path((id, n)): Path<(String, String)>,
    ApiJson(body): ApiJson<RestoreBody>,
) -> ApiResult<Response> {
    auth.refuse_if_erased().await?;
    let id = parse_item(&id)?;
    let n = parse_version(&n)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let item = files.get(&ctx, id).await?;
    let stored = stored_bytes(&auth, files).await?;
    quota::enforce_storage(&extras, stored, item.size)?;
    let saved = match files
        .restore_version(&ctx, id, n, body.base_version, Utc::now())
        .await
    {
        Ok(saved) => saved,
        Err(DocError::Conflict { current }) => return Ok(conflict_response(current)),
        Err(e) => return Err(e.into()),
    };
    let size = saved.item.size as usize;
    Ok(Json(
        finish_save(
            &state,
            &auth,
            files,
            &saved,
            "restore_version",
            size,
            Some(n),
        )
        .await?,
    )
    .into_response())
}

// ---------------------------------------------------------------- attachments

#[derive(Deserialize)]
pub struct AttachBody {
    item: String,
    /// For conflict evidence: the claim of the side the file supports.
    #[serde(default)]
    side: Option<String>,
}

async fn attach_to(
    auth: &Authed,
    ctx: &ko_kernel::TenantCtx,
    item: ItemId,
    target: Target,
    what: &'static str,
    target_id: NodeId,
) -> ApiResult<()> {
    auth.refuse_if_erased().await?;
    let files = auth.rt.files()?;
    // An item the caller cannot read is a 404 here too, before anything else is tried.
    let found = files.get(ctx, item).await?;
    files.attach(ctx, item, target).await?;
    audit::record(
        auth,
        "attach_file",
        json!({ "item": item, "size": found.size, "to": what, "target": target_id }),
    )
    .await
}

/// `POST /v1/interviews/{id}/attachments`: the interviewee shares a file with the interview.
/// Its text is ingested with the session.
pub async fn attach_interview(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<AttachBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let interview: InterviewId = parse_id(&id)?;
    let item = parse_item(&body.item)?;
    let ctx = auth.ctx();
    attach_to(
        &auth,
        &ctx,
        item,
        Target::Interview(interview),
        "interview",
        interview.into(),
    )
    .await?;
    let found = auth.rt.files()?.get(&ctx, item).await?;
    Ok((StatusCode::CREATED, Json(chip_json(&found))))
}

/// `GET /v1/interviews/{id}/attachments`: the files shared with the interview. Only the
/// interviewee sees them.
pub async fn interview_attachments(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let interview: InterviewId = parse_id(&id)?;
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let own = view
        .record::<Interview>(interview.into())
        .await?
        .is_some_and(|r| r.value.interviewee == auth.identity.person);
    if !own {
        return Err(ApiError::not_found());
    }
    let attachments = auth
        .rt
        .files()?
        .attachments(&ctx, Target::Interview(interview))
        .await?;
    Ok(Json(attachments_json(&attachments)))
}

/// `POST /v1/conflicts/{id}/evidence`: attaches a file as evidence in a conflict, optionally
/// for one side.
pub async fn conflict_evidence(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<AttachBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let conflict: ConflictId = parse_id(&id)?;
    let item = parse_item(&body.item)?;
    let side: Option<ClaimId> = match body.side.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_id(s)?),
        None => None,
    };
    let ctx = auth.ctx();
    attach_to(
        &auth,
        &ctx,
        item,
        Target::Conflict { conflict, side },
        "conflict",
        conflict.into(),
    )
    .await?;
    let found = auth.rt.files()?.get(&ctx, item).await?;
    Ok((StatusCode::CREATED, Json(chip_json(&found))))
}

/// The evidence of a conflict for the conflicts list: files attached to the conflict as a
/// whole and to each side, as the caller may read them.
pub(crate) async fn conflict_evidence_json(
    auth: &Authed,
    conflict: ConflictId,
    sides: &[ClaimId],
) -> Value {
    let Ok(files) = auth.rt.files() else {
        return json!({ "items": [], "hidden": 0, "sides": {} });
    };
    let ctx = auth.ctx();
    let whole = files
        .attachments(
            &ctx,
            Target::Conflict {
                conflict,
                side: None,
            },
        )
        .await
        .unwrap_or_default();
    let mut by_side = serde_json::Map::new();
    for side in sides {
        let a = files
            .attachments(
                &ctx,
                Target::Conflict {
                    conflict,
                    side: Some(*side),
                },
            )
            .await
            .unwrap_or_default();
        by_side.insert(side.to_string(), attachments_json(&a));
    }
    let mut out = attachments_json(&whole);
    out["sides"] = Value::Object(by_side);
    out
}

/// The evidence of each of `conflicts` (a conflict and the claims on its sides), in order: what
/// [`conflict_evidence_json`] gives for each, without a read per conflict for the many that have
/// no file at all.
///
/// One store read (`Store::edges_to_ever`, a system read that covers every commit) names the
/// conflicts any file was ever attached to. A conflict it does not name has nothing attached
/// now, and gets the empty evidence of its sides without being read; the others (few, the files
/// attached as evidence) are read as before, several at a time. A store that cannot answer the
/// one read gets every conflict read as before.
pub(crate) async fn conflicts_evidence_json(
    auth: &Authed,
    conflicts: &[(ConflictId, Vec<ClaimId>)],
) -> Vec<Value> {
    if auth.rt.files().is_err() {
        return conflicts
            .iter()
            .map(|_| json!({ "items": [], "hidden": 0, "sides": {} }))
            .collect();
    }
    let ctx = auth.ctx().with_actor(ko_kernel::Actor::System);
    let ever: Option<std::collections::BTreeSet<NodeId>> = match auth.rt.graph.system_store(&ctx) {
        Ok(store) => {
            let ids: Vec<NodeId> = conflicts.iter().map(|(c, _)| (*c).into()).collect();
            store
                .edges_to_ever(&ctx, &ids, ATTACHED_TO_EDGE)
                .await
                .ok()
                .map(|edges| edges.into_iter().map(|e| e.to).collect())
        }
        Err(_) => None,
    };
    let mut out: Vec<Value> = conflicts
        .iter()
        .map(|(_, sides)| no_evidence_json(sides))
        .collect();
    let named: Vec<usize> = (0..conflicts.len())
        .filter(|i| {
            ever.as_ref()
                .is_none_or(|n| n.contains(&NodeId::from(conflicts[*i].0)))
        })
        .collect();
    for chunk in named.chunks(EVIDENCE_READS_AT_ONCE) {
        let reads = chunk
            .iter()
            .map(|i| conflict_evidence_json(auth, conflicts[*i].0, &conflicts[*i].1));
        for (i, evidence) in chunk.iter().zip(futures::future::join_all(reads).await) {
            out[*i] = evidence;
        }
    }
    out
}

/// The edge `ko-files` draws from a file to what it is attached to (`ko-files` keeps it
/// private; the evidence tests fail if the two differ).
const ATTACHED_TO_EDGE: &str = "attached_to";
const EVIDENCE_READS_AT_ONCE: usize = 8;

/// The evidence of a conflict nothing is attached to, as [`conflict_evidence_json`] shows it.
fn no_evidence_json(sides: &[ClaimId]) -> Value {
    let empty = attachments_json(&Attachments::default());
    let mut out = empty.clone();
    out["sides"] = Value::Object(
        sides
            .iter()
            .map(|side| (side.to_string(), empty.clone()))
            .collect(),
    );
    out
}

/// The files attached to a turn and to its thread, for a thread read. Empty when the server
/// has no vault.
pub(crate) async fn turn_attachments(auth: &Authed, turn: ko_chat::TurnId) -> Option<Attachments> {
    let files = auth.rt.files().ok()?;
    let id = ko_files::TurnId::from(NodeId::from(turn));
    files.attachments(&auth.ctx(), Target::Turn(id)).await.ok()
}

pub(crate) async fn thread_attachments(
    auth: &Authed,
    thread: ko_chat::ThreadId,
) -> Option<Attachments> {
    let files = auth.rt.files().ok()?;
    let id = ko_files::ThreadId::from(NodeId::from(thread));
    files
        .attachments(&auth.ctx(), Target::Thread(id))
        .await
        .ok()
}

/// Parses the `attachments` of a question and checks the caller may read each (a 404
/// otherwise), before any model is called.
pub(crate) async fn checked_attachments(auth: &Authed, raw: &[String]) -> ApiResult<Vec<ItemId>> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if raw.len() > MAX_ATTACHMENTS_PER_ASK {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_ATTACHMENTS_PER_ASK} files can be attached to one question"
        )));
    }
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let mut out = Vec::new();
    for r in raw {
        let id = parse_item(r)?;
        files.get(&ctx, id).await?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- video (spec 0214)

/// The routes of videos and of uploads in parts. Merged into the API's router; the part route
/// carries its own body limit (one part), which wins over the router's small default.
pub(crate) fn video_routes() -> axum::Router<ApiState> {
    use axum::routing::{get, post, put};
    axum::Router::new()
        .route("/v1/files/uploads", post(begin_upload))
        .route(
            "/v1/files/uploads/{upload}",
            get(upload_state).delete(abort_upload),
        )
        .route(
            "/v1/files/uploads/{upload}/parts/{part}",
            put(put_part).layer(DefaultBodyLimit::max(PART_BODY_CAP)),
        )
        .route("/v1/files/uploads/{upload}/complete", post(complete_upload))
        .route(
            "/v1/files/media-settings",
            get(media_settings).put(put_media_settings),
        )
        .route("/v1/files/{id}/media", get(media))
        .route("/v1/files/{id}/frames/{n}", get(frame))
}

/// One part of an upload in parts, and a byte more so a longer body is seen as too long.
const PART_BODY_CAP: usize = PART_BYTES as usize + 1;

fn upload_error(e: UploadError) -> ApiError {
    match e {
        UploadError::Files(e) => e.into(),
        // Unknown, someone else's and expired are the same 404.
        UploadError::UnknownUpload => ApiError::not_found(),
        UploadError::NoSuchPart { part } => ApiError::new(
            StatusCode::BAD_REQUEST,
            "no_such_part",
            "that part number is not a part of this upload",
        )
        .with_details(json!({ "part": part })),
        UploadError::WrongPartSize {
            part,
            expected,
            got,
        } => ApiError::new(
            StatusCode::BAD_REQUEST,
            "wrong_part_size",
            "the part is not the size this upload expects",
        )
        .with_details(json!({ "part": part, "expected": expected, "got": got })),
        UploadError::Incomplete { missing } => ApiError::conflict(
            "upload_incomplete",
            "some parts of the upload have not arrived; send them, then finish again",
        )
        .with_details(json!({ "missing": missing })),
        UploadError::NoSpace(e) => no_space(&e),
    }
}

fn parse_upload(raw: &str) -> ApiResult<UploadId> {
    raw.parse::<UploadId>().map_err(|_| ApiError::not_found())
}

fn upload_state_json(s: &UploadState) -> Value {
    json!({
        "id": s.id.to_string(),
        "size": s.size,
        "part_bytes": s.part_bytes,
        "parts": s.parts,
        "received": s.received,
        "missing": s.missing,
        "expires_at": s.expires_at,
    })
}

#[derive(Deserialize)]
pub struct BeginUploadBody {
    name: String,
    /// The whole file's size in bytes.
    size: u64,
    /// Only a hint, as for the one-request upload.
    #[serde(default)]
    mime: Option<String>,
    #[serde(default)]
    placement: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
}

/// `POST /v1/files/uploads`: starts an upload in parts, for a file larger than one request may
/// carry (a video up to the workspace's cap). The same checks as a one-request upload are made
/// now and again when it is finished: the place, the right to write there, the labels, the size
/// against the limit and the storage quota. 201 with the upload: its id, the part size and the
/// parts to send (`PUT .../parts/{n}`, in any order, again after a dropped request).
pub async fn begin_upload(
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    ApiJson(body): ApiJson<BeginUploadBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let files = auth.rt.files()?;
    if body.name.trim().is_empty() || body.name.len() > 1024 {
        return Err(ApiError::bad_request("name the file (up to 1024 bytes)"));
    }
    let stored = stored_bytes(&auth, files).await?;
    quota::enforce_storage(&extras, stored, body.size)?;
    let placement = parse_placement(body.placement.as_deref().unwrap_or("personal"))?;
    let labels = parse_labels(&body.labels)?;
    let ctx = auth.ctx();
    let state = files
        .begin_upload(
            &ctx,
            NewUpload {
                name: body.name,
                declared_mime: body.mime,
                size: body.size,
                placement,
                labels,
                now: Utc::now(),
            },
        )
        .await
        .map_err(upload_error)?;
    audit::record(
        &auth,
        "begin_upload",
        json!({ "upload": state.id.to_string(), "size": state.size, "parts": state.parts }),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(upload_state_json(&state))))
}

/// `GET /v1/files/uploads/{upload}`: which parts have arrived and which are missing.
pub async fn upload_state(auth: Authed, Path(upload): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_upload(&upload)?;
    let state = auth
        .rt
        .files()?
        .upload_state(&auth.ctx(), id, Utc::now())
        .await
        .map_err(upload_error)?;
    Ok(Json(upload_state_json(&state)))
}

/// `PUT /v1/files/uploads/{upload}/parts/{n}`: part `n` (from 0) as the raw body, exactly
/// `part_bytes` long but the last. Sending a part again replaces it. The upload is looked up
/// before the body is read; the body is bounded by one part.
pub async fn put_part(
    auth: Authed,
    Path((upload, part)): Path<(String, String)>,
    request: Request,
) -> ApiResult<Json<Value>> {
    auth.refuse_if_erased().await?;
    let id = parse_upload(&upload)?;
    let part: u32 = part
        .parse()
        .map_err(|_| ApiError::bad_request("the part number is a whole number from 0"))?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let before = files
        .upload_state(&ctx, id, Utc::now())
        .await
        .map_err(upload_error)?;
    if part >= before.parts {
        return Err(upload_error(UploadError::NoSuchPart { part }));
    }
    if declared_length(request.headers()).is_some_and(|n| n as u64 > before.part_bytes) {
        return Err(too_large_file(PART_BYTES as usize));
    }
    // Read as it streams, bounded by the part's size. A body cut off midway stores nothing:
    // the client sends the part again.
    let mut bytes: Vec<u8> = Vec::new();
    let mut stream = request.into_body().into_data_stream();
    while let Some(piece) = futures::StreamExt::next(&mut stream).await {
        let piece = piece
            .map_err(|_| ApiError::bad_request("the part did not arrive whole; send it again"))?;
        if (bytes.len() + piece.len()) as u64 > before.part_bytes {
            return Err(too_large_file(PART_BYTES as usize));
        }
        bytes.extend_from_slice(&piece);
    }
    files
        .put_part(&ctx, id, part, &bytes, Utc::now())
        .await
        .map_err(upload_error)?;
    let state = files
        .upload_state(&ctx, id, Utc::now())
        .await
        .map_err(upload_error)?;
    audit::record(
        &auth,
        "upload_part",
        json!({ "upload": id.to_string(), "part": part, "size": bytes.len() }),
    )
    .await?;
    Ok(Json(upload_state_json(&state)))
}

/// `DELETE /v1/files/uploads/{upload}`: gives the upload up; its parts are removed.
pub async fn abort_upload(auth: Authed, Path(upload): Path<String>) -> ApiResult<StatusCode> {
    let id = parse_upload(&upload)?;
    auth.rt
        .files()?
        .abort_upload(&auth.ctx(), id, Utc::now())
        .await
        .map_err(upload_error)?;
    audit::record(&auth, "abort_upload", json!({ "upload": id.to_string() })).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/files/uploads/{upload}/complete`: once every part has arrived, the file becomes an
/// item like a one-request upload (201, or 200 with `duplicate: true`), and the job that reads
/// it is queued. A video's text is read in the background: the answer does not wait for it.
/// 409 `upload_incomplete` lists the parts still missing.
pub async fn complete_upload(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(upload): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    auth.refuse_if_erased().await?;
    let id = parse_upload(&upload)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let pending = files
        .upload_state(&ctx, id, Utc::now())
        .await
        .map_err(upload_error)?;
    // This upload is already counted among the open ones: not twice.
    let stored = stored_bytes(&auth, files)
        .await?
        .saturating_sub(pending.size);
    quota::enforce_storage(&extras, stored, pending.size)?;
    let now = Utc::now();
    let uploaded = files
        .complete_upload(&ctx, id, now)
        .await
        .map_err(upload_error)?;
    let tenant = auth.identity.tenant;
    if !uploaded.duplicate {
        state
            .runtime
            .meter()
            .record(ko_control::UsageEvent {
                tenant,
                metric: ko_control::Metric::StorageBytes,
                quantity: uploaded.item.size,
                at: now,
            })
            .await;
    }
    if !uploaded.duplicate || uploaded.item.extraction == Extraction::Pending {
        state
            .runtime
            .queue()
            .enqueue(Job::ExtractFile {
                tenant,
                item: uploaded.item.id,
            })
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "the job that reads an uploaded file was not queued");
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "queue_unavailable",
                    "the file is stored, but reading it could not be started; try again",
                )
            })?;
    }
    crate::routes::spawn_worker(&state);
    let item = files.get(&ctx, uploaded.item.id).await?;
    audit::record(
        &auth,
        "upload_file",
        json!({
            "item": item.id, "size": item.size, "upload": id.to_string(),
            "placement": kind_str(&item.placement), "duplicate": uploaded.duplicate,
        }),
    )
    .await?;
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, std::slice::from_ref(&item)).await;
    let mut body = item_json(&item, auth.identity.person, &names);
    body["duplicate"] = json!(uploaded.duplicate);
    body["work"] = json!(work_state(&state, tenant).await);
    let status = if uploaded.duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(body)))
}

/// `GET /v1/files/media-settings`: the workspace's video settings as they apply here: the
/// largest video it keeps, whether key frames are described, whether this server can describe
/// them at all, and the part size of uploads in parts.
pub async fn media_settings(auth: Authed) -> ApiResult<Json<Value>> {
    let files = auth.rt.files()?;
    let limits = files.media_limits(&auth.ctx()).await?;
    Ok(Json(json!({
        "max_video_bytes": limits.max_video_bytes,
        "describe_frames": limits.describe_frames,
        "can_describe": limits.can_describe,
        "part_bytes": limits.part_bytes,
        "max_file_bytes": files.limits().max_bytes,
    })))
}

#[derive(Deserialize)]
pub struct MediaSettingsBody {
    /// "Describe what's on screen": each key frame of a new video is described by the vision
    /// model (a model call each, up to 60 a video). Off unless set.
    #[serde(default)]
    describe_frames: Option<bool>,
    /// The largest video, in megabytes; `null` returns to the server's default.
    #[serde(default, deserialize_with = "some_or_null")]
    max_video_mb: Option<Option<u64>>,
}

/// Tells a field set to `null` (`Some(None)`) from one left out (`None`).
fn some_or_null<'de, D>(d: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<u64>::deserialize(d).map(Some)
}

/// `PUT /v1/files/media-settings` (admins): changes the given settings, keeps the others.
pub async fn put_media_settings(
    auth: Authed,
    ApiJson(body): ApiJson<MediaSettingsBody>,
) -> ApiResult<Json<Value>> {
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let mut settings: MediaSettings = files.media_settings(&ctx).await?;
    if let Some(on) = body.describe_frames {
        settings.describe_frames = on;
    }
    if let Some(cap) = body.max_video_mb {
        settings.max_video_bytes = cap.map(|mb| mb.saturating_mul(1024 * 1024));
    }
    let saved = files.set_media_settings(&ctx, settings).await?;
    audit::record(
        &auth,
        "set_media_settings",
        json!({
            "describe_frames": saved.describe_frames,
            "max_video_bytes": saved.max_video_bytes,
        }),
    )
    .await?;
    media_settings(auth).await
}

/// `GET /v1/files/{id}/media`: what reading a video found, for the player: its length, the key
/// frames (`GET .../frames/{index}`) and the transcript as timed paragraphs. For a file that is
/// not a video, or not read yet, the lists are empty and `duration_ms` is null.
pub async fn media(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let item = files.get(&ctx, id).await?;
    let info = files.media(&ctx, id).await?;
    let (duration, has_audio, described, frames, transcript) = match &info {
        Some(m) => (
            json!(m.duration_ms),
            json!(m.has_audio),
            m.described,
            m.frames
                .iter()
                .map(|f| json!({ "index": f.index, "at_ms": f.at_ms }))
                .collect::<Vec<_>>(),
            m.transcript
                .iter()
                .map(|p| json!({ "start_ms": p.start_ms, "end_ms": p.end_ms, "text": p.text }))
                .collect::<Vec<_>>(),
        ),
        None => (Value::Null, Value::Null, false, Vec::new(), Vec::new()),
    };
    Ok(Json(json!({
        "id": id,
        "mime": item.mime,
        "video": item.mime.starts_with("video/"),
        "extraction": extraction_json(&item.extraction),
        "duration_ms": duration,
        "has_audio": has_audio,
        "described": described,
        "frames": frames,
        "transcript": transcript,
    })))
}

/// `GET /v1/files/{id}/frames/{n}`: key frame `n` of a video, a JPEG, under the same headers as
/// the file's own bytes (never run in the app's origin).
pub async fn frame(auth: Authed, Path((id, n)): Path<(String, String)>) -> ApiResult<Response> {
    let id = parse_item(&id)?;
    let n: u32 = n.parse().map_err(|_| ApiError::not_found())?;
    let jpeg = auth
        .rt
        .files()?
        .frame(&auth.ctx(), id, n)
        .await
        .map_err(|e| match e {
            FilesError::ContentGone => ApiError::not_found(),
            e => e.into(),
        })?;
    let mut response = (StatusCode::OK, jpeg).into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    h.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    Ok(response)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod filter_tests {
    use super::*;

    #[test]
    fn a_name_survives_the_cursor_whatever_it_holds() {
        for name in ["plain", "with_underscore_and:colon", "Ünïcödé ファイル", ""] {
            assert_eq!(unhex(&hex(name)).as_deref(), Some(name));
        }
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn terms_are_groups_or_media_type_prefixes_and_nothing_else() {
        assert_eq!(
            parse_types("pdf, image/ ,,audio").unwrap(),
            vec![
                TypeTerm::Group(FileGroup::Pdf),
                TypeTerm::Prefix("image/".to_owned()),
                TypeTerm::Group(FileGroup::Audio),
            ]
        );
        assert!(parse_types("").unwrap().is_empty());
        assert!(parse_types("pdfs").is_err());
        assert!(parse_types("PDF").is_err());
    }

    #[test]
    fn the_search_scope_is_name_content_or_all() {
        assert_eq!(parse_search_in("name").unwrap(), SearchIn::Name);
        assert_eq!(parse_search_in("content").unwrap(), SearchIn::Content);
        assert_eq!(parse_search_in("all").unwrap(), SearchIn::All);
        assert!(parse_search_in("everywhere").is_err());
    }

    #[test]
    fn cursors_of_every_order_round_trip_and_old_ones_still_parse() {
        let id = ItemId::new();
        let old = format!("1700000000000000_{id}");
        let pos = parse_cursor(&old, FileSort::Newest).unwrap();
        assert_eq!((pos.micros, pos.id), (1_700_000_000_000_000, id));
        assert!(parse_cursor(&old, FileSort::Name).is_err());
        let name = parse_cursor(&format!("name:{}_{id}", hex("abc")), FileSort::Name).unwrap();
        assert_eq!(name.name, "abc");
        let size = parse_cursor(&format!("size:42_{id}"), FileSort::Size).unwrap();
        assert_eq!(size.size, 42);
    }

    #[test]
    fn one_byte_range_is_served_and_others_get_the_whole_file() {
        let h = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::RANGE, HeaderValue::from_str(v).unwrap());
            h
        };
        assert_eq!(range_of(&HeaderMap::new(), 10), RangeAsk::Whole);
        assert_eq!(range_of(&h("bytes=0-3"), 10), RangeAsk::Part(0, 4));
        assert_eq!(range_of(&h("bytes=4-"), 10), RangeAsk::Part(4, 10));
        assert_eq!(range_of(&h("bytes=-3"), 10), RangeAsk::Part(7, 10));
        assert_eq!(range_of(&h("bytes=-30"), 10), RangeAsk::Part(0, 10));
        assert_eq!(range_of(&h("bytes=5-99"), 10), RangeAsk::Part(5, 10));
        assert_eq!(range_of(&h("bytes=10-"), 10), RangeAsk::Unsatisfiable);
        assert_eq!(range_of(&h("bytes=-0"), 10), RangeAsk::Unsatisfiable);
        assert_eq!(range_of(&h("bytes=0-1,4-5"), 10), RangeAsk::Whole);
        assert_eq!(range_of(&h("bytes=5-3"), 10), RangeAsk::Whole);
        assert_eq!(range_of(&h("items=0-3"), 10), RangeAsk::Whole);
        assert_eq!(range_of(&h("bytes=x-3"), 10), RangeAsk::Whole);
    }
}
