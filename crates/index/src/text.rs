//! The text index: BM25 ranked, top-k searching over the words of the nodes of a tenant
//! (ADR 0017, spec 0142). Implemented on `tantivy` (one index per tenant).
//!
//! # What a search sees
//!
//! `upsert`, `remove` and `purge` write into a buffer that `search` and `len` do not read.
//! A search sees exactly the state at the last `set_commit` (or, for a purge, the state at
//! the purge, see [`TextIndex::purge`]): nothing written since is visible, nothing is
//! partly visible, and the same calls always give the same answer. A tenant never written
//! to and never committed has no documents. Writes that were never made visible by
//! `set_commit` are lost when the process ends.
//!
//! # Ranking
//!
//! BM25 (tantivy's, k1 = 1.2, b = 0.75) over the union (OR) of the distinct words of the
//! query. Each node's words are the distinct words of its text, so a word counts once in a
//! node and the node's length is its number of distinct words (as the store's own word set).
//! Hits come best first, equal scores by node id. Pruning (block-max WAND) is exact, but it
//! keeps the first node it met among nodes whose score ties the last place in the top
//! `limit`; which of those equal scores is cut off depends on index order, not on id.

use std::collections::{BTreeSet, BinaryHeap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ko_kernel::{CommitId, NodeId, TenantId, TypeName};
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::directory::MmapDirectory;
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{
    FAST, Field, IndexRecordOption, STRING, Schema, TextFieldIndexing, TextOptions,
};
use tantivy::tokenizer::{TextAnalyzer, WhitespaceTokenizer};
use tantivy::{
    DocId, Index, IndexReader, IndexWriter, ReloadPolicy, Score, SegmentOrdinal, SegmentReader,
    TantivyDocument, Term,
};

use crate::IndexError;

const TOKENIZER: &str = "ko";
const WRITER_THREADS: usize = 2;
const DEFAULT_WRITER_BYTES: usize = 128 * 1024 * 1024;

/// One node as the text index sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDoc {
    pub id: NodeId,
    pub ty: TypeName,
    pub text: String,
}

/// Lower-cased alphanumeric words of `text`, distinct, in order. The store's rule
/// (`ko-store-pg` `tokens`); the index's own analyzer splits and lower-cases the same way.
pub fn text_tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Ranked text search over the nodes of one tenant at the head of `main`.
#[async_trait]
pub trait TextIndex: Send + Sync {
    /// Inserts or replaces the documents of the given nodes (not visible before `set_commit`).
    async fn upsert(&self, tenant: TenantId, docs: Vec<TextDoc>) -> Result<(), IndexError>;
    /// Removes nodes; unknown ids are ignored (not visible before `set_commit`).
    async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError>;
    /// Up to `limit` nodes, best first, ties by node id. `types`: only these node types.
    /// An empty query, or one with no indexable word, returns nothing.
    async fn search(
        &self,
        tenant: TenantId,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError>;
    /// Like `search`, but only nodes holding every distinct word of the query (AND), best
    /// first, ties by node id. For a search box: "budget report" finds what has both words.
    /// The default refuses: an index that cannot answer it says so, it is never approximated by
    /// the union.
    async fn search_all(
        &self,
        _tenant: TenantId,
        _query: &str,
        _types: Option<&[TypeName]>,
        _limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        Err(text_err("this index cannot search for every word"))
    }
    /// The commit of `main` the index reflects, if any (set by `set_commit`).
    async fn commit(&self, tenant: TenantId) -> Result<Option<CommitId>, IndexError>;
    /// Makes everything written so far durable and visible to `search`, and records that
    /// the index now reflects `at`.
    async fn set_commit(&self, tenant: TenantId, at: CommitId) -> Result<(), IndexError>;
    /// Removes the nodes and rewrites the index files so that no term that occurred only
    /// in them remains on disk or in memory. Used by erasure. It also makes every earlier
    /// write visible (a purge is a commit) but keeps the recorded commit as it was.
    /// Fails (see [`purge_incomplete`]) if a file with the old terms could not be removed; the
    /// caller must then clear and rebuild the tenant.
    async fn purge(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError>;
    /// Drops the tenant's whole index (before a rebuild): no documents, no recorded commit.
    async fn clear(&self, tenant: TenantId) -> Result<(), IndexError>;
    /// The number of documents a search can see.
    async fn len(&self, tenant: TenantId) -> Result<usize, IndexError>;
}

fn text_err(e: impl std::fmt::Display) -> IndexError {
    IndexError::Text(e.to_string())
}

/// Whether `e` is the error of a `purge` that could not remove every file holding old
/// terms. The caller must then `clear` the tenant and rebuild it.
pub fn purge_incomplete(e: &IndexError) -> bool {
    matches!(e, IndexError::TextPurgeIncomplete { .. })
}

#[derive(Clone, Copy)]
struct Fields {
    id: Field,
    ty: Field,
    text: Field,
}

fn schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    // Raw (untokenised) and fast: the id is looked up for deletes and read back for hits.
    let id = b.add_text_field("id", STRING | FAST);
    let ty = b.add_text_field("ty", STRING | FAST);
    // Indexed with frequencies (BM25 and block-max WAND need them), never stored.
    let text = b.add_text_field(
        "text",
        TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(TOKENIZER)
                .set_index_option(IndexRecordOption::WithFreqs),
        ),
    );
    (b.build(), Fields { id, ty, text })
}

