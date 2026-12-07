//! One open tenant graph: the Omnigraph handle, its fixed schema and queries, and the
//! per-handle commit-record cache.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ko_kernel::{BranchName, CommitId, Edge, EdgeId, Node, NodeId};
use ko_store::{Commit, StoreError};
use omnigraph::Session;
use omnigraph::db::{Omnigraph, OptimizeRequest, ReadTarget, SnapshotId};
use omnigraph::error::{ManifestConflictDetails, ManifestError, OmniError};
use omnigraph::loader::LoadMode;
use omnigraph::settings::SessionSettings;
use omnigraph_compiler::ir::ParamMap;
use omnigraph_compiler::query::ast::Literal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ko_kernel::TypeName;
use ko_store::SearchHit;
use ko_store::snapshot::Snapshot;

use crate::image::{Image, ItemRow, query_tokens, search_nodes};

/// The Omnigraph branch that holds the global commit index.
pub(crate) const INDEX_BRANCH: &str = "ko/index";
/// Prefix of the actor string that tags every Omnigraph commit with our commit id.
const TAG: &str = "ko:";

/// The fixed internal schema (ADR 0006 D1).
pub(crate) const SCHEMA: &str = r#"
node Item {
  key: String @key
  kind: String
  ty: String
  from_id: String?
  to_id: String?
  live: Bool
  body: String
}
node Ledger {
  key: String @key
  body: String
}
node Index {
  key: String @key
  og: String
  body: String
}
"#;

const QUERIES: &str = r#"
query ping() {
  match { $i: Ledger }
  return { $i.key }
  limit 1
}
query item_by_key($k: String) {
  match { $i: Item { key: $k } }
  return { $i.key, $i.live, $i.body }
}
query items_by_keys($ks: [String]) {
  match {
    $i: Item
    $i.key in $ks
  }
  return { $i.key, $i.live, $i.body }
}
query all_items() {
  match { $i: Item }
  return { $i.key, $i.kind, $i.live, $i.body }
}
query nodes_of_type($t: String) {
  match { $i: Item { kind: "n", ty: $t, live: true } }
  return { $i.key, $i.body }
}
query edges_out($f: String) {
  match { $i: Item { kind: "e", from_id: $f, live: true } }
  return { $i.key, $i.ty, $i.body }
}
query edges_in($t: String) {
  match { $i: Item { kind: "e", to_id: $t, live: true } }
  return { $i.key, $i.ty, $i.body }
}
query items_raw_by_keys($ks: [String]) {
  match {
    $i: Item
    $i.key in $ks
  }
  return { $i.key, $i.kind, $i.ty, $i.from_id, $i.to_id, $i.live, $i.body }
}
query items_scan() {
  match { $i: Item }
  return { $i.key, $i.kind, $i.ty, $i.from_id, $i.to_id, $i.live, $i.body }
  limit __SCAN_LIMIT__
}
query items_scan_small() {
  match { $i: Item }
  return { $i.key, $i.kind, $i.ty, $i.from_id, $i.to_id, $i.live, $i.body }
  limit 2001
}
query index_scan() {
  match { $i: Index }
  return { $i.key, $i.og, $i.body }
  limit __INDEX_LIMIT__
}
query all_index() {
  match { $i: Index }
  return { $i.key, $i.og, $i.body }
}
query ledger_by_key($k: String) {
  match { $i: Ledger { key: $k } }
  return { $i.key, $i.body }
}
query index_by_key($k: String) {
  match { $i: Index { key: $k } }
  return { $i.key, $i.og, $i.body }
}
"#;

pub(crate) fn be(e: impl Display) -> StoreError {
    StoreError::Backend(e.to_string())
}

/// True when the engine refused a publish because another process holds a later writer epoch
/// of the branch (`WriterFenced`): nothing was written.
fn is_fenced(e: &OmniError) -> bool {
    match e {
        OmniError::Completion { source, .. } => is_fenced(source),
        OmniError::Manifest(ManifestError {
            details: Some(ManifestConflictDetails::WriterFenced { .. }),
            ..
        }) => true,
        _ => false,
    }
}

pub(crate) fn og_branch(b: &BranchName) -> String {
    if b.is_main() {
        "main".to_owned()
    } else {
        format!("b/{}", b.as_str())
    }
}

/// The inverse of [`og_branch`]; `None` for internal branches.
pub(crate) fn our_branch(og: &str) -> Option<BranchName> {
    if og == "main" {
        return Some(BranchName::main());
    }
    og.strip_prefix("b/").and_then(|n| BranchName::new(n).ok())
}

pub(crate) fn node_key(id: NodeId) -> String {
    format!("n:{id}")
}

pub(crate) fn edge_key(id: EdgeId) -> String {
    format!("e:{id}")
}

/// What a commit record is stored as, in the `Ledger` and `Index` rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecBody {
    commit: Commit,
    depth: usize,
    /// Set once a purge rewrote what this commit stored (spec 0067). Absent in rows written
    /// before purging existed, which read as `false`.
    #[serde(default, skip_serializing_if = "is_false")]
    redacted: bool,
    /// Set (in the index row only) once the tables were compacted at this commit and `og` was
    /// moved to the compacted snapshot (spec 0092). Absent reads as `false`.
    #[serde(default, skip_serializing_if = "is_false")]
    compacted: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A commit record plus where its data lives.
#[derive(Debug, Clone)]
pub(crate) struct Rec {
    pub commit: Commit,
    /// Longest path from the root; picks the nearest merge base.
    pub depth: usize,
    /// The Omnigraph graph commit that holds this commit's data.
    pub og: String,
    /// A purge rewrote what this commit stored.
    pub redacted: bool,
    /// `og` is a compacted snapshot of the commit's data (same rows, fewer fragments).
    pub compacted: bool,
}

#[derive(Default)]
struct Cache {
    recs: HashMap<CommitId, Rec>,
    og_to_ours: HashMap<String, CommitId>,
}

/// What a handle may hold in memory (spec 0092). One handle is one tenant's graph, so this is
/// per tenant.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Estimated bytes of commit images (and their text indexes) a handle keeps. A single image
    /// over it is not kept at all (reads of that tenant go to the engine); several are kept
    /// while their sum fits, least recently used out first.
    pub budget_bytes: usize,
}

impl Limits {
    /// Most `Item` rows one scan may return: far more than fits the budget would only be thrown
    /// away after being read (and a scan's transient memory is several times its rows).
    fn scan_rows(&self) -> usize {
        (self.budget_bytes / 1024).max(1000)
    }

    /// Most commit records one scan of the index may return.
    fn index_rows(&self) -> usize {
        INDEX_SCAN_MAX_ROWS
    }

    /// Most bytes of commit-record text one scan of the index may hold.
    fn index_bytes(&self) -> usize {
        self.budget_bytes / 4
    }
}

