//! Listing, filtering, searching and paging files without reading every file record (spec 0194).
//!
//! # Where things live
//!
//! A file's record is one `FileItem` node in the tenant's graph store (metadata only). Its text
//! is in sealed `Source` nodes (ciphertext in the store, opened with the vault). The graph's
//! text index (ADR 0017) indexes the strings of node properties, so it holds file *names* but
//! not file text: the text is sealed. This module keeps two derived structures per tenant and
//! per process, both rebuilt from the graph when absent (like the text index):
//!
//! * the **catalog**: one small row per readable-or-not item (id, time, name, size, type,
//!   reading state, uploader, placement, labels, scopes). Type, time, status, owner, placement
//!   and name filters, the sort order, the cursor and `total` are answered from it, so a page of
//!   50 reads 50 records, however many files there are.
//! * the **content index**: a text index of each item's extracted words (not the text), built
//!   the first time someone searches content and kept current from then on.
//!
//! Both follow `main` the way the text index does: they remember the commit they reflect and
//! read only the nodes that changed since (`ko_index::changes_since`).
//!
//! # Permissions
//!
//! The catalog and the content index only produce candidate ids. A candidate is kept only if the
//! caller's principal may read a node with the item's labels and scopes (the graph's own
//! authorizer, the same decision `View::node` makes) and the team rule of `visible` holds; the
//! page's records are then read again through the caller's view, which decides again. Text (the
//! snippet) is read only for items on the returned page.
//!
//! # Erasure
//!
//! An erased item is a tombstone: the next catch-up drops it from the catalog and purges its
//! words from the content index (`TextIndex::purge`: no term that only it had remains). A hit
//! the index still held is dropped when the record is read (a tombstone reads as unknown), and
//! a snippet is cut from the text as it is now, never from the index.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use ko_graph::{ROLE_ADMIN, View};
use ko_index::{Delta, IndexError, TantivyTextIndex, TextDoc, TextIndex, changes_since};
use ko_kernel::{
    CommitId, LabelSet, Node, NodeId, PersonId, Props, ScopeId, SourceContent, SourceId, TenantCtx,
    TenantId, TypeName,
};
use ko_policy::{Action, Principal};
use ko_store::{Ref, Store, StoreError};

use crate::docs::{DocState, Origin, kind_from, may_edit_by};
use crate::error::FilesError;
use crate::files::Files;
use crate::item::{ITEM_TYPE, Stored};
use crate::types::{Extraction, Item, ItemId, Placement, PlacementKind, ThreadId};

/// Ids read from the store in one call while the catalog catches up.
const READ_CHUNK: usize = 2_000;
/// Longest snippet, in characters, and how much is shown before the first matching word.
const SNIPPET_CHARS: usize = 160;
const SNIPPET_LEAD: usize = 50;

// ---------------------------------------------------------------- types

/// The kinds of file the Files screen filters by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileGroup {
    Pdf,
    Documents,
    Spreadsheets,
    Images,
    Audio,
    /// Videos (spec 0214).
    Video,
    Other,
}

impl FileGroup {
    /// `pdf`, `documents`, `spreadsheets`, `images`, `audio`, `video` or `other`.
    pub fn parse(word: &str) -> Option<FileGroup> {
        Some(match word {
            "pdf" => FileGroup::Pdf,
            "documents" => FileGroup::Documents,
            "spreadsheets" => FileGroup::Spreadsheets,
            "images" => FileGroup::Images,
            "audio" => FileGroup::Audio,
            "video" => FileGroup::Video,
            "other" => FileGroup::Other,
            _ => return None,
        })
    }
}

