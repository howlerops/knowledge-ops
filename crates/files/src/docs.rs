//! Documents written in the app, and their versions (spec 0205, ADR 0021).
//!
//! A written document is an ordinary vault item: a `FileItem` node beside a `Document`, the
//! current text in sealed `Source` nodes (so ingest, search, citations and erasure work as for an
//! upload), and `Item::sources` always the current version's. What is new is the `doc` record on
//! the item node (kind, version number, one row per version) and, for every version, its exact
//! text as a vault secret. A save makes the new version's sources and erases the previous
//! version's, which retracts what was drawn from them.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ko_graph::{ErasureMark, ErasureOrigin, GraphError, View};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, DERIVED_FROM, Document, DocumentId, LabelSet, NodeId,
    PersonId, Record, Source, SourceContent, SourceId, SourceKind, TenantCtx, TenantId, TypeName,
};
use ko_policy::{Action, Resource};
use ko_store::{Ref, StoreError};
use ko_vault::VaultError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entries::{
    Edit, EntryInfo, EntryState, MAX_ENTRY_TEXT_BYTES, Revs, entry_too_long, rename_document,
};
use crate::error::FilesError;
use crate::files::{Files, Plan, chunk, clean_name, is_admin, person_of, retry, sys, uri_of};
use crate::item::{ATTACHED_TO, ITEM_TYPE, Stored};
use crate::types::{Erased, Extraction, Item, ItemId, Placement, ThreadId, TurnId};

/// Versions kept readable per document unless `Files::with_max_versions` says otherwise.
pub const DEFAULT_MAX_VERSIONS: usize = 200;
/// The longest note on a version, in characters.
pub const MAX_NOTE_CHARS: usize = 200;

/// What a written document holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    /// Markdown text.
    Markdown,
    /// CSV text.
    Table,
    /// The JSON chart block of spec 0206, kept here as an opaque JSON object.
    Chart,
}

impl DocKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DocKind::Markdown => "markdown",
            DocKind::Table => "table",
            DocKind::Chart => "chart",
        }
    }

    pub fn parse(word: &str) -> Option<DocKind> {
        Some(match word.trim() {
            "markdown" => DocKind::Markdown,
            "table" => DocKind::Table,
            "chart" => DocKind::Chart,
            _ => return None,
        })
    }

    /// The media type a document of this kind is given.
    pub fn mime(&self) -> &'static str {
        match self {
            DocKind::Markdown => "text/markdown",
            DocKind::Table => "text/csv",
            DocKind::Chart => "application/json",
        }
    }

    /// The kind an uploaded file is edited as: Markdown, plain text and CSV only.
    pub fn of_upload(mime: &str) -> Option<DocKind> {
        match mime.split(';').next().unwrap_or("").trim() {
            "text/markdown" | "text/plain" => Some(DocKind::Markdown),
            "text/csv" => Some(DocKind::Table),
            _ => None,
        }
    }
}

/// Whether a principal may save a new version of an item uploaded by `uploader`: the uploader, or
/// an admin who can read it (the rule of ADR 0021; the catalog uses the same function).
pub(crate) fn may_edit_by(principal: &ko_policy::Principal, uploader: PersonId) -> bool {
    principal.person == Some(uploader) || is_admin(principal)
}

/// The kind an item is edited as, from its record or (an upload of a text type) its media type.
pub(crate) fn kind_from(doc: Option<&DocBody>, mime: &str) -> Option<DocKind> {
    match doc {
        Some(doc) => Some(doc.kind),
        None => DocKind::of_upload(mime),
    }
}

/// Where a document made from a chat came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub thread: ThreadId,
    pub message: TurnId,
}

/// One version as stored on the item node. The text is in the secret named by `rev`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct VerBody {
    pub n: u32,
    pub author: Option<PersonId>,
    pub at: DateTime<Utc>,
    pub note: Option<String>,
    pub size: u64,
    pub rev: String,
}

/// The `doc` record of an item node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DocBody {
    pub kind: DocKind,
    /// The current version's number.
    pub version: u32,
    /// Every version up to this number is no longer kept (past the limit).
    #[serde(default)]
    pub dropped_through: u32,
    /// Oldest first, at most `max_versions` rows.
    pub versions: Vec<VerBody>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Sources of superseded versions not yet erased (a crash between a save and its erases).
    #[serde(default)]
    pub retired: Vec<SourceId>,
}