const INDEX_SCAN_MAX_ROWS: usize = 100_000;
/// Rows of a table that [`Graph::image_small`] still scans (the query's `limit` is one more).
const SMALL_TABLE_ROWS: usize = 2000;
/// Images kept per handle (as well as the byte budget): a request reads the head and a few
/// older commits (an erasure's history, a diff).
const IMAGES_KEPT: usize = 16;
/// Row edits remembered for deriving the image of a commit this handle wrote: most commits,
/// and a fraction of the budget.
const PENDING_MAX_COMMITS: usize = 4096;
/// Longest chain of remembered commits one derivation applies.
const DERIVE_MAX_CHAIN: usize = 4096;

/// The rows one of our writes replaced, and the Omnigraph commit it was written on top of.
struct Delta {
    parent: String,
    rows: Vec<(Arc<str>, Arc<ItemRow>)>,
    bytes: usize,
}

/// What a handle holds in memory right now (a test and measurement hook).
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    /// Commit images held.
    pub images: usize,
    /// Their estimated size in bytes, text indexes included.
    pub bytes: usize,
    /// The budget the estimate is held to.
    pub budget: usize,
    /// The table did not fit the budget: reads go to the engine.
    pub too_big: bool,
    /// Commits of this handle whose rows are remembered for deriving their images.
    pub pending_commits: usize,
    /// Depth of the last commit known to have been compacted.
    pub compacted_depth: usize,
}

#[derive(Default)]
struct Images {
    /// Most recently used first.
    kept: Vec<(String, Arc<Image>)>,
    /// A scan found more than the budget allows: queries go to the engine from then on.
    too_big: bool,
    /// Edits of the commits this handle wrote, by the commit they produced, oldest first in
    /// `order`: the first read of such a commit applies them to its parent's image instead
    /// of scanning.
    pending: HashMap<String, Arc<Delta>>,
    order: VecDeque<String>,
    pending_bytes: usize,
}

pub(crate) struct Graph {
    /// The URI this handle was opened or created at (a purge compares it with the pointer).
    uri: String,
    session: Session,
    /// The queries with this handle's scan limits filled in.
    queries: String,
    limits: Limits,
    /// The `Item` rows of recently read commits (spec 0086, 0092).
    images: Mutex<Images>,
    /// Only one scan at a time: concurrent first reads wait for it instead of repeating it.
    scanning: tokio::sync::Mutex<()>,
    /// Readers hold it shared; a purge holds it exclusively while it swaps the directory.
    pub gate: Arc<tokio::sync::RwLock<()>>,
    /// Set (under the gate) once a purge replaced this handle's directory: the handle must not
    /// be used again.
    stale: AtomicBool,
    /// True from just before a commit's data write until its index row is written: a commit
    /// that was dropped or failed in between leaves it set, and the next holder of the writer
    /// lock (or a reader that finds no writer) re-indexes the head (spec 0113).
    unindexed: AtomicBool,
    /// This process holds the writer epoch of `main` through this handle (spec 0117). Taken at
    /// the first write (a handle that only reads never claims) and lost when the engine says
    /// another process claimed `main` since.
    claimed: AtomicBool,
    /// A claim was tried on this handle and the engine could not make one (an old storage
    /// format): writes go on unclaimed, as before spec 0117, and the claim is not tried again.
    claim_unavailable: AtomicBool,
    /// Set when a publish was refused as fenced; the caller of the commit takes it to retry once.
    fenced: AtomicBool,
    /// Serialises writers (shared across handles of one tenant by the store).
    pub write: Arc<tokio::sync::Mutex<()>>,
    cache: Mutex<Cache>,
    /// A scan of the index found more records than it may hold: records are fetched one by one.
    index_too_big: AtomicBool,
    /// A small scan found more rows than it takes: the table is not small.
    small_over: AtomicBool,
    /// The deepest commit whose record says its data was compacted (0 when none is known).
    compacted_depth: AtomicUsize,
    /// Where each Omnigraph branch's head was last seen by this handle (branch -> graph commit).
    /// Only a hint: a read at commit `og` that finds `og` here reads the branch (whose table
    /// handles the engine keeps warm) and checks the head it ran against; see `query_at`.
    heads: Mutex<HashMap<String, String>>,
}

fn lit(s: &str) -> Literal {
    Literal::String(s.to_owned())
}

fn params(pairs: &[(&str, Literal)]) -> ParamMap {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

/// The rows of a result as JSON objects.
fn rows(result: &omnigraph_compiler::result::QueryResult) -> Result<Vec<Value>, StoreError> {
    let v = result.to_rust_json().map_err(be)?;
    match v {
        Value::Array(a) => Ok(a),
        Value::Object(mut m) => match m.remove("rows") {
            Some(Value::Array(a)) => Ok(a),
            other => Err(StoreError::Backend(format!(
                "unexpected query result shape: {other:?}"
            ))),
        },
        other => Err(StoreError::Backend(format!(
            "unexpected query result: {other}"
        ))),
    }
}

fn field_str<'a>(row: &'a Value, name: &str) -> Result<&'a str, StoreError> {
    // Projected columns are named `i.<prop>`; accept the bare spelling too.
    row.get(format!("i.{name}"))
        .or_else(|| row.get(name))
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Backend(format!("row lacks `{name}`: {row}")))
}