/// The group a file belongs to, from its detected media type; for a type the upload path could
/// not name (`application/octet-stream`, for example an old binary `.doc`) from its extension.
pub fn file_group(mime: &str, name: &str) -> FileGroup {
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if m == "application/pdf" {
        return FileGroup::Pdf;
    }
    if m.starts_with("image/") {
        return FileGroup::Images;
    }
    if m.starts_with("audio/") {
        return FileGroup::Audio;
    }
    if m.starts_with("video/") {
        return FileGroup::Video;
    }
    if m.contains("spreadsheetml")
        || m == "application/vnd.ms-excel"
        || m == "application/vnd.oasis.opendocument.spreadsheet"
        || m == "text/csv"
        || m == "text/tab-separated-values"
    {
        return FileGroup::Spreadsheets;
    }
    if m.contains("wordprocessingml")
        || m == "application/msword"
        || m == "application/rtf"
        || m == "application/vnd.oasis.opendocument.text"
        || m.starts_with("text/")
    {
        return FileGroup::Documents;
    }
    if m == "application/octet-stream" || m.is_empty() {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        return match ext.as_str() {
            "pdf" => FileGroup::Pdf,
            "doc" | "docx" | "rtf" | "odt" | "txt" | "md" | "markdown" => FileGroup::Documents,
            "xls" | "xlsx" | "ods" | "csv" | "tsv" => FileGroup::Spreadsheets,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" => FileGroup::Images,
            "mp3" | "wav" | "ogg" | "flac" | "m4a" => FileGroup::Audio,
            "mp4" | "mov" | "webm" | "mkv" | "m4v" => FileGroup::Video,
            _ => FileGroup::Other,
        };
    }
    FileGroup::Other
}

/// One term of a type filter: a group, or a media type prefix such as `audio/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeTerm {
    Group(FileGroup),
    Prefix(String),
}

/// What reading a file has come to, for the status filter. A file with no text to find is none
/// of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadState {
    Done,
    Waiting,
    Failed,
}

impl ReadState {
    pub fn of(e: &Extraction) -> Option<ReadState> {
        match e {
            Extraction::Done { .. } => Some(ReadState::Done),
            Extraction::Pending => Some(ReadState::Waiting),
            Extraction::Failed { .. } => Some(ReadState::Failed),
            Extraction::None { .. } => None,
        }
    }
}

/// The order of a listing. Every order ends on the id, so no two items tie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileSort {
    /// Newest upload first.
    #[default]
    Newest,
    Oldest,
    /// The name folded to lower case, A to Z.
    Name,
    /// Largest first.
    Size,
}

/// Where an item stands in an order: enough to say what comes after it, so a page boundary can
/// travel in a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePos {
    pub micros: i64,
    /// The name folded to lower case; only meaningful for the name order.
    pub name: String,
    pub size: u64,
    pub id: ItemId,
}

impl FilePos {
    pub fn of(i: &Item, sort: FileSort) -> FilePos {
        FilePos {
            micros: i.uploaded_at.timestamp_micros(),
            name: if sort == FileSort::Name {
                i.title.to_lowercase()
            } else {
                String::new()
            },
            size: i.size,
            id: i.id,
        }
    }

    pub fn cmp_by(&self, other: &FilePos, sort: FileSort) -> Ordering {
        match sort {
            FileSort::Newest => other.micros.cmp(&self.micros).then(other.id.cmp(&self.id)),
            FileSort::Oldest => self.micros.cmp(&other.micros).then(self.id.cmp(&other.id)),
            FileSort::Name => self.name.cmp(&other.name).then(self.id.cmp(&other.id)),
            FileSort::Size => other.size.cmp(&self.size).then(other.id.cmp(&self.id)),
        }
    }
}

/// What a text query looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchIn {
    /// Part of the file name.
    Name,
    /// The words of the extracted text.
    Content,
    /// Either.
    #[default]
    All,
}

/// A question for `Files::search`. Every field narrows; the default asks for everything the
/// caller may read, newest first, one page of 50.
#[derive(Debug, Clone)]
pub struct FileQuery {
    /// Only files added by this person.
    pub uploader: Option<PersonId>,
    /// Only files added by anyone else.
    pub not_uploader: Option<PersonId>,
    pub placement: Option<PlacementKind>,
    /// A file matching any term is listed; empty means any type.
    pub types: Vec<TypeTerm>,
    /// Added at or after.
    pub since: Option<DateTime<Utc>>,
    /// Added before.
    pub until: Option<DateTime<Utc>>,
    pub status: Option<ReadState>,
    pub sort: FileSort,
    /// The page starts after this position (in `sort` order).
    pub after: Option<FilePos>,
    pub limit: usize,
    /// Search text: a part of a name, or the words to find in the content. Blank is no search.
    pub text: Option<String>,
    pub search_in: SearchIn,
    /// Only documents made from this thread (their `origin`). A caller who cannot read the
    /// thread gets an empty page, the same as for a thread nothing was made from (ADR 0021).
    pub origin_thread: Option<ThreadId>,
}