/// A document to create.
#[derive(Debug, Clone)]
pub struct NewDocument {
    pub name: String,
    pub kind: DocKind,
    pub text: String,
    pub placement: Placement,
    pub labels: LabelSet,
    pub note: Option<String>,
    pub origin: Option<Origin>,
    pub now: DateTime<Utc>,
}

/// One version, without its text.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionInfo {
    pub n: u32,
    /// `None` for a person who was erased.
    pub author: Option<PersonId>,
    pub at: DateTime<Utc>,
    pub note: Option<String>,
    pub size: u64,
    pub current: bool,
}

/// One version with its exact text.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionText {
    pub info: VersionInfo,
    pub text: String,
}

/// What the app needs to know of an item to edit it.
#[derive(Debug, Clone, PartialEq)]
pub struct DocState {
    /// `None` for a file that is not text the app can edit.
    pub kind: Option<DocKind>,
    /// The current version (1 for a file never edited).
    pub version: u32,
    /// The caller may save a new version now.
    pub editable: bool,
    /// Where the document came from, only when the caller may read that thread.
    pub origin: Option<Origin>,
}

/// What a create, save or restore did. The caller queues `Job::Settle` for `erased.commits` and,
/// when `ingest`, `Job::Ingest` for `new_sources`.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub item: Item,
    pub version: u32,
    /// The commit that made the version.
    pub commit: CommitId,
    pub new_sources: Vec<SourceId>,
    /// The previous version's sources, erased: their claims are retracted.
    pub erased: Erased,
    /// The item's placement is ingested (`Placement::is_ingested`).
    pub ingest: bool,
}

/// Why a document operation was refused. File errors keep their own type.
#[derive(Debug, thiserror::Error)]
pub enum DocError {
    #[error(transparent)]
    Files(#[from] FilesError),
    /// `base_version` is not the current version.
    #[error("the document is at version {current}")]
    Conflict { current: u32 },
    /// A binary file, or text of a type the app does not edit.
    #[error("this file cannot be edited here")]
    NotEditable,
    /// The file's text is not read yet.
    #[error("the file's text has not been read yet")]
    NotReady,
    #[error("the text of a chart must be a JSON object")]
    BadChart,
    #[error("a note is at most {MAX_NOTE_CHARS} characters")]
    NoteTooLong,
    #[error("the document has no such version")]
    NoSuchVersion,
    /// Older than the versions kept, or its text was erased.
    #[error("that version is no longer kept")]
    VersionGone,
    /// The thread or message does not exist, is not readable, or do not belong together.
    #[error("unknown thread or message")]
    BadOrigin,
    /// The document is not a shared entry (spec 0235).
    #[error("this document is not an entry")]
    NotAnEntry,
    /// `base_rev` is not the entry's current change number.
    #[error("the entry changed since it was read")]
    RevConflict,
    /// The entry was retired or replaced.
    #[error("the entry no longer stands")]
    EntryNotActive,
    /// The id given for a new entry is in use.
    #[error("that id is in use")]
    IdTaken,
    /// `since` is above the workspace's change counter.
    #[error("the cursor is ahead of this workspace")]
    CursorAhead,
}

macro_rules! doc_from {
    ($($t:ty),*) => {$(
        impl From<$t> for DocError {
            fn from(e: $t) -> Self {
                DocError::Files(FilesError::from(e))
            }
        }
    )*};
}
doc_from!(GraphError, StoreError, VaultError, ko_kernel::KernelError);

fn new_rev() -> String {
    Uuid::new_v4().simple().to_string()
}

fn ver_secret(item: ItemId, rev: &str) -> String {
    format!("ver:{item}:{rev}")
}

/// Ids differ per version, so text that comes back in a later version is read again.
fn version_source_id(item: ItemId, n: u32, index: usize, text: &str) -> SourceId {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(text.as_bytes()));
    SourceId::from_uuid(Uuid::new_v5(
        &NodeId::from(item).as_uuid(),
        format!("v{n}:{index}:{digest}").as_bytes(),
    ))
}

fn clean_note(note: Option<String>) -> Result<Option<String>, DocError> {
    let Some(note) = note else { return Ok(None) };
    let note: String = note.chars().filter(|c| !c.is_control()).collect();
    let note = note.trim().to_owned();
    if note.is_empty() {
        return Ok(None);
    }
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(DocError::NoteTooLong);
    }
    Ok(Some(note))
}