/// Words are cut and lower-cased by [`words`] before they reach the index, so that the
/// store's rule holds exactly (a lower-cased word is not always cut the same way twice);
/// the index only has to split on the spaces between them.
fn analyzer() -> TextAnalyzer {
    TextAnalyzer::from(WhitespaceTokenizer::default())
}

/// Lower-cased alphanumeric words of `text`, in order, repeats kept.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
}

/// One tenant's tantivy index. The writer is held for the life of the entry (`None` only
/// after the tenant was cleared or while a purge replaces it).
struct Tenant {
    index: Index,
    fields: Fields,
    writer: Mutex<Option<IndexWriter>>,
    reader: IndexReader,
    writer_bytes: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn gone() -> IndexError {
    text_err("the tenant's index was cleared")
}

impl Tenant {
    fn open(dir: Option<PathBuf>, writer_bytes: usize) -> Result<Self, IndexError> {
        let (schema, fields) = schema();
        let index = match &dir {
            Some(d) => {
                std::fs::create_dir_all(d).map_err(text_err)?;
                let md = MmapDirectory::open(d).map_err(text_err)?;
                Index::open_or_create(md, schema).map_err(text_err)?
            }
            None => Index::create_in_ram(schema),
        };
        index.tokenizers().register(TOKENIZER, analyzer());
        let writer = index
            .writer_with_num_threads(WRITER_THREADS, writer_bytes)
            .map_err(text_err)?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(text_err)?;
        Ok(Self {
            index,
            fields,
            writer: Mutex::new(Some(writer)),
            reader,
            writer_bytes,
        })
    }

    fn payload(&self) -> Result<Option<String>, IndexError> {
        Ok(self.index.load_metas().map_err(text_err)?.payload)
    }

    fn upsert(&self, docs: Vec<TextDoc>) -> Result<(), IndexError> {
        let guard = lock(&self.writer);
        let w = guard.as_ref().ok_or_else(gone)?;
        for d in docs {
            let id = d.id.to_string();
            w.delete_term(Term::from_field_text(self.fields.id, &id));
            let mut doc = TantivyDocument::default();
            doc.add_text(self.fields.id, &id);
            doc.add_text(self.fields.ty, d.ty.as_str());
            doc.add_text(
                self.fields.text,
                words(&d.text).collect::<Vec<_>>().join(" "),
            );
            w.add_document(doc).map_err(text_err)?;
        }
        Ok(())
    }

    fn remove(&self, ids: &[NodeId]) -> Result<(), IndexError> {
        let guard = lock(&self.writer);
        let w = guard.as_ref().ok_or_else(gone)?;
        for id in ids {
            w.delete_term(Term::from_field_text(self.fields.id, &id.to_string()));
        }
        Ok(())
    }