impl Default for FileQuery {
    fn default() -> Self {
        Self {
            uploader: None,
            not_uploader: None,
            placement: None,
            types: Vec::new(),
            since: None,
            until: None,
            status: None,
            sort: FileSort::Newest,
            after: None,
            limit: 50,
            text: None,
            search_in: SearchIn::All,
            origin_thread: None,
        }
    }
}

/// Why a file is in the answer to a text query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Match {
    /// The name holds the text.
    Name,
    /// Every word of the query is in the file's text; `snippet` is a short piece of it around
    /// the first one.
    Content { snippet: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileHit {
    pub item: Item,
    /// `None` when the query had no text.
    pub matched: Option<Match>,
    /// Kind, version, whether the caller may save and where it came from: what
    /// `Files::doc_state` says, answered from the catalog and the page's own records (the
    /// origin only when the caller can read that thread; one batched read for the page).
    pub doc: DocState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FilePage {
    pub hits: Vec<FileHit>,
    /// How many files match every filter and the caller may read, before paging.
    pub total: usize,
    /// More files follow this page (in the same order).
    pub more: bool,
}

// ---------------------------------------------------------------- the catalog

/// What the catalog holds about one item.
struct Entry {
    micros: i64,
    name_lower: String,
    mime: String,
    size: u64,
    uploader: PersonId,
    placement: Placement,
    group: FileGroup,
    state: Option<ReadState>,
    sources: Vec<SourceId>,
    labels: LabelSet,
    scopes: BTreeSet<ScopeId>,
    /// The thread and message a document was made from (for the `origin_thread` filter and to
    /// know which threads a page must check).
    origin: Option<Origin>,
}

impl Entry {
    fn of(s: &Stored) -> Entry {
        let i = &s.item;
        Entry {
            micros: i.uploaded_at.timestamp_micros(),
            name_lower: i.title.to_lowercase(),
            mime: i.mime.clone(),
            size: i.size,
            uploader: i.uploader,
            placement: i.placement,
            group: file_group(&i.mime, &i.title),
            state: ReadState::of(&i.extraction),
            sources: i.sources.clone(),
            labels: i.labels.clone(),
            scopes: s.scopes.clone(),
            origin: s.doc.as_ref().and_then(|d| d.origin),
        }
    }

    fn pos(&self, id: ItemId, sort: FileSort) -> FilePos {
        FilePos {
            micros: self.micros,
            name: if sort == FileSort::Name {
                self.name_lower.clone()
            } else {
                String::new()
            },
            size: self.size,
            id,
        }
    }

    /// Whether the content index must be told about a change from `old` to `self`.
    fn text_differs(&self, old: &Entry) -> bool {
        self.sources != old.sources || self.state != old.state
    }
}

#[derive(Default)]
struct TenantState {
    /// The commit of `main` the catalog reflects.
    commit: Option<CommitId>,
    items: HashMap<ItemId, Entry>,
    /// The content index is wanted (someone searched content) and what it must still learn.
    content: ContentState,
}

#[derive(Default)]
struct ContentState {
    wanted: bool,
    /// The index holds every item as of `dirty` and `forgotten` being empty.
    built: bool,
    /// Items whose words must be (re)written.
    dirty: BTreeSet<ItemId>,
    /// Items that were erased (or are gone): their words must be purged.
    forgotten: BTreeSet<NodeId>,
}

/// The per-tenant derived state of one `Files`, shared by its clones.
pub(crate) struct Catalog {
    tenants: Mutex<HashMap<TenantId, Arc<tokio::sync::Mutex<TenantState>>>>,
    content: TantivyTextIndex,
}

impl Catalog {
    pub(crate) fn new() -> Self {
        Self {
            tenants: Mutex::new(HashMap::new()),
            content: TantivyTextIndex::in_memory(),
        }
    }

    fn cell(&self, tenant: TenantId) -> Arc<tokio::sync::Mutex<TenantState>> {
        let mut map = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
        map.entry(tenant).or_default().clone()
    }

    /// Items the content index holds for `tenant` (for tests and measurements).
    pub(crate) async fn indexed_docs(&self, tenant: TenantId) -> Result<usize, FilesError> {
        self.content.len(tenant).await.map_err(index_error)
    }

    /// An item was erased by this process: forget it now (the next catch-up would too).
    pub(crate) async fn erased(&self, tenant: TenantId, item: ItemId) {
        let cell = self.cell(tenant);
        let mut st = cell.lock().await;
        let id: NodeId = item.into();
        if st.items.remove(&item).is_some() || st.content.built {
            st.content.dirty.remove(&item);
            st.content.forgotten.insert(id);
        }
        if st.content.built
            && let Err(e) = purge_forgotten(&self.content, tenant, &mut st.content).await
        {
            tracing::warn!(error = %e, "could not purge an erased file from the content index");
            st.content.built = false;
        }
    }
}

fn index_error(e: IndexError) -> FilesError {
    match e {
        IndexError::Store(s) => FilesError::Store(s),
        other => FilesError::Store(StoreError::Backend(format!("file index: {other}"))),
    }
}

/// Purges the words of the forgotten items. A purge that could not remove every file holding old
/// terms is an error: the caller clears and rebuilds.
async fn purge_forgotten(
    index: &TantivyTextIndex,
    tenant: TenantId,
    c: &mut ContentState,
) -> Result<(), IndexError> {
    if c.forgotten.is_empty() {
        return Ok(());
    }
    let ids: Vec<NodeId> = c.forgotten.iter().copied().collect();
    index.purge(tenant, &ids).await?;
    c.forgotten.clear();
    Ok(())
}

// ---------------------------------------------------------------- Files

impl Files {
    /// One page of the items the caller may read that match `q`, in `q.sort` order, with how many
    /// match in all.
    ///
    /// Filters, order, cursor and `total` come from the catalog (no file record is read for
    /// them); the page's records are read in one call through the caller's view, which decides
    /// again what the caller may read. A text query matches names (a part of the name) and/or
    /// content (every word of the query in the extracted text), per `q.search_in`; a content hit
    /// carries a snippet cut from the text as it is now.
    pub async fn search(&self, ctx: &TenantCtx, q: &FileQuery) -> Result<FilePage, FilesError> {
        let system = ctx.with_actor(ko_kernel::Actor::System);
        let tenant = ctx.tenant();
        let needle = q
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let by_name = needle.is_some() && q.search_in != SearchIn::Content;
        let by_content = needle.is_some() && q.search_in != SearchIn::Name;

        let cell = self.catalog.cell(tenant);
        let mut readable_threads: HashSet<NodeId> = HashSet::new();
        // The rows that match, in order, and the view that decided who may read them.
        let (rows, total, view, threads) = {
            let mut st = cell.lock().await;
            if by_content {
                st.content.wanted = true;
            }
            self.sync_catalog(&system, &mut st).await?;
            if st.content.wanted {
                self.sync_content(&system, &mut st).await?;
            }
            let view = self.graph.view(ctx, &Ref::main()).await?;
            // A thread the caller cannot read has no documents for them: one read, and the
            // answer is the empty page whatever was made from it.
            if let Some(thread) = q.origin_thread {
                let nid: NodeId = thread.into();
                if view.node(nid).await?.is_none() {
                    return Ok(FilePage {
                        hits: Vec::new(),
                        total: 0,
                        more: false,
                    });
                }
                readable_threads.insert(nid);
            }
            let content_hits: Option<HashSet<NodeId>> = match (&needle, by_content) {
                (Some(text), true) => {
                    let found = self
                        .catalog
                        .content
                        .search_all(
                            tenant,
                            text,
                            Some(&[TypeName::new(ITEM_TYPE)]),
                            st.items.len().max(1),
                        )
                        .await
                        .map_err(index_error)?;
                    Some(found.into_iter().map(|(id, _)| id).collect())
                }
                _ => None,
            };
            let name_needle = needle.as_ref().map(|n| n.to_lowercase());
            let mut rows: Vec<(FilePos, ItemId, bool)> = Vec::new();
            for (id, e) in &st.items {
                if !self.admits(q, e) || !readable(&self.graph, &view, *id, e) {
                    continue;
                }
                let in_name = by_name
                    && name_needle
                        .as_deref()
                        .is_some_and(|n| e.name_lower.contains(n));
                let in_content = content_hits
                    .as_ref()
                    .is_some_and(|h| h.contains(&NodeId::from(*id)));
                if needle.is_some() && !(in_name || in_content) {
                    continue;
                }
                // A name match is shown as a name match; content is only read when it is the
                // reason.
                rows.push((e.pos(*id, q.sort), *id, in_content && !in_name));
            }
            rows.sort_by(|a, b| a.0.cmp_by(&b.0, q.sort));
            let total = rows.len();
            let start = match &q.after {
                Some(c) => rows.partition_point(|(p, _, _)| p.cmp_by(c, q.sort).is_le()),
                None => 0,
            };
            let limit = q.limit.max(1);
            let rest = rows.len() - start;
            let more = rest > limit;
            let page: Vec<(ItemId, bool)> = rows
                .into_iter()
                .skip(start)
                .take(limit)
                .map(|(_, id, content_only)| (id, content_only))
                .collect();
            // The threads the page's documents came from, each once, that are not yet known
            // to be readable: read together with the page's records.
            let mut threads: Vec<NodeId> = Vec::new();
            for (id, _) in &page {
                if let Some(o) = st.items.get(id).and_then(|e| e.origin) {
                    let t: NodeId = o.thread.into();
                    if !readable_threads.contains(&t) && !threads.contains(&t) {
                        threads.push(t);
                    }
                }
            }
            ((page, more), total, view, threads)
        };
        let (page, more) = rows;

        // The records of the page, and the threads of their origins, in one call, through the
        // caller's view.
        let mut ids: Vec<NodeId> = page.iter().map(|(id, _)| NodeId::from(*id)).collect();
        let n = ids.len();
        ids.extend(threads.iter().copied());
        let mut nodes = view.nodes(&ids).await?;
        let thread_nodes = nodes.split_off(n);
        for (t, node) in threads.iter().zip(thread_nodes) {
            if node.is_some() {
                readable_threads.insert(*t);
            }
        }
        let words = needle.as_deref().map(words_of).unwrap_or_default();
        let mut hits = Vec::with_capacity(page.len());
        for ((id, content_only), node) in page.iter().zip(nodes) {
            let Some(node) = node else { continue };
            let Some(stored) = Stored::from_node(&node)? else {
                continue;
            };
            if !visible_to(view.principal(), &stored) || stored.item.id != *id {
                continue;
            }
            let matched = if needle.is_none() {
                None
            } else if *content_only {
                let timed = stored.media.is_some();
                match self
                    .snippet(&system, &stored.item.sources, &words, timed)
                    .await?
                {
                    Some(snippet) => Some(Match::Content { snippet }),
                    // The words are not in the text any more: not a hit.
                    None => continue,
                }
            } else {
                Some(Match::Name)
            };
            let doc = self
                .hit_state(&view, &stored, &mut readable_threads)
                .await?;
            hits.push(FileHit {
                item: stored.item,
                matched,
                doc,
            });
        }
        Ok(FilePage { hits, total, more })
    }

    /// The document fields of a record the caller can read. The origin is kept only when its
    /// thread is readable by the caller: known from the batch read of the page, else one read.
    async fn hit_state(
        &self,
        view: &View,
        stored: &Stored,
        readable: &mut HashSet<NodeId>,
    ) -> Result<DocState, FilesError> {
        let kind = kind_from(stored.doc.as_ref(), &stored.item.mime);
        let ready =
            stored.doc.is_some() || matches!(stored.item.extraction, Extraction::Done { .. });
        let origin = match stored.doc.as_ref().and_then(|d| d.origin) {
            Some(o) => {
                let t: NodeId = o.thread.into();
                if readable.contains(&t) || view.node(t).await?.is_some() {
                    readable.insert(t);
                    Some(o)
                } else {
                    None
                }
            }
            None => None,
        };
        Ok(DocState {
            kind,
            version: stored.doc.as_ref().map_or(1, |d| d.version),
            editable: kind.is_some()
                && ready
                && may_edit_by(view.principal(), stored.item.uploader),
            origin,
        })
    }

    /// The number of items whose words the content index holds (zero before the first content
    /// search of this process). For tests and measurements.
    #[doc(hidden)]
    pub async fn indexed_content_docs(&self, tenant: TenantId) -> Result<usize, FilesError> {
        self.catalog.indexed_docs(tenant).await
    }

    /// The catalog's filters (everything but the permission check and the text query).
    fn admits(&self, q: &FileQuery, e: &Entry) -> bool {
        q.uploader.is_none_or(|u| u == e.uploader)
            && q.not_uploader.is_none_or(|u| u != e.uploader)
            && q.placement.is_none_or(|p| p == e.placement.kind())
            && (q.types.is_empty()
                || q.types.iter().any(|t| match t {
                    TypeTerm::Group(g) => e.group == *g,
                    TypeTerm::Prefix(p) => e.mime.starts_with(p.as_str()),
                }))
            && q.since.is_none_or(|t| e.micros >= t.timestamp_micros())
            && q.until.is_none_or(|t| e.micros < t.timestamp_micros())
            && q.status.is_none_or(|s| e.state == Some(s))
            && q.origin_thread
                .is_none_or(|t| e.origin.is_some_and(|o| o.thread == t))
    }

    /// Brings the catalog to the head of `main`: reads only the nodes that changed since its
    /// commit (everything the first time, or after a purge rewrote history).
    async fn sync_catalog(
        &self,
        system: &TenantCtx,
        st: &mut TenantState,
    ) -> Result<(), FilesError> {
        let store: Arc<dyn Store> = self.graph.system_store(system)?;
        let delta = changes_since(&*store, system, st.commit.as_ref())
            .await
            .map_err(index_error)?;
        match delta {
            Delta::Current => {}
            Delta::Changed { head, ids } => {
                let at = Ref::Commit(head.clone());
                for chunk in ids.chunks(READ_CHUNK) {
                    let nodes = store.get_nodes(system, &at, chunk).await?;
                    for (id, node) in chunk.iter().zip(nodes) {
                        apply(st, *id, node)?;
                    }
                }
                st.commit = Some(head);
            }
            Delta::Rebuild { head, .. } => {
                let at = Ref::Commit(head.clone());
                let nodes = store
                    .nodes_by_type(system, &at, &TypeName::new(ITEM_TYPE))
                    .await?;
                let mut fresh: HashMap<ItemId, Entry> = HashMap::with_capacity(nodes.len());
                for node in nodes {
                    if let Some(stored) = Stored::from_node(&node)? {
                        fresh.insert(stored.item.id, Entry::of(&stored));
                    }
                }
                for id in st.items.keys() {
                    if !fresh.contains_key(id) {
                        st.content.forgotten.insert((*id).into());
                    }
                }
                for (id, e) in &fresh {
                    if st.items.get(id).is_none_or(|old| e.text_differs(old)) {
                        st.content.dirty.insert(*id);
                    }
                }
                st.items = fresh;
                st.commit = Some(head);
            }
        }
        Ok(())
    }

    /// Brings the content index to what the catalog says: builds it from every item the first
    /// time, then rewrites only the items whose text changed and purges the erased ones.
    async fn sync_content(
        &self,
        system: &TenantCtx,
        st: &mut TenantState,
    ) -> Result<(), FilesError> {
        let tenant = system.tenant();
        let index = &self.catalog.content;
        if st.content.built
            && let Err(e) = purge_forgotten(index, tenant, &mut st.content).await
        {
            // The index could not prove the erased words are gone: start it again.
            tracing::warn!(error = %e, "content index purge incomplete; rebuilding it");
            st.content.built = false;
        }
        if !st.content.built {
            index.clear(tenant).await.map_err(index_error)?;
            st.content.forgotten.clear();
            st.content.dirty = st.items.keys().copied().collect();
            st.content.built = true;
        }
        let todo: Vec<ItemId> = std::mem::take(&mut st.content.dirty).into_iter().collect();
        let mut docs: Vec<TextDoc> = Vec::new();
        let mut empty: Vec<NodeId> = Vec::new();
        for id in todo {
            let Some(e) = st.items.get(&id) else { continue };
            let text = if e.state == Some(ReadState::Done) {
                self.source_text(system, &e.sources).await?
            } else {
                None
            };
            match text {
                Some(text) => docs.push(TextDoc {
                    id: id.into(),
                    ty: TypeName::new(ITEM_TYPE),
                    text,
                }),
                None => empty.push(id.into()),
            }
        }
        if !empty.is_empty() {
            index.remove(tenant, &empty).await.map_err(index_error)?;
        }
        for chunk in docs.chunks(500) {
            index
                .upsert(tenant, chunk.to_vec())
                .await
                .map_err(index_error)?;
        }
        if let Some(commit) = st.commit.clone() {
            index
                .set_commit(tenant, commit)
                .await
                .map_err(index_error)?;
        }
        Ok(())
    }

    /// The text of sources, parts joined by blank lines, opened as the system (the caller was
    /// already checked). `None` when there is none (erased, or not text).
    async fn source_text(
        &self,
        system: &TenantCtx,
        sources: &[SourceId],
    ) -> Result<Option<String>, FilesError> {
        let mut parts = Vec::new();
        for source in sources {
            if let Some(rec) = self
                .graph
                .open_source(system, &Ref::main(), *source)
                .await?
                && let SourceContent::Inline { text, .. } = &rec.value.content
            {
                parts.push(text.clone());
            }
        }
        Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
    }

    /// A short piece of the text around the first of `words`, or `None` when the text holds
    /// none of them (it changed, or was erased, since the index saw it). Sources are read one at
    /// a time and reading stops at the first that has a word.
    async fn snippet(
        &self,
        system: &TenantCtx,
        sources: &[SourceId],
        words: &BTreeSet<String>,
        timed: bool,
    ) -> Result<Option<String>, FilesError> {
        for source in sources {
            let Some(rec) = self
                .graph
                .open_source(system, &Ref::main(), *source)
                .await?
            else {
                continue;
            };
            if let SourceContent::Inline { text, .. } = &rec.value.content
                && let Some(s) = snippet_of(text, words, timed)
            {
                return Ok(Some(s));
            }
        }
        Ok(None)
    }
}

/// Applies one changed node to the catalog.
fn apply(st: &mut TenantState, id: NodeId, node: Option<Node>) -> Result<(), FilesError> {
    let item = ItemId::from(id);
    match node {
        Some(n) if n.ty.as_str() == ITEM_TYPE => match Stored::from_node(&n)? {
            Some(stored) => {
                let e = Entry::of(&stored);
                if st.items.get(&item).is_none_or(|old| e.text_differs(old)) {
                    st.content.dirty.insert(item);
                }
                st.items.insert(item, e);
            }
            // A tombstone: erased.
            None => forget(st, item),
        },
        // Some other kind of node: nothing to do (an id the catalog does not hold).
        Some(_) => {}
        None => forget(st, item),
    }
    Ok(())
}

fn forget(st: &mut TenantState, item: ItemId) {
    if st.items.remove(&item).is_some() {
        st.content.dirty.remove(&item);
        st.content.forgotten.insert(item.into());
    }
}

/// Whether the caller's principal may read an item with this entry's labels and scopes: the
/// graph's own read decision (`Authorizer::authorize_node`) on a node that has them, plus the
/// team rule of `visible`.
fn readable(graph: &ko_graph::Graph, view: &View, id: ItemId, e: &Entry) -> bool {
    let node = Node {
        id: id.into(),
        ty: TypeName::new(ITEM_TYPE),
        props: Props::new(),
        labels: e.labels.clone(),
        scopes: e.scopes.clone(),
    };
    graph
        .authorizer()
        .authorize_node(view.principal(), Action::Read, view.scope_table(), node)
        .is_ok()
        && team_rule(view.principal(), e.placement, e.uploader)
}

fn team_rule(principal: &Principal, placement: Placement, uploader: PersonId) -> bool {
    match placement {
        Placement::Team(team) => {
            principal.system
                || principal.teams.contains(&team)
                || principal.roles.contains(ROLE_ADMIN)
                || principal.person == Some(uploader)
        }
        _ => true,
    }
}

fn visible_to(principal: &Principal, stored: &Stored) -> bool {
    team_rule(principal, stored.item.placement, stored.item.uploader)
}

// ---------------------------------------------------------------- snippets

/// The distinct lower-cased words of a query (the index's own rule).
fn words_of(text: &str) -> BTreeSet<String> {
    ko_index::text_tokens(text)
}

/// A piece of `text` of at most `SNIPPET_CHARS` characters around the first word of `words`,
/// white space collapsed, with an ellipsis where it was cut. `None` when no word is in it.
/// A short piece of `text` around the first word of the query. For a video (`timed`), the
/// snippet starts with the time of the paragraph the word is in, `[12:40] …`, so a hit can be
/// cited and opened at that moment (spec 0214).
fn snippet_of(text: &str, words: &BTreeSet<String>, timed: bool) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    // The first word of the text that is one of the query's, by character position.
    let chars: Vec<char> = text.chars().collect();
    let mut at = None;
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_alphanumeric() {
            let start = i;
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect::<String>().to_lowercase();
            if words.contains(&word) {
                at = Some(start);
                break;
            }
        } else {
            i += 1;
        }
    }
    let at = at?;
    let from = at.saturating_sub(SNIPPET_LEAD);
    let to = (from + SNIPPET_CHARS).min(chars.len());
    let piece: String = chars[from..to].iter().collect();
    let piece = piece.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    if timed
        && let Some(time) = crate::media::marker_before(text, at)
        && !piece.starts_with(&format!("[{time}]"))
    {
        out.push_str(&format!("[{time}] "));
    }
    if from > 0 {
        out.push('…');
    }
    out.push_str(&piece);
    if to < chars.len() {
        out.push('…');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> BTreeSet<String> {
        words_of(s)
    }

    #[test]
    fn a_snippet_is_cut_around_the_first_matching_word() {
        let text = format!(
            "{} budget approved for the year {}",
            "x ".repeat(100),
            "y ".repeat(100)
        );
        let s = snippet_of(&text, &words("Budget"), false).unwrap_or_default();
        assert!(s.contains("budget approved"));
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert!(s.chars().count() <= SNIPPET_CHARS + 2);
        assert_eq!(snippet_of(&text, &words("nothing"), false), None);
        assert_eq!(snippet_of("", &words("a"), false), None);
        // A word only counts whole: "bud" is not "budget".
        assert_eq!(snippet_of("the budget", &words("bud"), false), None);
    }

    #[test]
    fn a_short_text_is_shown_whole_with_white_space_collapsed() {
        let s = snippet_of("Net\n\n  60 days", &words("days"), false).unwrap_or_default();
        assert_eq!(s, "Net 60 days");
    }

    #[test]
    fn a_video_snippet_starts_with_the_time_of_its_paragraph() {
        let text = format!(
            "[0:00] {}\n\n[12:40] the budget was approved\n\n[13:10] bye",
            "x ".repeat(100)
        );
        let s = snippet_of(&text, &words("budget"), true).unwrap_or_default();
        assert!(s.starts_with("[12:40] "), "{s}");
        assert!(s.contains("budget was approved"));
        let plain = snippet_of(&text, &words("budget"), false).unwrap_or_default();
        assert!(!plain.starts_with("[12:40] "), "{plain}");
        // A snippet that already begins at the marker does not repeat it.
        let short = snippet_of("[0:05] budget", &words("budget"), true).unwrap_or_default();
        assert_eq!(short, "[0:05] budget");
    }

    #[test]
    fn groups_follow_the_detected_type_then_the_extension() {
        let g = file_group;
        assert_eq!(g("application/pdf", "a"), FileGroup::Pdf);
        assert_eq!(g("text/markdown", "a.md"), FileGroup::Documents);
        assert_eq!(g("text/csv", "a.csv"), FileGroup::Spreadsheets);
        assert_eq!(
            g("text/plain; charset=utf-8", "a.txt"),
            FileGroup::Documents
        );
        assert_eq!(g("image/webp", "a"), FileGroup::Images);
        assert_eq!(g("audio/mp4", "a"), FileGroup::Audio);
        assert_eq!(g("video/webm", "a"), FileGroup::Video);
        assert_eq!(g("application/octet-stream", "talk.MOV"), FileGroup::Video);
        assert_eq!(g("application/json", "a.json"), FileGroup::Other);
        assert_eq!(g("application/zip", "a.docx"), FileGroup::Other);
        assert_eq!(
            g("application/octet-stream", "Old.DOC"),
            FileGroup::Documents
        );
        assert_eq!(g("application/octet-stream", "noext"), FileGroup::Other);
    }
}