/// A retry loop for writes that can also refuse with a `DocError`.
pub(crate) async fn retry_doc<T, F, Fut>(mut f: F) -> Result<T, DocError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, DocError>>,
{
    let mut attempt = 0;
    loop {
        match f().await {
            Err(DocError::Files(FilesError::Graph(GraphError::Store(StoreError::HeadMoved {
                ..
            }))))
                if attempt < 4 =>
            {
                attempt += 1
            }
            other => return other,
        }
    }
}

/// The text of one version to write, and what to say about it.
struct Write {
    text: String,
    note: Option<String>,
    author: PersonId,
    now: DateTime<Utc>,
}

pub(crate) enum Change {
    Text(String),
    Restore(u32),
}

impl Files {
    /// Keeps at most `n` versions of a document readable (at least 1; default 200).
    pub fn with_max_versions(mut self, n: usize) -> Self {
        self.max_versions = n.max(1);
        self
    }

    // ---- reading -----------------------------------------------------------------------

    /// The exact text of the current version of a document (`None` when its secret is gone).
    pub(crate) async fn current_doc_text(
        &self,
        tenant: TenantId,
        stored: &Stored,
    ) -> Result<Option<String>, FilesError> {
        let Some(doc) = &stored.doc else {
            return Ok(None);
        };
        let Some(current) = doc.versions.iter().find(|v| v.n == doc.version) else {
            return Ok(None);
        };
        Ok(self
            .vault
            .get_secret(tenant, &ver_secret(stored.item.id, &current.rev))
            .await?)
    }