fn opt_str(row: &Value, name: &str) -> Option<String> {
    row.get(format!("i.{name}"))
        .or_else(|| row.get(name))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// One `Item` row, as a query returns it or as a write builds it: (key, row).
fn row_of(row: &Value) -> Result<(String, ItemRow), StoreError> {
    Ok((
        field_str(row, "key")?.to_owned(),
        ItemRow {
            kind: field_str(row, "kind")?.to_owned(),
            ty: field_str(row, "ty")?.to_owned(),
            from_id: opt_str(row, "from_id"),
            to_id: opt_str(row, "to_id"),
            live: field_bool(row, "live")?,
            body: field_str(row, "body")?.to_owned(),
        },
    ))
}

fn field_bool(row: &Value, name: &str) -> Result<bool, StoreError> {
    row.get(format!("i.{name}"))
        .or_else(|| row.get(name))
        .and_then(Value::as_bool)
        .ok_or_else(|| StoreError::Backend(format!("row lacks bool `{name}`: {row}")))
}

impl Graph {
    pub(crate) async fn create(
        uri: &str,
        write: Arc<tokio::sync::Mutex<()>>,
        limits: Limits,
    ) -> Result<Self, StoreError> {
        let db = Omnigraph::init(uri, SCHEMA).await.map_err(be)?;
        Ok(Self::wrap(uri, db, write, limits))
    }

    pub(crate) async fn open(
        uri: &str,
        write: Arc<tokio::sync::Mutex<()>>,
        limits: Limits,
    ) -> Result<Self, StoreError> {
        let db = Omnigraph::open(uri).await.map_err(be)?;
        Ok(Self::wrap(uri, db, write, limits))
    }

    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    pub(crate) async fn exists(uri: &str) -> Result<bool, StoreError> {
        Omnigraph::exists(uri).await.map_err(be)
    }

    fn wrap(uri: &str, db: Omnigraph, write: Arc<tokio::sync::Mutex<()>>, limits: Limits) -> Self {
        let queries = QUERIES
            .replace("__SCAN_LIMIT__", &(limits.scan_rows() + 1).to_string())
            .replace("__INDEX_LIMIT__", &(limits.index_rows() + 1).to_string());
        Self {
            uri: uri.to_owned(),
            queries,
            limits,
            compacted_depth: AtomicUsize::new(0),
            session: Session::from_defaults(Arc::new(db), SessionSettings::default()),
            gate: Arc::new(tokio::sync::RwLock::new(())),
            stale: AtomicBool::new(false),
            unindexed: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            claim_unavailable: AtomicBool::new(false),
            fenced: AtomicBool::new(false),
            write,
            cache: Mutex::new(Cache::default()),
            index_too_big: AtomicBool::new(false),
            small_over: AtomicBool::new(false),
            images: Mutex::new(Images::default()),
            scanning: tokio::sync::Mutex::new(()),
            heads: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn uri(&self) -> &str {
        &self.uri
    }

    pub(crate) fn mark_stale(&self) {
        self.stale.store(true, Ordering::SeqCst);
    }

    /// Marks that a commit is between its data write and its index write.
    pub(crate) fn mark_unindexed(&self) {
        self.unindexed.store(true, Ordering::SeqCst);
    }

    /// Marks that the commit in flight has its index row.
    pub(crate) fn mark_indexed(&self) {
        self.unindexed.store(false, Ordering::SeqCst);
    }

    pub(crate) fn is_unindexed(&self) -> bool {
        self.unindexed.load(Ordering::SeqCst)
    }

    /// Takes the writer epoch of `main` for this process if this handle does not hold it
    /// (spec 0117). Needs the tenant's writer lock. While held, the engine neither probes
    /// `main`'s head before a read, a head lookup or a write, nor lets another process publish
    /// on `main` unnoticed: a process that claims later takes the epoch (every claim is a
    /// takeover) and this handle's next publish is refused (`WriterFenced`, nothing written);
    /// a process that never claimed is refused at once. A claim the engine cannot make (an old
    /// storage format) is logged and the handle writes unclaimed, as before.
    pub(crate) async fn ensure_claim(&self) -> Result<(), StoreError> {
        if self.claimed.load(Ordering::SeqCst) || self.claim_unavailable.load(Ordering::SeqCst) {
            return Ok(());
        }
        match self
            .session
            .db()
            .claim_branch_writer_as("main", Some("ko:system"))
            .await
        {
            Ok(_) => {
                // A takeover reloads `main`: what this handle saw of the heads may be old.
                self.heads().clear();
                self.claimed.store(true, Ordering::SeqCst);
                Ok(())
            }
            Err(e) if is_fenced(&e) => Err(be(e)),
            Err(e) => {
                tracing::warn!(error = %e, "claiming the writer epoch of main failed; writing without it");
                self.claim_unavailable.store(true, Ordering::SeqCst);
                Ok(())
            }
        }
    }

    /// Whether this handle holds the writer epoch of `main`.
    pub(crate) fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::SeqCst)
    }

    /// Makes a claiming handle see the latest head of `main`. The engine does not probe a held
    /// branch, so without this a handle that claimed would keep serving the snapshot it holds
    /// while another process commits (spec 0117 review). `refresh` reads the branch's latest
    /// manifest and installs it (the engine skips the work when nothing moved); the head hints
    /// are dropped because they may name an older head. The caller holds the writer lock, so no
    /// write of this process is between its steps.
    pub(crate) async fn refresh_held(&self) -> Result<(), StoreError> {
        if !self.is_claimed() {
            return Ok(());
        }
        self.session.db().refresh().await.map_err(be)?;
        self.heads().clear();
        Ok(())
    }

    /// [`Self::refresh_held`] unless a write of this process is in flight (its lock is taken):
    /// that write is the newest thing this process knows and a reader should not wait for it.
    /// The tenant's writer lock is held for the refresh, so no write starts in the middle.
    pub(crate) async fn refresh_if_idle(&self) -> Result<(), StoreError> {
        if !self.is_claimed() {
            return Ok(());
        }
        let Ok(_w) = Arc::clone(&self.write).try_lock_owned() else {
            return Ok(());
        };
        self.refresh_held().await
    }

    /// The handle's claim is gone (the engine refused a publish as fenced): forget what was seen
    /// of the heads, so the next head lookup asks the engine, and remember to retry.
    fn lost_claim(&self) {
        self.claimed.store(false, Ordering::SeqCst);
        self.fenced.store(true, Ordering::SeqCst);
        self.heads().clear();
    }

    /// Whether the last write was refused as fenced (and clears the mark): the caller retries
    /// its commit once, from a fresh head, after claiming again.
    pub(crate) fn take_fenced(&self) -> bool {
        self.fenced.swap(false, Ordering::SeqCst)
    }

    /// Re-indexes a head left without its index row by a dropped or failed commit. The caller
    /// holds the tenant's writer lock, so no commit is in flight.
    pub(crate) async fn heal(&self) -> Result<(), StoreError> {
        if !self.is_unindexed() {
            return Ok(());
        }
        self.reindex().await?;
        self.mark_indexed();
        Ok(())
    }

    pub(crate) fn is_stale(&self) -> bool {
        self.stale.load(Ordering::SeqCst)
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn heads(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.heads.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note_head(&self, og_branch: &str, og: &str) {
        self.heads().insert(og_branch.to_owned(), og.to_owned());
    }

    /// A branch whose head this handle last saw at `og`.
    fn branch_at(&self, og: &str) -> Option<String> {
        self.heads()
            .iter()
            .find(|(_, h)| h.as_str() == og)
            .map(|(b, _)| b.clone())
    }

    // ---- raw queries -----------------------------------------------------------------------

    async fn query(
        &self,
        target: ReadTarget,
        name: &str,
        p: ParamMap,
    ) -> Result<Vec<Value>, StoreError> {
        let result = self
            .session
            .query(target, &self.queries, name, &p)
            .await
            .map_err(be)?;
        rows(&result)
    }

    /// A query at the Omnigraph commit `og`.
    ///
    /// The engine reads a snapshot id cold: every table is opened again over the network
    /// (spec 0086: about 90 ms each on Garage, many per request). A read of a branch uses the
    /// handle's table cache instead. So when `og` is the head this handle last saw for a
    /// branch, the query runs on that branch and the head it executed against, which the engine
    /// reports from the same pinned snapshot, must be `og`: if the branch moved, or the read
    /// failed, the answer is discarded and the query runs at the snapshot as before.
    async fn query_at(&self, og: &str, name: &str, p: ParamMap) -> Result<Vec<Value>, StoreError> {
        tracing::debug!(query = name, og, "store read");
        if let Some(branch) = self.branch_at(og) {
            let attempt = self
                .session
                .query_with_head(ReadTarget::Branch(branch.clone()), &self.queries, name, &p)
                .await;
            match attempt {
                Ok((result, head)) if head.as_deref() == Some(og) => return rows(&result),
                Ok((_, head)) => {
                    // The branch moved on: remember where it is, and read the old commit cold.
                    if let Some(h) = head {
                        self.note_head(&branch, &h);
                    }
                }
                Err(_) => {
                    self.heads().remove(&branch);
                }
            }
        }
        self.query(Self::snap(og), name, p).await
    }

    /// Omnigraph's head commit id of a branch (`None` for a branch that has no commit).
    async fn og_head(&self, og_branch: &str) -> Result<String, StoreError> {
        let (_, head) = self
            .session
            .query_with_head(
                ReadTarget::Branch(og_branch.to_owned()),
                &self.queries,
                "ping",
                &ParamMap::new(),
            )
            .await
            .map_err(be)?;
        head.ok_or_else(|| StoreError::Backend(format!("branch {og_branch} has no head commit")))
    }

    pub(crate) fn snap(og: &str) -> ReadTarget {
        ReadTarget::Snapshot(SnapshotId::new(og))
    }

    // ---- branches --------------------------------------------------------------------------

    pub(crate) async fn og_branches(&self) -> Result<Vec<String>, StoreError> {
        self.session.branch_list().await.map_err(be)
    }

    pub(crate) async fn branch_exists(&self, b: &BranchName) -> Result<bool, StoreError> {
        let ob = og_branch(b);
        Ok(self.og_branches().await?.contains(&ob))
    }

    pub(crate) async fn create_og_branch(
        &self,
        name: &BranchName,
        from: ReadTarget,
        actor: &str,
    ) -> Result<(), StoreError> {
        self.session
            .branch_create_from_as(from, &og_branch(name), Some(actor))
            .await
            .map(|_| ())
            .map_err(be)
    }

    pub(crate) async fn create_index_branch(&self) -> Result<(), StoreError> {
        if self.og_branches().await?.iter().any(|b| b == INDEX_BRANCH) {
            return Ok(());
        }
        self.session
            .branch_create_as(INDEX_BRANCH, Some("ko:system"))
            .await
            .map_err(be)
    }

    /// A branch of any name (the purge's scratch branches included) from `from`.
    pub(crate) async fn create_raw_branch(
        &self,
        name: &str,
        from: ReadTarget,
    ) -> Result<(), StoreError> {
        self.session
            .branch_create_from_as(from, name, Some("ko:system"))
            .await
            .map(|_| ())
            .map_err(be)
    }

    pub(crate) async fn delete_og_branch(&self, name: &BranchName) -> Result<(), StoreError> {
        self.heads().remove(&og_branch(name));
        self.session
            .branch_delete_as(&og_branch(name), Some("ko:system"))
            .await
            .map_err(be)
    }

    /// Our commit id behind an Omnigraph commit id, from its actor tag.
    async fn ours_of_og(&self, og: &str) -> Result<Option<CommitId>, StoreError> {
        if let Some(c) = self.cache().og_to_ours.get(og) {
            return Ok(Some(c.clone()));
        }
        let gc = self.session.get_commit(og).await.map_err(be)?;
        let ours = gc
            .actor_id
            .as_deref()
            .and_then(|a| a.strip_prefix(TAG))
            .filter(|id| id.len() == 64)
            .map(CommitId::new);
        if let Some(c) = &ours {
            self.cache().og_to_ours.insert(og.to_owned(), c.clone());
        }
        Ok(ours)
    }

    /// The head of one of our branches: (our commit id, Omnigraph commit id).
    pub(crate) async fn head(&self, b: &BranchName) -> Result<(CommitId, String), StoreError> {
        // The head comes from the engine's cheap branch resolution (one freshness probe on the
        // branch the handle is on), not from a query; the branch list is read only to tell a
        // missing branch from a failed read.
        let ob = og_branch(b);
        let og = match self.session.resolve_snapshot(&ob).await {
            Ok(id) => id.as_str().to_owned(),
            Err(e) => {
                if !self.branch_exists(b).await? {
                    return Err(StoreError::BranchNotFound(b.to_string()));
                }
                return Err(be(e));
            }
        };
        self.note_head(&ob, &og);
        let ours = self.ours_of_og(&og).await?.ok_or_else(|| {
            StoreError::Backend(format!("branch {b} head {og} carries no commit tag"))
        })?;
        Ok((ours, og))
    }

    /// True once the root commit was written: `main`'s head carries one of our tags.
    pub(crate) async fn is_created(&self) -> Result<bool, StoreError> {
        let og = self.og_head("main").await?;
        Ok(self.ours_of_og(&og).await?.is_some())
    }

    // ---- commit records --------------------------------------------------------------------

    /// A commit record. Commits on `main` write their parent's record into `main`'s own `Index`
    /// table (spec 0117), so a record is in `main`'s table, in the global index branch (branch
    /// commits, compaction, rebuilt graphs, every commit of a bucket written before spec 0117),
    /// or, for the head of `main` alone, only in its `Ledger` row until the next commit.
    pub(crate) async fn rec(&self, id: &CommitId) -> Result<Rec, StoreError> {
        if let Some(r) = self.cache().recs.get(id) {
            return Ok(r.clone());
        }
        // The index is a separate branch, and reading a branch the handle is not on costs
        // several requests on object storage. A walk over history asks for one record after
        // another, so a miss loads the whole index in one query when it is small.
        // A commit this handle does not know may be another process's: a claiming handle looks at
        // what was committed since before it looks for the record.
        self.refresh_if_idle().await?;
        if self.load_index().await?
            && let Some(r) = self.cache().recs.get(id)
        {
            return Ok(r.clone());
        }
        for branch in ["main", INDEX_BRANCH] {
            let found = self
                .query(
                    ReadTarget::Branch(branch.to_owned()),
                    "index_by_key",
                    params(&[("k", lit(id.as_str()))]),
                )
                .await?;
            if let Some(row) = found.first() {
                let rec = Self::rec_of(row)?;
                self.remember(&rec);
                return Ok(rec);
            }
        }
        if let Some(rec) = self.head_rec_from_ledger(Some(id)).await? {
            self.remember(&rec);
            return Ok(rec);
        }
        Err(StoreError::CommitNotFound(id.to_string()))
    }

    /// The record of the head of `main` made from its `Ledger` row, when no `Index` row exists
    /// for it yet (the next commit on `main` writes it). `only` limits it to that commit id.
    async fn head_rec_from_ledger(
        &self,
        only: Option<&CommitId>,
    ) -> Result<Option<Rec>, StoreError> {
        let (head, og) = self.head(&BranchName::main()).await?;
        if only.is_some_and(|id| *id != head) {
            return Ok(None);
        }
        self.rec_from_ledger(&head, og).await
    }

    /// The record of commit `id`, whose data is at `og`, from its `Ledger` row.
    async fn rec_from_ledger(&self, id: &CommitId, og: String) -> Result<Option<Rec>, StoreError> {
        let found = self
            .query_at(&og, "ledger_by_key", params(&[("k", lit(id.as_str()))]))
            .await?;
        let Some(row) = found.first() else {
            return Ok(None);
        };
        let body: RecBody = serde_json::from_str(field_str(row, "body")?).map_err(be)?;
        Ok(Some(Rec {
            commit: body.commit,
            depth: body.depth,
            og,
            redacted: body.redacted,
            compacted: false,
        }))
    }

    fn rec_of(row: &Value) -> Result<Rec, StoreError> {
        let body: RecBody = serde_json::from_str(field_str(row, "body")?).map_err(be)?;
        Ok(Rec {
            commit: body.commit,
            depth: body.depth,
            og: field_str(row, "og")?.to_owned(),
            redacted: body.redacted,
            compacted: body.compacted,
        })
    }

    /// Every record on disk: `main`'s `Index` table, then the index branch's, then the head's
    /// own `Ledger` row; the first record of a commit wins. A record in both tables is the same
    /// record (a carried copy), so the order only matters for the cheapest source.
    async fn scan_recs(&self, bounded: bool) -> Result<Option<Vec<Rec>>, StoreError> {
        let mut found = Vec::new();
        for branch in ["main", INDEX_BRANCH] {
            found.extend(
                self.query(
                    ReadTarget::Branch(branch.to_owned()),
                    "index_scan",
                    ParamMap::new(),
                )
                .await?,
            );
        }
        let bytes: usize = found
            .iter()
            .map(|r| field_str(r, "body").map_or(0, str::len))
            .sum();
        if bounded && (found.len() > self.limits.index_rows() || bytes > self.limits.index_bytes())
        {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(found.len() + 1);
        for row in &found {
            out.push(Self::rec_of(row)?);
        }
        // The head of `main` has no `Index` row until the next commit on `main`.
        let (head, og) = self.head(&BranchName::main()).await?;
        if !out.iter().any(|r| r.commit.id == head)
            && let Some(r) = self.rec_from_ledger(&head, og).await?
        {
            out.push(r);
        }
        Ok(Some(out))
    }

    /// Reads every record of the index into the cache when there are not too many; says whether
    /// it did. Records never change within a handle (a purge writes a new graph), so what is
    /// loaded stays right, and the records a concurrent write added meanwhile are in the cache
    /// already because the write remembers them.
    async fn load_index(&self) -> Result<bool, StoreError> {
        if self.index_too_big.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let Some(recs) = self.scan_recs(true).await? else {
            self.index_too_big.store(true, Ordering::SeqCst);
            return Ok(false);
        };
        for rec in recs {
            if rec.compacted {
                self.compacted_depth.fetch_max(rec.depth, Ordering::SeqCst);
            }
            let mut c = self.cache();
            c.og_to_ours
                .entry(rec.og.clone())
                .or_insert_with(|| rec.commit.id.clone());
            c.recs.entry(rec.commit.id.clone()).or_insert(rec);
        }
        Ok(true)
    }

    pub(crate) fn remember(&self, rec: &Rec) {
        if rec.compacted {
            self.compacted_depth.fetch_max(rec.depth, Ordering::SeqCst);
        }
        let mut c = self.cache();
        c.og_to_ours.insert(rec.og.clone(), rec.commit.id.clone());
        c.recs.insert(rec.commit.id.clone(), rec.clone());
    }

    fn rec_json(
        commit: &Commit,
        depth: usize,
        redacted: bool,
        compacted: bool,
    ) -> Result<String, StoreError> {
        serde_json::to_string(&RecBody {
            commit: commit.clone(),
            depth,
            redacted,
            compacted,
        })
        .map_err(be)
    }

    // ---- writes ----------------------------------------------------------------------------

    /// One Omnigraph graph commit on `ob` holding `item_rows` and the ledger row of `commit`,
    /// tagged with `tag`. Returns the Omnigraph commit id.
    pub(crate) async fn write(
        &self,
        ob: &str,
        tag: &CommitId,
        item_rows: Vec<Value>,
        ledger: Option<(&Commit, usize, bool)>,
    ) -> Result<String, StoreError> {
        self.write_carrying(ob, tag, item_rows, ledger, &[], None)
            .await
    }

    /// [`Self::write`] with `carry`, records of earlier commits, written into the `Index` table
    /// of `ob` in the same engine commit (spec 0117: this is how a commit on `main` gets its
    /// parent's record onto disk with no second engine commit). `expected_parent` is the
    /// Omnigraph commit the caller read the branch's head as: when the engine says the new
    /// commit sits on another one, someone else moved the branch while this commit was written
    /// (it has landed on top of theirs), which is an error, not a success.
    pub(crate) async fn write_carrying(
        &self,
        ob: &str,
        tag: &CommitId,
        item_rows: Vec<Value>,
        ledger: Option<(&Commit, usize, bool)>,
        carry: &[Rec],
        expected_parent: Option<&str>,
    ) -> Result<String, StoreError> {
        let mut lines = Vec::with_capacity(item_rows.len() + 1 + carry.len());
        // What this write replaces, kept so that the image of the commit it makes can be
        // derived from its parent's (a row that does not parse just means no delta).
        let edits: Option<Vec<(Arc<str>, Arc<ItemRow>)>> = item_rows
            .iter()
            .map(|r| row_of(r).ok().map(|(k, row)| (Arc::from(k), Arc::new(row))))
            .collect();
        for r in item_rows {
            lines.push(json!({"type": "Item", "data": r}).to_string());
        }
        if let Some((commit, depth, redacted)) = ledger {
            lines.push(
                json!({"type": "Ledger", "data": {
                    "key": commit.id.as_str(),
                    "body": Self::rec_json(commit, depth, redacted, false)?,
                }})
                .to_string(),
            );
        }
        for rec in carry {
            lines.push(Self::index_line(rec)?);
        }
        let data = lines.join("\n");
        let receipt = self
            .session
            .load_as_with_receipt(
                ob,
                None,
                &data,
                LoadMode::Merge,
                Some(&format!("{TAG}{tag}")),
            )
            .await
            .map_err(|e| {
                if is_fenced(&e) {
                    self.lost_claim();
                }
                be(e)
            })?;
        let og = receipt.commit.graph_commit_id;
        self.note_head(ob, &og);
        self.cache().og_to_ours.insert(og.clone(), tag.clone());
        if let Some(expected) = expected_parent
            && receipt.commit.parent_commit_id.as_deref() != Some(expected)
        {
            // The commit is on the bucket and cannot be taken back. Nothing this handle saw of
            // the heads can be trusted any more.
            self.heads().clear();
            self.claimed.store(false, Ordering::SeqCst);
            return Err(StoreError::Backend(format!(
                "branch {ob} moved from {expected} to {:?} while a commit was written to it \
                 (another process is writing this graph); the commit was not written on the \
                 head it was made for",
                receipt.commit.parent_commit_id
            )));
        }
        if let (Some(edits), Some(parent)) = (edits, receipt.commit.parent_commit_id) {
            self.remember_delta(&og, parent, edits);
        }
        Ok(og)
    }

    fn index_line(rec: &Rec) -> Result<String, StoreError> {
        Ok(json!({"type": "Index", "data": {
            "key": rec.commit.id.as_str(),
            "og": rec.og,
            "body": Self::rec_json(&rec.commit, rec.depth, rec.redacted, rec.compacted)?,
        }})
        .to_string())
    }

    /// Records `rec` in the global index (a second Omnigraph commit, on the index branch).
    pub(crate) async fn index(&self, rec: &Rec) -> Result<(), StoreError> {
        let line = Self::index_line(rec)?;
        self.session
            .load_as(INDEX_BRANCH, None, &line, LoadMode::Merge, Some("ko:index"))
            .await
            .map_err(be)?;
        self.remember(rec);
        Ok(())
    }

    pub(crate) fn stats(&self) -> CacheStats {
        let st = self.images();
        CacheStats {
            images: st.kept.len(),
            bytes: st.kept.iter().map(|(_, i)| i.bytes()).sum(),
            budget: self.limits.budget_bytes,
            too_big: st.too_big,
            pending_commits: st.pending.len(),
            compacted_depth: self.compacted_depth.load(Ordering::SeqCst),
        }
    }

    // ---- compaction (spec 0092) --------------------------------------------------------------

    /// True when `depth` commits of history lie past the last compaction this handle knows of
    /// by `every` or more (`every == 0` never).
    pub(crate) fn compaction_due(&self, depth: usize, every: usize) -> bool {
        every > 0 && depth.saturating_sub(self.compacted_depth.load(Ordering::SeqCst)) >= every
    }

    /// Compacts the tables of `main` (the engine's `optimize`: many small fragments into few;
    /// it rewrites no row and deletes no file, so every old snapshot still reads as it did).
    ///
    /// The engine publishes the result as one more graph commit on `main`. It is tagged with
    /// the id of the commit it follows, so the head still maps to our commit id, and our record
    /// of that commit is re-pointed at it (`og`, `compacted`): reads pinned to the head commit
    /// then use the compacted tables. Needs the tenant's writer lock. Returns whether anything
    /// was compacted.
    pub(crate) async fn compact_main(&self) -> Result<bool, StoreError> {
        let (ours, og) = self.head(&BranchName::main()).await?;
        let tag = format!("{TAG}{ours}");
        let report = self
            .session
            .db()
            .optimize_as(Some(&tag), OptimizeRequest::default())
            .await
            .map_err(be)?;
        let Some(compacted) = report.graph_commit_id else {
            return Ok(false);
        };
        if report.input_commit.as_deref() != Some(og.as_str()) {
            // Only another process writing this graph can do that (unsupported). The commit
            // is published and carries our tag; what it holds is not what that commit held.
            return Err(StoreError::Backend(format!(
                "main was compacted on {:?}, not on the head {og} this handle read",
                report.input_commit
            )));
        }
        self.note_head("main", &compacted);
        self.cache()
            .og_to_ours
            .insert(compacted.clone(), ours.clone());
        self.remember_delta(&compacted, og, Vec::new());
        let mut rec = self.rec(&ours).await?;
        rec.og = compacted;
        rec.compacted = true;
        self.index(&rec).await?;
        Ok(true)
    }

    // ---- reads at an Omnigraph commit -------------------------------------------------------

    fn images(&self) -> std::sync::MutexGuard<'_, Images> {
        self.images.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn kept_image(&self, og: &str) -> Option<Arc<Image>> {
        let mut st = self.images();
        let at = st.kept.iter().position(|(k, _)| k == og)?;
        let hit = st.kept.remove(at);
        let img = Arc::clone(&hit.1);
        st.kept.insert(0, hit);
        Some(img)
    }

    /// Remembers the rows a write of ours replaced, for deriving the image of the commit it
    /// made (`og`, written on top of `parent`). Bounded: the oldest are forgotten, and a
    /// commit whose rows are a large part of the budget is not remembered at all (its image is
    /// then scanned).
    fn remember_delta(&self, og: &str, parent: String, rows: Vec<(Arc<str>, Arc<ItemRow>)>) {
        let bytes: usize = rows.iter().map(|(k, r)| r.cost(k)).sum();
        let room = self.limits.budget_bytes / 8;
        if bytes > room {
            return;
        }
        let mut st = self.images();
        if let Some(old) = st.pending.insert(
            og.to_owned(),
            Arc::new(Delta {
                parent,
                rows,
                bytes,
            }),
        ) {
            st.pending_bytes = st.pending_bytes.saturating_sub(old.bytes);
        } else {
            st.order.push_back(og.to_owned());
        }
        st.pending_bytes += bytes;
        while st.order.len() > PENDING_MAX_COMMITS || st.pending_bytes > room {
            let Some(oldest) = st.order.pop_front() else {
                break;
            };
            if let Some(d) = st.pending.remove(&oldest) {
                st.pending_bytes = st.pending_bytes.saturating_sub(d.bytes);
            }
        }
    }

    /// The image of `og` made from the image of an earlier commit this handle holds and the
    /// rows of the writes in between; `None` when the chain of writes is not known back to a
    /// held image.
    fn derive(&self, og: &str) -> Result<Option<Image>, StoreError> {
        let (base, chain) = {
            let st = self.images();
            let mut chain: Vec<Arc<Delta>> = Vec::new();
            let mut cur = og.to_owned();
            loop {
                if let Some((_, img)) = st.kept.iter().find(|(k, _)| *k == cur) {
                    break (Arc::clone(img), chain);
                }
                let Some(d) = st.pending.get(&cur) else {
                    return Ok(None);
                };
                chain.push(Arc::clone(d));
                cur = d.parent.clone();
                if chain.len() > DERIVE_MAX_CHAIN {
                    return Ok(None);
                }
            }
        };
        let mut merged: HashMap<Arc<str>, Arc<ItemRow>> = HashMap::new();
        for d in chain.iter().rev() {
            for (k, r) in &d.rows {
                merged.insert(Arc::clone(k), Arc::clone(r));
            }
        }
        let edits: Vec<(Arc<str>, Arc<ItemRow>)> = merged.into_iter().collect();
        base.apply(&edits).map(Some)
    }

    /// Holds `img` as the image of `og` if it fits the budget, evicting the least recently
    /// used others to make room. An image over the budget by itself is not held, and neither
    /// is any later one: reads of this handle go to the engine (`too_big`).
    fn keep(&self, og: &str, img: Image) -> Option<Arc<Image>> {
        let img = Arc::new(img);
        let mut st = self.images();
        if img.bytes() > self.limits.budget_bytes {
            st.too_big = true;
            st.kept.clear();
            return None;
        }
        st.kept.retain(|(k, _)| k != og);
        st.kept.insert(0, (og.to_owned(), Arc::clone(&img)));
        self.evict(&mut st);
        Some(img)
    }

    /// Drops least recently used images until the count and the budget hold. A branch's head
    /// image goes last: it is the one every read of the branch needs.
    fn evict(&self, st: &mut Images) {
        let heads: BTreeSet<String> = self.heads().values().cloned().collect();
        loop {
            let total: usize = st.kept.iter().map(|(_, i)| i.bytes()).sum();
            if st.kept.len() <= 1
                || (st.kept.len() <= IMAGES_KEPT && total <= self.limits.budget_bytes)
            {
                return;
            }
            let victim = (1..st.kept.len())
                .rev()
                .find(|&i| !heads.contains(&st.kept[i].0))
                .unwrap_or(st.kept.len() - 1);
            st.kept.remove(victim);
        }
    }

    /// The `Item` rows at `og`: from memory when held, else derived from the image of the
    /// commit this handle's own write was made on, else read once. `None` when the table does
    /// not fit the budget: reads then query the engine.
    ///
    /// Every read of a request is at the same commit, and on object storage each engine query
    /// costs a freshness probe plus the table's data files over the network, so one scan
    /// replaces dozens of point queries, and a derivation replaces the scan after a write.
    async fn image(&self, og: &str) -> Result<Option<Arc<Image>>, StoreError> {
        if let Some(img) = self.kept_image(og) {
            return Ok(Some(img));
        }
        if self.images().too_big {
            return Ok(None);
        }
        let _one = self.scanning.lock().await;
        if let Some(img) = self.kept_image(og) {
            return Ok(Some(img));
        }
        if self.images().too_big {
            return Ok(None);
        }
        if let Some(img) = self.derive(og)? {
            return Ok(self.keep(og, img));
        }
        let found = self.query_at(og, "items_scan", ParamMap::new()).await?;
        if found.len() > self.limits.scan_rows() {
            self.images().too_big = true;
            return Ok(None);
        }
        let Some(img) = Self::image_of(&found, self.limits.budget_bytes)? else {
            self.images().too_big = true;
            return Ok(None);
        };
        Ok(self.keep(og, img))
    }

    /// Like [`Self::image`] for commits that are not the one being served (the purge reads
    /// every old commit): held images are used and a table of at most `SMALL_TABLE_ROWS` rows
    /// is scanned, but a bigger one is never scanned for this, so a purge of a large tenant
    /// asks the engine for the few rows it needs instead.
    async fn image_small(&self, og: &str) -> Result<Option<Arc<Image>>, StoreError> {
        if let Some(img) = self.kept_image(og) {
            return Ok(Some(img));
        }
        if self.images().too_big || self.small_over.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let _one = self.scanning.lock().await;
        if let Some(img) = self.kept_image(og) {
            return Ok(Some(img));
        }
        if let Some(img) = self.derive(og)? {
            return Ok(self.keep(og, img));
        }
        let found = self
            .query_at(og, "items_scan_small", ParamMap::new())
            .await?;
        if found.len() > SMALL_TABLE_ROWS {
            self.small_over.store(true, Ordering::SeqCst);
            return Ok(None);
        }
        let Some(img) = Self::image_of(&found, self.limits.budget_bytes)? else {
            return Ok(None);
        };
        Ok(self.keep(og, img))
    }

    /// An image of scanned rows; `None` when their text alone is over `budget`.
    fn image_of(found: &[Value], budget: usize) -> Result<Option<Image>, StoreError> {
        let mut rows = Vec::with_capacity(found.len());
        let mut bytes = 0usize;
        for row in found {
            let (key, r) = row_of(row)?;
            bytes += r.cost(&key);
            if bytes > budget {
                return Ok(None);
            }
            rows.push((key, r));
        }
        Image::from_rows(rows).map(Some)
    }

    pub(crate) async fn get_item(
        &self,
        og: &str,
        key: String,
    ) -> Result<Option<String>, StoreError> {
        if let Some(img) = self.image(og).await? {
            return Ok(img.live_body(&key).map(str::to_owned));
        }
        let found = self
            .query_at(og, "item_by_key", params(&[("k", lit(&key))]))
            .await?;
        match found.first() {
            Some(row) if field_bool(row, "live")? => Ok(Some(field_str(row, "body")?.to_owned())),
            _ => Ok(None),
        }
    }

    pub(crate) async fn get_node(&self, og: &str, id: NodeId) -> Result<Option<Node>, StoreError> {
        match self.get_item(og, node_key(id)).await? {
            Some(body) => Ok(Some(serde_json::from_str(&body).map_err(be)?)),
            None => Ok(None),
        }
    }

    pub(crate) async fn get_edge(&self, og: &str, id: EdgeId) -> Result<Option<Edge>, StoreError> {
        match self.get_item(og, edge_key(id)).await? {
            Some(body) => Ok(Some(serde_json::from_str(&body).map_err(be)?)),
            None => Ok(None),
        }
    }

    /// The ids among `ids` that are live nodes at `og`.
    pub(crate) async fn live_nodes(
        &self,
        og: &str,
        ids: &BTreeSet<NodeId>,
    ) -> Result<BTreeSet<NodeId>, StoreError> {
        if ids.is_empty() {
            return Ok(BTreeSet::new());
        }
        if let Some(img) = self.image(og).await? {
            return Ok(ids
                .iter()
                .filter(|i| img.is_live_node(&node_key(**i)))
                .copied()
                .collect());
        }
        let keys = Literal::List(ids.iter().map(|i| Literal::String(node_key(*i))).collect());
        let found = self
            .query_at(og, "items_by_keys", params(&[("ks", keys)]))
            .await?;
        let mut out = BTreeSet::new();
        for row in &found {
            if field_bool(row, "live")? {
                let key = field_str(row, "key")?;
                if let Some(id) = key
                    .strip_prefix("n:")
                    .and_then(|s| s.parse::<NodeId>().ok())
                {
                    out.insert(id);
                }
            }
        }
        Ok(out)
    }

    pub(crate) async fn nodes_of_type(&self, og: &str, ty: &str) -> Result<Vec<Node>, StoreError> {
        if let Some(img) = self.image(og).await? {
            return img.nodes_of_type(ty);
        }
        let found = self
            .query_at(og, "nodes_of_type", params(&[("t", lit(ty))]))
            .await?;
        let mut out = Vec::with_capacity(found.len());
        for row in &found {
            out.push(serde_json::from_str::<Node>(field_str(row, "body")?).map_err(be)?);
        }
        out.sort_by_key(|n| n.id);
        Ok(out)
    }

    pub(crate) async fn edges_at(
        &self,
        og: &str,
        node: NodeId,
        outgoing: bool,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        if let Some(img) = self.image(og).await? {
            return img.edges(node, outgoing, ty);
        }
        let (name, param) = if outgoing {
            ("edges_out", "f")
        } else {
            ("edges_in", "t")
        };
        let found = self
            .query_at(og, name, params(&[(param, lit(&node.to_string()))]))
            .await?;
        let mut out = Vec::new();
        for row in &found {
            let e: Edge = serde_json::from_str(field_str(row, "body")?).map_err(be)?;
            if ty.is_none_or(|t| e.ty.as_str() == t) {
                out.push(e);
            }
        }
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    /// Every live node and edge at `og`.
    pub(crate) async fn load_snapshot(&self, og: &str) -> Result<Snapshot, StoreError> {
        if let Some(img) = self.image(og).await? {
            return img.snapshot();
        }
        let found = self.query_at(og, "all_items", ParamMap::new()).await?;
        let mut snap = Snapshot::default();
        for row in &found {
            if !field_bool(row, "live")? {
                continue;
            }
            let body = field_str(row, "body")?;
            match field_str(row, "kind")? {
                "n" => {
                    let n: Node = serde_json::from_str(body).map_err(be)?;
                    snap.nodes.insert(n.id, n);
                }
                _ => {
                    let e: Edge = serde_json::from_str(body).map_err(be)?;
                    snap.edges.insert(e.id, e);
                }
            }
        }
        Ok(snap)
    }

    /// Text search over the live nodes at `og` (spec 0004 rule 10): the share of the query's
    /// tokens a node contains, best first, ties by node id. Served from the image's token
    /// index, which is built on the first search of an image and kept up to date by the images
    /// derived from it; when the index does not fit the budget the image's nodes are scanned,
    /// and when there is no image the engine's snapshot is.
    pub(crate) async fn search(
        &self,
        og: &str,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let q = query_tokens(query);
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let Some(img) = self.image(og).await? else {
            let snap = self.load_snapshot(og).await?;
            return Ok(search_nodes(snap.nodes.values(), &q, types, limit));
        };
        let text = match img.text() {
            Some(t) => Some(t),
            None => {
                let room = self.limits.budget_bytes.saturating_sub(img.bytes());
                let built = {
                    let img = Arc::clone(&img);
                    tokio::task::spawn_blocking(move || img.ensure_text(room))
                        .await
                        .map_err(be)??
                };
                if built.is_some() {
                    let mut st = self.images();
                    self.evict(&mut st);
                }
                built
            }
        };
        match text {
            Some(t) => Ok(img.search_indexed(&t, &q, types, limit)),
            None => img.search_scan(&q, types, limit),
        }
    }

    /// Every commit record, in no particular order: `main`'s `Index` table, the global index
    /// branch, and the head of `main` from its `Ledger` row (spec 0117). No size limit.
    pub(crate) async fn all_recs(&self) -> Result<Vec<Rec>, StoreError> {
        let found = self.scan_recs(false).await?.unwrap_or_default();
        let mut by_id: HashMap<CommitId, Rec> = HashMap::with_capacity(found.len());
        for rec in found {
            by_id.entry(rec.commit.id.clone()).or_insert(rec);
        }
        Ok(by_id.into_values().collect())
    }

    /// The `Item` rows stored at `og` for `keys`, exactly as stored (tombstones included),
    /// by key.
    pub(crate) async fn raw_items(
        &self,
        og: &str,
        keys: &[String],
    ) -> Result<HashMap<String, Value>, StoreError> {
        let mut out = HashMap::new();
        if let Some(img) = self.image_small(og).await? {
            for key in keys {
                let Some(r) = img.row(key) else { continue };
                let mut o = serde_json::Map::new();
                o.insert("key".to_owned(), json!(key));
                o.insert("kind".to_owned(), json!(r.kind));
                o.insert("ty".to_owned(), json!(r.ty));
                o.insert("live".to_owned(), json!(r.live));
                o.insert("body".to_owned(), json!(r.body));
                for (f, v) in [("from_id", &r.from_id), ("to_id", &r.to_id)] {
                    if let Some(v) = v {
                        o.insert(f.to_owned(), json!(v));
                    }
                }
                out.insert(key.clone(), Value::Object(o));
            }
            return Ok(out);
        }
        for chunk in keys.chunks(200) {
            let list = Literal::List(chunk.iter().map(|k| lit(k)).collect());
            let found = self
                .query_at(og, "items_raw_by_keys", params(&[("ks", list)]))
                .await?;
            for row in &found {
                let key = field_str(row, "key")?.to_owned();
                let mut o = serde_json::Map::new();
                o.insert("key".to_owned(), json!(key));
                o.insert("kind".to_owned(), json!(field_str(row, "kind")?));
                o.insert("ty".to_owned(), json!(field_str(row, "ty")?));
                o.insert("live".to_owned(), json!(field_bool(row, "live")?));
                o.insert("body".to_owned(), json!(field_str(row, "body")?));
                for f in ["from_id", "to_id"] {
                    if let Some(v) = row
                        .get(format!("i.{f}"))
                        .or_else(|| row.get(f))
                        .and_then(Value::as_str)
                    {
                        o.insert(f.to_owned(), json!(v));
                    }
                }
                out.insert(key, Value::Object(o));
            }
        }
        Ok(out)
    }

    /// Repairs the global index after a crash between a data commit and its index write, which
    /// only commits on branches (and the root commit) still have: the head of `main` has no
    /// index row by design (spec 0117) and `rec` finds it in its ledger row, so it is found here
    /// and left alone. Under the per-tenant write lock only the newest commit of a branch can be
    /// missing, so this checks each branch head and indexes it from its ledger row when absent.
    pub(crate) async fn reindex(&self) -> Result<(), StoreError> {
        for ob in self.og_branches().await? {
            let Some(b) = our_branch(&ob) else { continue };
            let (cur, og) = self.head(&b).await?;
            if self.rec(&cur).await.is_ok() {
                continue;
            }
            let Some(rec) = self.rec_from_ledger(&cur, og).await? else {
                continue;
            };
            self.index(&rec).await?;
        }
        Ok(())
    }
}