    fn commit_with(&self, payload: Option<&str>) -> Result<(), IndexError> {
        let mut guard = lock(&self.writer);
        let w = guard.as_mut().ok_or_else(gone)?;
        let mut pc = w.prepare_commit().map_err(text_err)?;
        if let Some(p) = payload {
            pc.set_payload(p);
        }
        pc.commit().map_err(text_err)?;
        drop(guard);
        self.reader.reload().map_err(text_err)
    }

    fn purge(&self, ids: &[NodeId]) -> Result<(), IndexError> {
        let payload = self.payload()?;
        self.remove(ids)?;
        self.commit_with(payload.as_deref())?;
        // Rewrite every segment without the deleted documents. Background merges must have
        // finished first (they may hold segments we want to rewrite); that consumes the
        // writer, so a fresh one is made for the rewrite and then kept.
        let mut guard = lock(&self.writer);
        let mut w = self.settled_writer(&mut guard)?;
        // Only a segment that holds a deleted document can hold a term that only the removed
        // nodes had; every other segment is left as it is (spec 0190: the rewrite is the size of
        // the segments the erased nodes were in, not of the tenant's whole index).
        let segments: Vec<_> = self
            .index
            .searchable_segment_metas()
            .map_err(text_err)?
            .into_iter()
            .filter(|m| m.has_deletes())
            .map(|m| m.id())
            .collect();
        if !segments.is_empty() {
            w.merge(&segments).wait().map_err(text_err)?;
        }
        self.reader.reload().map_err(text_err)?;
        let mut failed = Vec::new();
        for _ in 0..2 {
            let gc = w.garbage_collect_files().wait().map_err(text_err)?;
            failed = gc.failed_to_delete_files;
            if failed.is_empty() {
                break;
            }
            self.reader.reload().map_err(text_err)?;
        }
        *guard = Some(w);
        if failed.is_empty() {
            Ok(())
        } else {
            Err(IndexError::TextPurgeIncomplete {
                files: failed.len(),
            })
        }
    }

    /// Waits for the merges tantivy started in the background after earlier commits, and
    /// returns a fresh writer (the old one is consumed by the wait). The slot is left empty.
    fn settled_writer(
        &self,
        guard: &mut MutexGuard<'_, Option<IndexWriter>>,
    ) -> Result<IndexWriter, IndexError> {
        let old = guard.take().ok_or_else(gone)?;
        old.wait_merging_threads().map_err(text_err)?;
        self.index
            .writer_with_num_threads(WRITER_THREADS, self.writer_bytes)
            .map_err(text_err)
    }

    fn settle(&self) -> Result<(), IndexError> {
        let mut guard = lock(&self.writer);
        let w = self.settled_writer(&mut guard)?;
        *guard = Some(w);
        Ok(())
    }

    fn search(
        &self,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
        all: bool,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        if limit == 0 || types.is_some_and(<[TypeName]>::is_empty) {
            return Ok(Vec::new());
        }
        let words = text_tokens(query);
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let mut clauses: Vec<Box<dyn Query>> = words
            .iter()
            .map(|w| {
                Box::new(TermQuery::new(
                    Term::from_field_text(self.fields.text, w),
                    IndexRecordOption::WithFreqs,
                )) as Box<dyn Query>
            })
            .collect();
        let query: Box<dyn Query> = if clauses.len() == 1 {
            clauses.remove(0)
        } else {
            Box::new(BooleanQuery::new(
                clauses
                    .into_iter()
                    .map(|q| (if all { Occur::Must } else { Occur::Should }, q))
                    .collect(),
            ))
        };
        let collector = TopHits {
            limit,
            types: types.map(|t| t.iter().map(|t| t.as_str().to_owned()).collect()),
        };
        let searcher = self.reader.searcher();
        let mut hits = searcher.search(&*query, &collector).map_err(text_err)?;
        hits.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        hits.truncate(limit);
        Ok(hits)
    }
}

/// The top `limit` documents by score, optionally of the given types, found with the
/// scorer's own pruning (block-max WAND for a union of terms) and not by visiting every
/// match. Filtering by type happens inside the callback, so the pruning threshold only
/// rises with documents that pass it.
struct TopHits {
    limit: usize,
    types: Option<Vec<String>>,
}

/// Greater is better: higher score, then lower doc.
#[derive(Clone, Copy, PartialEq)]
struct Entry {
    score: Score,
    doc: DocId,
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Entry {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.score
            .total_cmp(&o.score)
            .then_with(|| o.doc.cmp(&self.doc))
    }
}

struct Unused;
impl SegmentCollector for Unused {
    type Fruit = Vec<(NodeId, Score)>;
    fn collect(&mut self, _doc: DocId, _score: Score) {}
    fn harvest(self) -> Self::Fruit {
        Vec::new()
    }
}

impl Collector for TopHits {
    type Fruit = Vec<(NodeId, Score)>;
    type Child = Unused;