    pub(crate) async fn drop_versions<'a>(
        &self,
        tenant: TenantId,
        item: ItemId,
        revs: impl Iterator<Item = &'a str>,
    ) -> Result<(), FilesError> {
        for rev in revs {
            self.vault
                .delete_secret(tenant, &ver_secret(item, rev))
                .await?;
        }
        Ok(())
    }

    /// The kind a file is edited as: its record, or for an upload of a text type the kind of its
    /// type. `None` for what cannot be edited.
    fn kind_of(stored: &Stored) -> Option<DocKind> {
        kind_from(stored.doc.as_ref(), &stored.item.mime)
    }

    pub(crate) fn may_edit(view: &View, stored: &Stored) -> bool {
        may_edit_by(view.principal(), stored.item.uploader)
    }

    /// The version rows of an item, as the caller may see them: newest first. A file never
    /// edited has one, its upload.
    fn rows(stored: &Stored) -> Vec<VersionInfo> {
        let mut rows: Vec<VersionInfo> = match &stored.doc {
            Some(doc) => doc
                .versions
                .iter()
                .map(|v| VersionInfo {
                    n: v.n,
                    author: v.author,
                    at: v.at,
                    note: v.note.clone(),
                    size: v.size,
                    current: v.n == doc.version,
                })
                .collect(),
            None => vec![VersionInfo {
                n: 1,
                author: Some(stored.item.uploader),
                at: stored.item.uploaded_at,
                note: None,
                size: stored.item.size,
                current: true,
            }],
        };
        rows.reverse();
        rows
    }

    /// An erased person's authorship and notes are not shown, whatever the node still holds.
    async fn mask(&self, ctx: &TenantCtx, rows: &mut [VersionInfo]) -> Result<(), FilesError> {
        let system = sys(ctx);
        let mut standing: BTreeMap<PersonId, bool> = BTreeMap::new();
        for row in rows.iter_mut() {
            let Some(author) = row.author else { continue };
            let erased = match standing.get(&author) {
                Some(e) => *e,
                None => {
                    let e = self.graph.person_standing(&system, author).await?.erased;
                    standing.insert(author, e);
                    e
                }
            };
            if erased {
                row.author = None;
                row.note = None;
            }
        }
        Ok(())
    }

    /// What the app needs to edit an item: its kind, version, whether the caller may save and
    /// where it came from. The origin is only given to a caller who can read that thread.
    pub async fn doc_state(&self, ctx: &TenantCtx, id: ItemId) -> Result<DocState, FilesError> {
        let (stored, view) = self.read(ctx, id).await?;
        let kind = Self::kind_of(&stored);
        let ready =
            stored.doc.is_some() || matches!(stored.item.extraction, Extraction::Done { .. });
        let editable = kind.is_some() && ready && Self::may_edit(&view, &stored);
        let origin = match stored.doc.as_ref().and_then(|d| d.origin) {
            Some(o) if view.node(o.thread.into()).await?.is_some() => Some(o),
            _ => None,
        };
        Ok(DocState {
            kind,
            version: stored.doc.as_ref().map_or(1, |d| d.version),
            editable,
            origin,
        })
    }

    /// The versions of an item, newest first. One read of the item (and one marker read per
    /// distinct author); no version's text is read.
    pub async fn versions(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
    ) -> Result<Vec<VersionInfo>, DocError> {
        let (stored, _) = self.read(ctx, id).await?;
        let mut rows = Self::rows(&stored);
        self.mask(ctx, &mut rows).await?;
        Ok(rows)
    }

    /// One version with its exact text.
    pub async fn version(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        n: u32,
    ) -> Result<VersionText, DocError> {
        let (stored, _) = self.read(ctx, id).await?;
        let mut info =
            Self::rows(&stored)
                .into_iter()
                .find(|r| r.n == n)
                .ok_or(match &stored.doc {
                    Some(d) if (1..=d.dropped_through).contains(&n) => DocError::VersionGone,
                    _ => DocError::NoSuchVersion,
                })?;
        let text = self.version_text(ctx, &stored, n).await?;
        let mut one = [info.clone()];
        self.mask(ctx, &mut one).await?;
        info = one[0].clone();
        Ok(VersionText { info, text })
    }

    async fn version_text(
        &self,
        ctx: &TenantCtx,
        stored: &Stored,
        n: u32,
    ) -> Result<String, DocError> {
        match &stored.doc {
            Some(doc) => {
                let row = doc
                    .versions
                    .iter()
                    .find(|v| v.n == n)
                    .ok_or(DocError::NoSuchVersion)?;
                self.vault
                    .get_secret(ctx.tenant(), &ver_secret(stored.item.id, &row.rev))
                    .await?
                    .ok_or(DocError::VersionGone)
            }
            None if n == 1 => self
                .text(ctx, stored.item.id)
                .await?
                .ok_or(DocError::VersionGone),
            None => Err(DocError::NoSuchVersion),
        }
    }

    // ---- writing -----------------------------------------------------------------------

    fn check_text(&self, kind: DocKind, text: &str) -> Result<(), DocError> {
        if text.trim().is_empty() {
            return Err(FilesError::Empty.into());
        }
        if text.len() > self.limits.max_text_bytes {
            return Err(FilesError::TooLarge {
                size: text.len(),
                limit: self.limits.max_text_bytes,
            }
            .into());
        }
        if kind == DocKind::Chart
            && !matches!(
                serde_json::from_str::<serde_json::Value>(text),
                Ok(serde_json::Value::Object(_))
            )
        {
            return Err(DocError::BadChart);
        }
        Ok(())
    }

    /// The thread and message must exist, be readable by the creator and belong together.
    async fn check_origin(&self, view: &View, origin: &Origin) -> Result<(), DocError> {
        let thread = view
            .node(origin.thread.into())
            .await?
            .filter(|n| n.ty.as_str() == "Thread");
        let turn = view
            .node(origin.message.into())
            .await?
            .filter(|n| n.ty.as_str() == "Turn");
        let (Some(_), Some(turn)) = (thread, turn) else {
            return Err(DocError::BadOrigin);
        };
        let of = turn
            .props
            .get("thread")
            .and_then(|v| serde_json::from_value::<NodeId>(v.clone()).ok());
        if of != Some(NodeId::from(origin.thread)) {
            return Err(DocError::BadOrigin);
        }
        Ok(())
    }

    /// The source records for one version's text.
    fn version_sources(
        &self,
        id: ItemId,
        n: u32,
        text: &str,
        at: DateTime<Utc>,
    ) -> (Vec<Source>, usize) {
        let parts = chunk(text, self.limits.chunk_chars);
        let n_parts = parts.len();
        let sources = parts
            .into_iter()
            .enumerate()
            .map(|(i, part)| Source {
                id: version_source_id(id, n, i, &part),
                kind: SourceKind::Upload,
                uri: Some(uri_of(id)),
                content: SourceContent::Inline {
                    text: part,
                    language: "und".to_owned(),
                },
                author: None,
                captured_at: at,
            })
            .collect();
        (sources, n_parts)
    }

    /// Makes a document: version 1 of text written in the app. Placement, labels and the
    /// right to write there are checked as for an upload.
    pub async fn create_document(
        &self,
        ctx: &TenantCtx,
        new: NewDocument,
    ) -> Result<Saved, DocError> {
        let new = NewDocument {
            name: clean_name(&new.name),
            ..new
        };
        self.create_as(ctx, new, ItemId::new(), None).await
    }

    /// [`Files::create_document`] under a given id, and as a shared entry when `entry` is set.
    /// The name is used as given.
    pub(crate) async fn create_as(
        &self,
        ctx: &TenantCtx,
        new: NewDocument,
        id: ItemId,
        entry: Option<EntryInfo>,
    ) -> Result<Saved, DocError> {
        let person = person_of(ctx)?;
        self.check_text(new.kind, &new.text)?;
        let note = clean_note(new.note.clone())?;
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let plan = self.plan(&view, person, &new.placement).await?;
        self.check_write(view.principal(), &plan)?;
        self.require_labels_held(view.principal(), &new.labels)?;
        if let Some(origin) = &new.origin {
            self.check_origin(&view, origin).await?;
        }

        let tenant = ctx.tenant();
        let rev = new_rev();
        self.vault
            .put_secret(tenant, &ver_secret(id, &rev), &new.text)
            .await
            .map_err(FilesError::from)?;
        let (sources, parts) = self.version_sources(id, 1, &new.text, new.now);
        let item = Item {
            id,
            document: DocumentId::new(),
            title: new.name,
            mime: new.kind.mime().to_owned(),
            size: new.text.len() as u64,
            uploader: person,
            placement: new.placement,
            labels: new.labels.clone(),
            extraction: Extraction::Done {
                chars: new.text.chars().count(),
                parts,
            },
            sources: sources.iter().map(|s| s.id).collect(),
            uploaded_at: new.now,
            entry,
        };
        let doc = DocBody {
            kind: new.kind,
            version: 1,
            dropped_through: 0,
            versions: vec![VerBody {
                n: 1,
                author: Some(person),
                at: new.now,
                note,
                size: new.text.len() as u64,
                rev: rev.clone(),
            }],
            origin: new.origin,
            retired: Vec::new(),
        };
        let written =
            retry_doc(|| self.write_document(ctx, person, &item, &doc, &sources, &plan)).await;
        match written {
            Ok((item, commit)) => Ok(Saved {
                version: 1,
                commit,
                new_sources: item.sources.clone(),
                erased: Erased::default(),
                ingest: item.is_ingested(),
                item,
            }),
            Err(e) => {
                if let Err(cleanup) = self
                    .drop_versions(tenant, id, std::iter::once(rev.as_str()))
                    .await
                {
                    tracing::warn!(error = %cleanup, "could not remove the text of a failed document");
                }
                Err(e)
            }
        }
    }

    async fn write_document(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        item: &Item,
        doc: &DocBody,
        sources: &[Source],
        plan: &Plan,
    ) -> Result<(Item, CommitId), DocError> {
        let system = sys(ctx);
        let head = self.head(&system).await?;
        let mut item = item.clone();
        let mut tx = self
            .graph
            .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(person), &head)
            .await?;
        if let Some(replaces) = item.entry.as_ref().map(|e| e.replaces) {
            let view = self.graph.view(&system, &Ref::Commit(head.clone())).await?;
            // The id may be the caller's own: it must be new at the head this commit is pinned to.
            if view.node(item.id.into()).await?.is_some() {
                return Err(DocError::IdTaken);
            }
            let mut revs = Revs::at(&view).await?;
            if let Some(old) = replaces {
                let mut old = self.stored_in(&view, old).await?;
                match old.item.entry.as_mut() {
                    Some(e) if e.state == EntryState::Active => {
                        e.state = EntryState::Replaced;
                        e.replaced_by = Some(item.id);
                    }
                    _ => return Err(DocError::EntryNotActive),
                }
                revs.bump(&mut old.item, Some(person), item.uploaded_at);
                tx.put_node(old.to_node()?)?;
            }
            let at = item.uploaded_at;
            revs.bump(&mut item, Some(person), at);
            revs.store(&mut tx)?;
        }
        let mut scopes = plan.ids.clone();
        if let Some(team) = plan.ensure_team {
            scopes.insert(
                tx.ensure_scope(ko_kernel::ScopeKind::Team(team), &format!("team:{team}"))?,
            );
        }
        tx.put(Record {
            value: Document {
                id: item.document,
                title: item.title.clone(),
                uri: Some(uri_of(item.id)),
                connector: None,
                mime: Some(item.mime.clone()),
            },
            labels: item.labels.clone(),
            scopes: scopes.clone(),
        })?;
        for source in sources {
            tx.add_source(Record {
                value: source.clone(),
                labels: item.labels.clone(),
                scopes: scopes.clone(),
            })?;
            tx.link(DERIVED_FROM, source.id.into(), item.document.into());
        }
        let stored = Stored {
            item: item.clone(),
            hash: None,
            attempts: 0,
            scopes,
            doc: Some(doc.clone()),
            chunked: false,
            media: None,
            requeued: 0,
        };
        tx.put_node(stored.to_node()?)?;
        match item.placement {
            Placement::Thread(t) => {
                tx.link(ATTACHED_TO, item.id.into(), t.into());
            }
            Placement::Interview(i) => {
                tx.link(ATTACHED_TO, item.id.into(), i.into());
            }
            _ => {}
        }
        // Not `derived_from` the sources: the graph deletes a non-kernel node whose creating
        // commit derives only from sources that are all erased, and the item outlives its
        // first version (an upload's commit has none either).
        let commit = tx
            .commit_at(
                Cause::Human,
                "create document",
                Vec::new(),
                item.uploaded_at,
            )
            .await?
            .id;
        Ok((item, commit))
    }

    /// Saves `text` as the next version. `base_version` must be the current one: another save
    /// that landed first is a [`DocError::Conflict`] naming the current number, and nothing is
    /// written. Only the item's owner or an admin who can read it may save. The first save of an
    /// uploaded Markdown, plain text or CSV file keeps the upload as version 1.
    pub async fn save_text(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        text: String,
        base_version: u32,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Saved, DocError> {
        self.save(ctx, id, Change::Text(text), base_version, note, now, None)
            .await
    }

    /// Saves the text of version `n` as the next version (history is not rewritten).
    pub async fn restore_version(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        n: u32,
        base_version: u32,
        now: DateTime<Utc>,
    ) -> Result<Saved, DocError> {
        self.save(ctx, id, Change::Restore(n), base_version, None, now, None)
            .await
    }

    /// `edit` changes the entry's own fields in the same commit (spec 0235).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn save(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        change: Change,
        base_version: u32,
        note: Option<String>,
        now: DateTime<Utc>,
        edit: Option<&Edit>,
    ) -> Result<Saved, DocError> {
        let person = person_of(ctx)?;
        let note = clean_note(note)?;
        let (stored, view) = self.read(ctx, id).await?;
        if !Self::may_edit(&view, &stored) {
            return Err(FilesError::NotUploader.into());
        }
        // The item's labels are held by anyone who can read it; checked as at upload anyway.
        self.require_labels_held(view.principal(), &stored.item.labels)?;
        let kind = Self::kind_of(&stored).ok_or(DocError::NotEditable)?;
        if stored.doc.is_none() && !matches!(stored.item.extraction, Extraction::Done { .. }) {
            return Err(match stored.item.extraction {
                Extraction::Pending => DocError::NotReady,
                _ => DocError::NotEditable,
            });
        }
        let current = stored.doc.as_ref().map_or(1, |d| d.version);
        if current != base_version {
            return Err(DocError::Conflict { current });
        }
        let text = match change {
            Change::Text(t) => t,
            Change::Restore(n) => self.version_text(ctx, &stored, n).await?,
        };
        self.check_text(kind, &text)?;
        if stored.item.entry.is_some() && text.len() > MAX_ENTRY_TEXT_BYTES {
            return Err(entry_too_long(text.len()));
        }

        let tenant = ctx.tenant();
        let rev = new_rev();
        let mut made: Vec<String> = Vec::new();
        self.vault
            .put_secret(tenant, &ver_secret(id, &rev), &text)
            .await
            .map_err(FilesError::from)?;
        made.push(rev.clone());
        // An upload edited for the first time: its extracted text becomes version 1.
        let first = if stored.doc.is_none() {
            let v1 = self.text(ctx, id).await?.ok_or(DocError::NotEditable)?;
            let rev1 = new_rev();
            self.vault
                .put_secret(tenant, &ver_secret(id, &rev1), &v1)
                .await
                .map_err(FilesError::from)?;
            made.push(rev1.clone());
            Some(rev1)
        } else {
            None
        };

        let w = Write {
            text,
            note,
            author: person,
            now,
        };
        let outcome = retry_doc(|| {
            self.write_version(
                ctx,
                id,
                kind,
                base_version,
                &w,
                &rev,
                first.as_deref(),
                edit,
            )
        })
        .await;
        let (item, version, commit, new_sources, retired, dropped) = match outcome {
            Ok(done) => done,
            Err(e) => {
                if let Err(cleanup) = self
                    .drop_versions(tenant, id, made.iter().map(String::as_str))
                    .await
                {
                    tracing::warn!(error = %cleanup, "could not remove the text of a refused save");
                }
                return Err(e);
            }
        };
        // The commit is made. What follows finishes it and can be finished later.
        let erased = self.erase_retired(ctx, id, retired, now).await;
        if let Err(e) = self
            .drop_versions(tenant, id, dropped.iter().map(String::as_str))
            .await
        {
            tracing::warn!(error = %e, "could not remove the text of a version past the limit");
        }
        let item = self.get_system(ctx, item.id).await.unwrap_or(item);
        Ok(Saved {
            ingest: item.is_ingested(),
            item,
            version,
            commit,
            new_sources,
            erased,
        })
    }

    /// One commit: the new version's sources, the item's new current text and version row. All
    /// the checks are made again on the head the commit is pinned to.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    async fn write_version(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        kind: DocKind,
        base_version: u32,
        w: &Write,
        rev: &str,
        first: Option<&str>,
        edit: Option<&Edit>,
    ) -> Result<
        (
            Item,
            u32,
            CommitId,
            Vec<SourceId>,
            Vec<SourceId>,
            Vec<String>,
        ),
        DocError,
    > {
        let system = sys(ctx);
        let head = self.head(&system).await?;
        let view = self.graph.view(&system, &Ref::Commit(head.clone())).await?;
        let mut stored = self.stored_in(&view, id).await?;
        let mut doc = match stored.doc.clone() {
            Some(doc) => doc,
            None => {
                // The upload, as version 1.
                let rev1 = first.ok_or(DocError::NotEditable)?;
                DocBody {
                    kind,
                    version: 1,
                    dropped_through: 0,
                    versions: vec![VerBody {
                        n: 1,
                        author: Some(stored.item.uploader),
                        at: stored.item.uploaded_at,
                        note: None,
                        size: stored.item.size,
                        rev: rev1.to_owned(),
                    }],
                    origin: None,
                    retired: Vec::new(),
                }
            }
        };
        if doc.version != base_version {
            return Err(DocError::Conflict {
                current: doc.version,
            });
        }
        let n = doc.version + 1;
        let (sources, parts) = self.version_sources(id, n, &w.text, w.now);
        let new_ids: Vec<SourceId> = sources.iter().map(|s| s.id).collect();

        // What this version replaces is erased after the commit; recorded in it.
        let mut retired = std::mem::take(&mut doc.retired);
        retired.extend(stored.item.sources.iter().copied());
        doc.retired = retired.clone();
        doc.version = n;
        doc.versions.push(VerBody {
            n,
            author: Some(w.author),
            at: w.now,
            note: w.note.clone(),
            size: w.text.len() as u64,
            rev: rev.to_owned(),
        });
        let mut dropped = Vec::new();
        while doc.versions.len() > self.max_versions {
            let old = doc.versions.remove(0);
            doc.dropped_through = old.n;
            dropped.push(old.rev);
        }
        stored.item.sources = new_ids.clone();
        stored.item.size = w.text.len() as u64;
        stored.item.extraction = Extraction::Done {
            chars: w.text.chars().count(),
            parts,
        };
        // Equal bytes are no longer what the node holds: no duplicate match on the old upload.
        stored.hash = None;
        stored.doc = Some(doc);
        // Any new version of a shared entry is a change its readers must hear of (spec 0235).
        let title = stored.item.title.clone();
        if let Some(edit) = edit {
            edit.apply_to(&mut stored)?;
        }
        let mut revs = None;
        if stored.item.entry.is_some() {
            let mut r = Revs::at(&view).await?;
            r.bump(&mut stored.item, Some(w.author), w.now);
            revs = Some(r);
        }

        let mut tx = self
            .graph
            .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(w.author), &head)
            .await?;
        for source in &sources {
            tx.add_source(Record {
                value: source.clone(),
                labels: stored.item.labels.clone(),
                scopes: stored.scopes.clone(),
            })?;
            tx.link(DERIVED_FROM, source.id.into(), stored.item.document.into());
        }
        if let Some(revs) = &revs {
            revs.store(&mut tx)?;
        }
        if stored.item.title != title {
            rename_document(&view, &mut tx, &stored.item).await?;
        }
        tx.put_node(stored.to_node()?)?;
        let commit = tx
            .commit_at(Cause::Human, "save document", new_ids.clone(), w.now)
            .await?
            .id;
        Ok((stored.item, n, commit, new_ids, retired, dropped))
    }

    /// Erases superseded sources (retracting what was drawn from them), then forgets them on the
    /// item. A source that could not be erased stays on the item and is tried again by the next
    /// save or by erasing the item.
    async fn erase_retired(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        retired: Vec<SourceId>,
        now: DateTime<Utc>,
    ) -> Erased {
        let system = sys(ctx);
        let mut erased = Erased::default();
        let mut done: Vec<SourceId> = Vec::new();
        for source in retired {
            match self
                .graph
                .erase_source_for(&system, source, now, ErasureOrigin::Source)
                .await
            {
                Ok(e) => {
                    if !e.already_erased {
                        erased.sources_erased += 1;
                    }
                    erased.retracted_claims.extend(e.retracted_claims);
                    erased.commits.extend(e.commit);
                    done.push(source);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "a superseded source could not be erased yet");
                    break;
                }
            }
        }
        if !done.is_empty()
            && let Err(e) = retry(|| self.clear_retired(ctx, id, &done, now)).await
        {
            tracing::warn!(error = %e, "could not clear the erased sources from the document");
        }
        erased
    }

    async fn clear_retired(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        done: &[SourceId],
        now: DateTime<Utc>,
    ) -> Result<(), FilesError> {
        let system = sys(ctx);
        let head = self.head(&system).await?;
        let view = self.graph.view(&system, &Ref::Commit(head.clone())).await?;
        let mut stored = match self.stored_in(&view, id).await {
            Ok(s) => s,
            // Erased meanwhile: nothing to clear.
            Err(FilesError::UnknownItem(_)) => return Ok(()),
            Err(e) => return Err(e),
        };
        let Some(doc) = stored.doc.as_mut() else {
            return Ok(());
        };
        let before = doc.retired.len();
        doc.retired.retain(|s| !done.contains(s));
        if doc.retired.len() == before {
            return Ok(());
        }
        let uploader = stored.item.uploader;
        let mut tx = self
            .graph
            .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(uploader), &head)
            .await?;
        tx.put_node(stored.to_node()?)?;
        tx.commit_at(Cause::Human, "settle document versions", Vec::new(), now)
            .await?;
        Ok(())
    }

    // ---- people ------------------------------------------------------------------------

    /// Removes `person` as the author, and the notes they wrote, from every version of every
    /// document (erasing a person; reads already hide them once the person is marked erased).
    /// One commit with an erasure mark, so the purge rewrites older stored versions of the
    /// nodes too. Needs a system ctx or `Action::Erase`. `None` when there was nothing to do.
    pub async fn erase_person_authorship(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<Option<CommitId>, FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        if !view.principal().system {
            self.graph.authorizer().authorize(
                view.principal(),
                Action::Erase,
                &Resource::of_type(ITEM_TYPE),
                (),
            )?;
        }
        retry(|| async {
            let system = sys(ctx);
            let head = self.head(&system).await?;
            let at = Ref::Commit(head.clone());
            let store = self.graph.system_store(&system)?;
            let mut blanked: Vec<NodeId> = Vec::new();
            let mut nodes = Vec::new();
            let mut revs = Revs::at(&self.graph.view(&system, &at).await?).await?;
            let mut entries = false;
            for node in store
                .nodes_by_type(&system, &at, &TypeName::new(ITEM_TYPE))
                .await?
            {
                let Some(mut stored) = Stored::from_node(&node)? else {
                    continue;
                };
                let Some(doc) = stored.doc.as_mut() else {
                    continue;
                };
                let mut hit = false;
                for v in doc.versions.iter_mut().filter(|v| v.author == Some(person)) {
                    v.author = None;
                    v.note = None;
                    hit = true;
                }
                // An entry shows its author and who changed it last.
                if let Some(e) = &stored.item.entry
                    && (hit || stored.item.uploader == person || e.changed_by == Some(person))
                {
                    let by = e.changed_by.filter(|p| *p != person);
                    let at = e.changed_at;
                    revs.bump(&mut stored.item, by, at);
                    entries = true;
                    hit = true;
                }
                if hit {
                    blanked.push(node.id);
                    nodes.push(stored.to_node()?);
                }
            }
            if nodes.is_empty() {
                return Ok(None);
            }
            let mut tx = self
                .graph
                .tx_at(&system, &BranchName::main(), &head)
                .await?;
            for node in nodes {
                tx.put_node(node)?;
            }
            if entries {
                revs.store(&mut tx)?;
            }
            tx.put_node(ErasureMark::text(person, blanked, now.timestamp_millis()).to_node()?)?;
            Ok(Some(
                tx.commit_at(
                    Cause::Human,
                    "erase authorship of document versions",
                    Vec::new(),
                    now,
                )
                .await?
                .id,
            ))
        })
        .await
    }
}
