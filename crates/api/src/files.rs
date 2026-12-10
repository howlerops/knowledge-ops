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
    Attachments, Extraction, Files, Item, ItemFilter, ItemId, PerceptionScope, Placement,
    PlacementKind, Target, Upload,
};
use ko_graph::{ROLE_ADMIN, View};
use ko_kernel::{
    Claim, ClaimId, ClaimStatus, ConflictId, DERIVED_FROM, Interview, InterviewId, Label, LabelSet,
    NodeId, Person, PersonId, Team,
};
use ko_policy::{Action, Resource};
use ko_store::Ref;
use serde::Deserialize;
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

fn parse_labels(names: &[String]) -> ApiResult<LabelSet> {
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

async fn person_name(view: &View, id: PersonId) -> Option<String> {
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

/// The bytes the tenant keeps in uploaded files now (erased files count nothing).
async fn stored_bytes(auth: &Authed, files: &Files) -> ApiResult<u64> {
    let sys = auth.rt.system_ctx();
    Ok(files
        .list(&sys, &ItemFilter::default())
        .await?
        .iter()
        .map(|i| i.size)
        .sum())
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

    // 3. Only now the body, bounded again as it streams.
    let form = read_form(request, limit).await?;
    quota::enforce_storage(&extras, stored, form.bytes.len() as u64)?;

    let ctx = auth.ctx();
    let upload = Upload {
        name: form.name,
        declared_mime: form.declared,
        bytes: form.bytes,
        placement: form.placement,
        labels: form.labels,
        now: Utc::now(),
    };
    // The write is one commit; a lost race stored nothing and dropped the bytes it had put in
    // the vault, so the whole upload is run again. Each run reads the places, the caller's
    // right to write there and the labels again, and looks for the same bytes again (an
    // identical upload that landed meanwhile makes this one a duplicate, not a second file).
    // Metering and the extraction job come after the commit, once. The files engine already
    // tries 4 times, so the route's bound is the total divided by that.
    let uploaded = crate::retry::retrying(crate::retry::outer(4), || {
        auth.rt.upload_file(&ctx, upload.clone())
    })
    .await?;
    // With an inline worker the file's text is read before the caller answers.
    settle(&state).await;
    let work = work_state(&state, auth.identity.tenant).await;
    let item = files.get(&ctx, uploaded.item.id).await?;
    audit::record(
        &auth,
        "upload_file",
        json!({
            "item": item.id, "size": item.size,
            "placement": kind_str(&item.placement), "duplicate": uploaded.duplicate,
        }),
    )
    .await?;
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

// ---------------------------------------------------------------- list and read

#[derive(Deserialize)]
pub struct ListParams {
    /// `personal`, `team`, `company`, `interview` or `thread`.
    #[serde(default)]
    placement: Option<String>,
    /// Part of the file name.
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

/// The kinds of file the Files screen filters by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeGroup {
    Pdf,
    Documents,
    Spreadsheets,
    Images,
    Audio,
    Other,
}

/// The group a file belongs to, from its detected media type; for a type the upload path could
/// not name (`application/octet-stream`, for example an old binary `.doc`) from its extension.
fn type_group(mime: &str, name: &str) -> TypeGroup {
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if m == "application/pdf" {
        return TypeGroup::Pdf;
    }
    if m.starts_with("image/") {
        return TypeGroup::Images;
    }
    if m.starts_with("audio/") {
        return TypeGroup::Audio;
    }
    if m.contains("spreadsheetml")
        || m == "application/vnd.ms-excel"
        || m == "application/vnd.oasis.opendocument.spreadsheet"
        || m == "text/csv"
        || m == "text/tab-separated-values"
    {
        return TypeGroup::Spreadsheets;
    }
    if m.contains("wordprocessingml")
        || m == "application/msword"
        || m == "application/rtf"
        || m == "application/vnd.oasis.opendocument.text"
        || m.starts_with("text/")
    {
        return TypeGroup::Documents;
    }
    if m == "application/octet-stream" || m.is_empty() {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        return match ext.as_str() {
            "pdf" => TypeGroup::Pdf,
            "doc" | "docx" | "rtf" | "odt" | "txt" | "md" | "markdown" => TypeGroup::Documents,
            "xls" | "xlsx" | "ods" | "csv" | "tsv" => TypeGroup::Spreadsheets,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" => TypeGroup::Images,
            "mp3" | "wav" | "ogg" | "flac" | "m4a" => TypeGroup::Audio,
            _ => TypeGroup::Other,
        };
    }
    TypeGroup::Other
}

/// One term of `type=`: a group, or a media type prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TypeTerm {
    Group(TypeGroup),
    Prefix(String),
}

fn parse_types(raw: &str) -> ApiResult<Vec<TypeTerm>> {
    let mut out = Vec::new();
    for term in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let group = match term {
            "pdf" => Some(TypeGroup::Pdf),
            "documents" => Some(TypeGroup::Documents),
            "spreadsheets" => Some(TypeGroup::Spreadsheets),
            "images" => Some(TypeGroup::Images),
            "audio" => Some(TypeGroup::Audio),
            "other" => Some(TypeGroup::Other),
            _ => None,
        };
        out.push(match group {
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

fn matches_types(terms: &[TypeTerm], i: &Item) -> bool {
    terms.is_empty()
        || terms.iter().any(|t| match t {
            TypeTerm::Group(g) => type_group(&i.mime, &i.title) == *g,
            TypeTerm::Prefix(p) => i.mime.starts_with(p.as_str()),
        })
}

/// What reading a file has come to, for the `status` filter. A file with no text to find is
/// none of the three (the item chip says "No text found").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadState {
    Done,
    Waiting,
    Failed,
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

fn reading_matches(want: ReadState, e: &Extraction) -> bool {
    matches!(
        (want, e),
        (ReadState::Done, Extraction::Done { .. })
            | (ReadState::Waiting, Extraction::Pending)
            | (ReadState::Failed, Extraction::Failed { .. })
    )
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Newest,
    Oldest,
    Name,
    Size,
}

impl Sort {
    fn parse(raw: &str) -> ApiResult<Sort> {
        Ok(match raw {
            "newest" => Sort::Newest,
            "oldest" => Sort::Oldest,
            "name" => Sort::Name,
            "size" => Sort::Size,
            _ => {
                return Err(ApiError::bad_request(
                    "sort must be newest, oldest, name or size",
                ));
            }
        })
    }

    fn tag(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Oldest => "oldest",
            Sort::Name => "name",
            Sort::Size => "size",
        }
    }
}

/// What a sort order looks at, for one item: enough to say where it stands, and to carry a
/// page boundary in a cursor. Every order ends on the id, so no two items tie.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pos {
    micros: i64,
    /// The name folded to lower case; only filled for the name order.
    name: String,
    size: u64,
    id: ItemId,
}

impl Pos {
    fn of(i: &Item, sort: Sort) -> Pos {
        Pos {
            micros: i.uploaded_at.timestamp_micros(),
            name: if sort == Sort::Name {
                i.title.to_lowercase()
            } else {
                String::new()
            },
            size: i.size,
            id: i.id,
        }
    }

    fn cmp(&self, other: &Pos, sort: Sort) -> std::cmp::Ordering {
        match sort {
            Sort::Newest => other.micros.cmp(&self.micros).then(other.id.cmp(&self.id)),
            Sort::Oldest => self.micros.cmp(&other.micros).then(self.id.cmp(&other.id)),
            Sort::Name => self.name.cmp(&other.name).then(self.id.cmp(&other.id)),
            Sort::Size => other.size.cmp(&self.size).then(other.id.cmp(&self.id)),
        }
    }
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
/// `<micros>_<id>` form; the others say which order they belong to.
fn cursor_of(i: &Item, sort: Sort) -> String {
    let p = Pos::of(i, sort);
    match sort {
        Sort::Newest => format!("{}_{}", p.micros, p.id),
        Sort::Oldest => format!("oldest:{}_{}", p.micros, p.id),
        Sort::Name => format!("name:{}_{}", hex(&p.name), p.id),
        Sort::Size => format!("size:{}_{}", p.size, p.id),
    }
}

fn parse_cursor(raw: &str, sort: Sort) -> ApiResult<Pos> {
    let bad = || ApiError::bad_request("the cursor is not valid");
    let (tag, rest) = match raw.split_once(':') {
        Some((tag, rest)) => (tag, rest),
        None => ("newest", raw),
    };
    if tag != sort.tag() {
        return Err(ApiError::bad_request(
            "the cursor belongs to a different sort order",
        ));
    }
    let (key, id) = rest.split_once('_').ok_or_else(bad)?;
    let id: ItemId = id.parse().map_err(|_| bad())?;
    let mut pos = Pos {
        micros: 0,
        name: String::new(),
        size: 0,
        id,
    };
    match sort {
        Sort::Newest | Sort::Oldest => pos.micros = key.parse().map_err(|_| bad())?,
        Sort::Name => pos.name = unhex(key).ok_or_else(bad)?,
        Sort::Size => pos.size = key.parse().map_err(|_| bad())?,
    }
    Ok(pos)
}

/// `GET /v1/files?placement=&q=&owner=&type=&since=&until=&status=&sort=&cursor=&limit=`: the
/// items the caller can read that match every filter, in the chosen order (newest first by
/// default), paged. `next_cursor` is present when more follow; `total` is how many match, before
/// paging. Only items the caller can read are ever looked at, so neither the list nor `total`
/// says anything about a file they may not read.
pub async fn list(auth: Authed, ApiQuery(p): ApiQuery<ListParams>) -> ApiResult<Json<Value>> {
    let files = auth.rt.files()?;
    let me = auth.identity.person;
    let mut filter = ItemFilter::default();
    if let Some(k) = p.placement.as_deref().filter(|s| !s.is_empty()) {
        filter.placement = Some(parse_kind(k)?);
    }
    filter.name_contains = p.q.clone().filter(|q| !q.trim().is_empty());
    let types = parse_types(p.mime.as_deref().unwrap_or(""))?;
    let owner = p.owner.as_deref().unwrap_or("");
    if !matches!(owner, "" | "mine" | "others") {
        return Err(ApiError::bad_request("owner must be mine or others"));
    }
    if owner == "mine" {
        filter.uploader = Some(me);
    }
    let since = match p.since.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_time(s, "since")?),
        None => None,
    };
    let until = match p.until.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_time(s, "until")?),
        None => None,
    };
    let status = match p.status.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_status(s)?),
        None => None,
    };
    let sort = match p.sort.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Sort::parse(s)?,
        None => Sort::Newest,
    };
    let limit = p.limit.unwrap_or(PAGE).clamp(1, MAX_PAGE);
    let after = match p.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => Some(parse_cursor(c, sort)?),
        None => None,
    };
    let ctx = auth.ctx();
    let all = files.list(&ctx, &filter).await?;
    let mut rows: Vec<(Pos, Item)> = all
        .into_iter()
        .filter(|i| owner != "others" || i.uploader != me)
        .filter(|i| matches_types(&types, i))
        .filter(|i| since.is_none_or(|t| i.uploaded_at >= t))
        .filter(|i| until.is_none_or(|t| i.uploaded_at < t))
        .filter(|i| status.is_none_or(|s| reading_matches(s, &i.extraction)))
        .map(|i| (Pos::of(&i, sort), i))
        .collect();
    let total = rows.len();
    rows.sort_by(|a, b| a.0.cmp(&b.0, sort));
    // What comes after the cursor in this order.
    let start = match &after {
        Some(c) => rows.partition_point(|(p, _)| p.cmp(c, sort).is_le()),
        None => 0,
    };
    let mut rows: Vec<Item> = rows.into_iter().skip(start).map(|(_, i)| i).collect();
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = if more {
        rows.last().map(|i| cursor_of(i, sort))
    } else {
        None
    };
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let names = names_of(&view, &rows).await;
    Ok(Json(json!({
        "items": rows.iter().map(|i| item_json(i, me, &names)).collect::<Vec<_>>(),
        "next_cursor": next,
        "total": total,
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
    Ok(Json(body))
}

/// `GET /v1/files/{id}/text`: the extracted text, or `null` with the reason there is none.
pub async fn text(auth: Authed, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_item(&id)?;
    let files = auth.rt.files()?;
    let ctx = auth.ctx();
    let item = files.get(&ctx, id).await?;
    let text = files.text(&ctx, id).await?;
    Ok(Json(json!({
        "id": id, "extraction": extraction_json(&item.extraction), "text": text,
    })))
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
    let item = files.get(&ctx, id).await?;
    let bytes = files.download(&ctx, id).await?;
    let mut response = (StatusCode::OK, bytes).into_response();
    let h = response.headers_mut();
    let set = |h: &mut HeaderMap, k: header::HeaderName, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(h, header::CONTENT_TYPE, &item.mime);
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
    fn groups_follow_the_detected_type_then_the_extension() {
        let g = |m: &str, n: &str| type_group(m, n);
        assert_eq!(g("application/pdf", "a"), TypeGroup::Pdf);
        assert_eq!(g("text/markdown", "a.md"), TypeGroup::Documents);
        assert_eq!(g("text/csv", "a.csv"), TypeGroup::Spreadsheets);
        assert_eq!(
            g("text/plain; charset=utf-8", "a.txt"),
            TypeGroup::Documents
        );
        assert_eq!(g("image/webp", "a"), TypeGroup::Images);
        assert_eq!(g("audio/mp4", "a"), TypeGroup::Audio);
        assert_eq!(g("application/json", "a.json"), TypeGroup::Other);
        assert_eq!(g("application/zip", "a.docx"), TypeGroup::Other);
        assert_eq!(
            g("application/octet-stream", "Old.DOC"),
            TypeGroup::Documents
        );
        assert_eq!(g("application/octet-stream", "noext"), TypeGroup::Other);
        assert_eq!(
            g(
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "a"
            ),
            TypeGroup::Spreadsheets
        );
    }

    #[test]
    fn terms_are_groups_or_media_type_prefixes_and_nothing_else() {
        assert_eq!(
            parse_types("pdf, image/ ,,audio").unwrap(),
            vec![
                TypeTerm::Group(TypeGroup::Pdf),
                TypeTerm::Prefix("image/".to_owned()),
                TypeTerm::Group(TypeGroup::Audio),
            ]
        );
        assert!(parse_types("").unwrap().is_empty());
        assert!(parse_types("pdfs").is_err());
        assert!(parse_types("PDF").is_err());
    }
}