    fn for_segment(&self, _: SegmentOrdinal, _: &SegmentReader) -> tantivy::Result<Unused> {
        Ok(Unused)
    }

    fn requires_scoring(&self) -> bool {
        true
    }

    fn merge_fruits(&self, fruits: Vec<Vec<(NodeId, Score)>>) -> tantivy::Result<Self::Fruit> {
        Ok(fruits.into_iter().flatten().collect())
    }

    fn collect_segment(
        &self,
        weight: &dyn tantivy::query::Weight,
        _segment_ord: u32,
        reader: &SegmentReader,
    ) -> tantivy::Result<Vec<(NodeId, Score)>> {
        let missing = |what: &str| {
            tantivy::TantivyError::SchemaError(format!("no fast column {what} in a segment"))
        };
        let fast = reader.fast_fields();
        let Some(id_col) = fast.str("id")? else {
            return Ok(Vec::new());
        };
        let allowed: Option<(tantivy::columnar::StrColumn, Vec<u64>)> = match &self.types {
            None => None,
            Some(types) => {
                let col = fast.str("ty")?.ok_or_else(|| missing("ty"))?;
                let mut ords = Vec::new();
                for t in types {
                    if let Some(o) = col.dictionary().term_ord(t.as_bytes())? {
                        ords.push(o);
                    }
                }
                if ords.is_empty() {
                    return Ok(Vec::new());
                }
                Some((col, ords))
            }
        };
        let alive = reader.alive_bitset();
        let mut heap: BinaryHeap<std::cmp::Reverse<Entry>> = BinaryHeap::new();
        let limit = self.limit;
        weight.for_each_pruning(Score::MIN, reader, &mut |doc, score| {
            let pass = alive.is_none_or(|a| a.is_alive(doc))
                && allowed.as_ref().is_none_or(|(col, ords)| {
                    col.ords().first(doc).is_some_and(|o| ords.contains(&o))
                });
            if pass {
                let e = Entry { score, doc };
                if heap.len() < limit {
                    heap.push(std::cmp::Reverse(e));
                } else if let Some(mut worst) = heap.peek_mut()
                    && e > worst.0
                {
                    *worst = std::cmp::Reverse(e);
                }
            }
            match heap.peek() {
                Some(w) if heap.len() >= limit => w.0.score,
                _ => Score::MIN,
            }
        })?;
        let mut out = Vec::with_capacity(heap.len());
        let mut buf = String::new();
        for std::cmp::Reverse(e) in heap {
            buf.clear();
            let ord = id_col
                .ords()
                .first(e.doc)
                .ok_or_else(|| missing("id value"))?;
            id_col.ord_to_str(ord, &mut buf)?;
            let id: NodeId = buf
                .parse()
                .map_err(|_| tantivy::TantivyError::InternalError("bad node id".into()))?;
            out.push((id, e.score));
        }
        Ok(out)
    }
}

/// Text index on tantivy: one index per tenant, in memory or in a directory per tenant.
pub struct TantivyTextIndex {
    root: Option<PathBuf>,
    writer_bytes: usize,
    tenants: Arc<Mutex<HashMap<TenantId, Arc<Tenant>>>>,
}

impl TantivyTextIndex {
    /// Indexes that live in memory (tests).
    pub fn in_memory() -> Self {
        Self {
            root: None,
            writer_bytes: DEFAULT_WRITER_BYTES,
            tenants: Arc::default(),
        }
    }

    /// Indexes on disk: one subdirectory of `dir` per tenant id, created when first used.
    /// A directory that already holds an index is reopened, with its documents and its
    /// recorded commit.
    pub fn open(dir: &Path) -> Result<Self, IndexError> {
        std::fs::create_dir_all(dir).map_err(text_err)?;
        Ok(Self {
            root: Some(dir.to_owned()),
            writer_bytes: DEFAULT_WRITER_BYTES,
            tenants: Arc::default(),
        })
    }

    /// The memory the indexing threads may use for buffering, in total (default 128 MiB;
    /// tantivy needs at least 15 MiB per thread, two threads).
    pub fn with_writer_memory(mut self, bytes: usize) -> Self {
        self.writer_bytes = bytes.max(32 * 1024 * 1024);
        self
    }

    /// Waits until the merges that earlier commits started in the background are done
    /// (they otherwise run on their own threads). For measurements and for tests that look
    /// at files; nothing needs it for correctness.
    pub async fn settle(&self, tenant: TenantId) -> Result<(), IndexError> {
        self.run(tenant, Tenant::settle).await
    }

    fn tenant_dir(&self, tenant: TenantId) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join(tenant.to_string()))
    }

    /// Runs `f` on the tenant's index on a blocking thread, opening the index first.
    async fn run<T: Send + 'static>(
        &self,
        tenant: TenantId,
        f: impl FnOnce(&Tenant) -> Result<T, IndexError> + Send + 'static,
    ) -> Result<T, IndexError> {
        let dir = self.tenant_dir(tenant);
        let bytes = self.writer_bytes;
        let tenants = self.tenants.clone();
        let joined = tokio::task::spawn_blocking(move || {
            let t = {
                let mut map = lock(&tenants);
                match map.get(&tenant) {
                    Some(t) => t.clone(),
                    None => {
                        let t = Arc::new(Tenant::open(dir, bytes)?);
                        map.insert(tenant, t.clone());
                        t
                    }
                }
            };
            f(&t)
        })
        .await;
        joined.map_err(text_err)?
    }
}

#[async_trait]
impl TextIndex for TantivyTextIndex {
    async fn upsert(&self, tenant: TenantId, docs: Vec<TextDoc>) -> Result<(), IndexError> {
        self.run(tenant, move |t| t.upsert(docs)).await
    }

    async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        let ids = ids.to_vec();
        self.run(tenant, move |t| t.remove(&ids)).await
    }

    async fn search(
        &self,
        tenant: TenantId,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        let query = query.to_owned();
        let types = types.map(<[TypeName]>::to_vec);
        self.run(tenant, move |t| {
            t.search(&query, types.as_deref(), limit, false)
        })
        .await
    }

    async fn search_all(
        &self,
        tenant: TenantId,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        let query = query.to_owned();
        let types = types.map(<[TypeName]>::to_vec);
        self.run(tenant, move |t| {
            t.search(&query, types.as_deref(), limit, true)
        })
        .await
    }

    async fn commit(&self, tenant: TenantId) -> Result<Option<CommitId>, IndexError> {
        self.run(tenant, |t| Ok(t.payload()?.map(CommitId::new)))
            .await
    }

    async fn set_commit(&self, tenant: TenantId, at: CommitId) -> Result<(), IndexError> {
        self.run(tenant, move |t| t.commit_with(Some(at.as_str())))
            .await
    }

    async fn purge(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        let ids = ids.to_vec();
        self.run(tenant, move |t| t.purge(&ids)).await
    }

    async fn clear(&self, tenant: TenantId) -> Result<(), IndexError> {
        let dir = self.tenant_dir(tenant);
        let tenants = self.tenants.clone();
        let joined = tokio::task::spawn_blocking(move || -> Result<(), IndexError> {
            // The map stays locked so that nothing reopens the directory half way.
            let mut map = lock(&tenants);
            if let Some(t) = map.remove(&tenant) {
                // Releases the directory's writer lock; later calls on a stale handle fail.
                lock(&t.writer).take();
            }
            if let Some(d) = dir
                && d.exists()
            {
                std::fs::remove_dir_all(&d).map_err(text_err)?;
            }
            Ok(())
        })
        .await;
        joined.map_err(text_err)?
    }

    async fn len(&self, tenant: TenantId) -> Result<usize, IndexError> {
        self.run(tenant, |t| {
            Ok(usize::try_from(t.reader.searcher().num_docs()).unwrap_or(usize::MAX))
        })
        .await
    }
}
