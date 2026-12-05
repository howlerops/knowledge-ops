//! One open tenant graph: the Omnigraph handle, its fixed schema and queries, and the
//! per-handle commit-record cache.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ko_kernel::{BranchName, CommitId, Edge, EdgeId, Node, NodeId};
use ko_store::{Commit, StoreError};
use omnigraph::Session;
use omnigraph::db::{Omnigraph, ReadTarget, SnapshotId};
use omnigraph::loader::LoadMode;
use omnigraph::settings::SessionSettings;
use omnigraph_compiler::ir::ParamMap;
use omnigraph_compiler::query::ast::Literal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ko_store::snapshot::Snapshot;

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
  limit 2001
}
query index_scan() {
  match { $i: Index }
  return { $i.key, $i.og, $i.body }
  limit 5001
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
}

#[derive(Default)]
struct Cache {
    recs: HashMap<CommitId, Rec>,
    og_to_ours: HashMap<String, CommitId>,
}

/// Most `Item` rows an [`Image`] holds (the scan query's `limit` is one more).
const IMAGE_MAX_ROWS: usize = 2000;
/// Most bytes of `body` an [`Image`] holds.
const IMAGE_MAX_BYTES: usize = 4 << 20;
/// Images kept per handle, and the most body text they hold together: a request reads the
/// head and a few older commits (an erasure's history, a diff), and each older commit is a
/// separate cold read on object storage.
/// Most commit records one scan of the index loads (the scan query's `limit` is one more), and
/// the most bytes of record text.
const INDEX_SCAN_MAX_ROWS: usize = 5000;
const INDEX_SCAN_MAX_BYTES: usize = 16 << 20;
const IMAGES_KEPT: usize = 16;
const IMAGES_BUDGET_BYTES: usize = 16 << 20;

/// One stored `Item` row.
#[derive(Debug)]
struct ItemRow {
    kind: String,
    ty: String,
    from_id: Option<String>,
    to_id: Option<String>,
    live: bool,
    body: String,
}

/// Every `Item` row at one Omnigraph commit, in memory. A commit never changes, so what is
/// read from an image is what a query at that commit returns, and there is nothing to
/// invalidate: a purge builds a new graph with a new handle and so a new, empty cache.
#[derive(Debug, Default)]
struct Image {
    rows: HashMap<String, ItemRow>,
    bytes: usize,
}

#[derive(Default)]
struct Images {
    /// Most recently used first.
    kept: Vec<(String, Arc<Image>)>,
    /// A scan found more than the limits allow: queries go to the engine from then on.
    too_big: bool,
}

pub(crate) struct Graph {
    /// The URI this handle was opened or created at (a purge compares it with the pointer).
    uri: String,
    session: Session,
    /// The `Item` rows of recently read commits (spec 0086).
    images: Mutex<Images>,
    /// Only one scan at a time: concurrent first reads wait for it instead of repeating it.
    scanning: tokio::sync::Mutex<()>,
    /// Readers hold it shared; a purge holds it exclusively while it swaps the directory.
    pub gate: Arc<tokio::sync::RwLock<()>>,
    /// Set (under the gate) once a purge replaced this handle's directory: the handle must not
    /// be used again.
    stale: AtomicBool,
    /// Serialises writers (shared across handles of one tenant by the store).
    pub write: Arc<tokio::sync::Mutex<()>>,
    cache: Mutex<Cache>,
    /// A scan of the index found more records than it may hold: records are fetched one by one.
    index_too_big: AtomicBool,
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
    ) -> Result<Self, StoreError> {
        let db = Omnigraph::init(uri, SCHEMA).await.map_err(be)?;
        Ok(Self::wrap(uri, db, write))
    }

    pub(crate) async fn open(
        uri: &str,
        write: Arc<tokio::sync::Mutex<()>>,
    ) -> Result<Self, StoreError> {
        let db = Omnigraph::open(uri).await.map_err(be)?;
        Ok(Self::wrap(uri, db, write))
    }

    pub(crate) async fn exists(uri: &str) -> Result<bool, StoreError> {
        Omnigraph::exists(uri).await.map_err(be)
    }

    fn wrap(uri: &str, db: Omnigraph, write: Arc<tokio::sync::Mutex<()>>) -> Self {
        Self {
            uri: uri.to_owned(),
            session: Session::from_defaults(Arc::new(db), SessionSettings::default()),
            gate: Arc::new(tokio::sync::RwLock::new(())),
            stale: AtomicBool::new(false),
            write,
            cache: Mutex::new(Cache::default()),
            index_too_big: AtomicBool::new(false),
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
            .query(target, QUERIES, name, &p)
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
                .query_with_head(ReadTarget::Branch(branch.clone()), QUERIES, name, &p)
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
                QUERIES,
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

    /// A commit record from the global index.
    pub(crate) async fn rec(&self, id: &CommitId) -> Result<Rec, StoreError> {
        if let Some(r) = self.cache().recs.get(id) {
            return Ok(r.clone());
        }
        // The index is a separate branch, and reading a branch the handle is not on costs
        // several requests on object storage. A walk over history asks for one record after
        // another, so a miss loads the whole index in one query when it is small.
        if self.load_index().await?
            && let Some(r) = self.cache().recs.get(id)
        {
            return Ok(r.clone());
        }
        let found = self
            .query(
                ReadTarget::Branch(INDEX_BRANCH.to_owned()),
                "index_by_key",
                params(&[("k", lit(id.as_str()))]),
            )
            .await?;
        let row = found
            .first()
            .ok_or_else(|| StoreError::CommitNotFound(id.to_string()))?;
        let rec = Self::rec_of(row)?;
        self.remember(&rec);
        Ok(rec)
    }

    fn rec_of(row: &Value) -> Result<Rec, StoreError> {
        let body: RecBody = serde_json::from_str(field_str(row, "body")?).map_err(be)?;
        Ok(Rec {
            commit: body.commit,
            depth: body.depth,
            og: field_str(row, "og")?.to_owned(),
            redacted: body.redacted,
        })
    }

    /// Reads every record of the index into the cache when there are not too many; says whether
    /// it did. Records never change within a handle (a purge writes a new graph), so what is
    /// loaded stays right, and the records a concurrent write added meanwhile are in the cache
    /// already because the write remembers them.
    async fn load_index(&self) -> Result<bool, StoreError> {
        if self.index_too_big.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let found = self
            .query(
                ReadTarget::Branch(INDEX_BRANCH.to_owned()),
                "index_scan",
                ParamMap::new(),
            )
            .await?;
        let bytes: usize = found
            .iter()
            .map(|r| field_str(r, "body").map_or(0, str::len))
            .sum();
        if found.len() > INDEX_SCAN_MAX_ROWS || bytes > INDEX_SCAN_MAX_BYTES {
            self.index_too_big.store(true, Ordering::SeqCst);
            return Ok(false);
        }
        for row in &found {
            let rec = Self::rec_of(row)?;
            let mut c = self.cache();
            c.og_to_ours
                .entry(rec.og.clone())
                .or_insert_with(|| rec.commit.id.clone());
            c.recs.entry(rec.commit.id.clone()).or_insert(rec);
        }
        Ok(true)
    }

    pub(crate) fn remember(&self, rec: &Rec) {
        let mut c = self.cache();
        c.og_to_ours.insert(rec.og.clone(), rec.commit.id.clone());
        c.recs.insert(rec.commit.id.clone(), rec.clone());
    }

    fn rec_json(commit: &Commit, depth: usize, redacted: bool) -> Result<String, StoreError> {
        serde_json::to_string(&RecBody {
            commit: commit.clone(),
            depth,
            redacted,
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
        let mut lines = Vec::with_capacity(item_rows.len() + 1);
        for r in item_rows {
            lines.push(json!({"type": "Item", "data": r}).to_string());
        }
        if let Some((commit, depth, redacted)) = ledger {
            lines.push(
                json!({"type": "Ledger", "data": {
                    "key": commit.id.as_str(),
                    "body": Self::rec_json(commit, depth, redacted)?,
                }})
                .to_string(),
            );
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
            .map_err(be)?;
        let og = receipt.commit.graph_commit_id;
        self.note_head(ob, &og);
        self.cache().og_to_ours.insert(og.clone(), tag.clone());
        Ok(og)
    }

    /// Records `rec` in the global index (a second Omnigraph commit, on the index branch).
    pub(crate) async fn index(&self, rec: &Rec) -> Result<(), StoreError> {
        let line = json!({"type": "Index", "data": {
            "key": rec.commit.id.as_str(),
            "og": rec.og,
            "body": Self::rec_json(&rec.commit, rec.depth, rec.redacted)?,
        }})
        .to_string();
        self.session
            .load_as(INDEX_BRANCH, None, &line, LoadMode::Merge, Some("ko:index"))
            .await
            .map_err(be)?;
        self.remember(rec);
        Ok(())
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

    /// The `Item` rows at `og`, read once. `None` when the table is too big to hold (more
    /// than `IMAGE_MAX_ROWS` rows or `IMAGE_MAX_BYTES` of text): reads then query the engine.
    ///
    /// Every read of a request is at the same commit, and on object storage each engine query
    /// costs a freshness probe plus the table's data files over the network, so one scan
    /// replaces dozens of point queries.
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
        let found = self.query_at(og, "items_scan", ParamMap::new()).await?;
        let mut bytes = 0usize;
        let mut img = Image::default();
        let mut over = found.len() > IMAGE_MAX_ROWS;
        for row in &found {
            if over {
                break;
            }
            let body = field_str(row, "body")?.to_owned();
            bytes += body.len();
            over = bytes > IMAGE_MAX_BYTES;
            let opt = |f: &str| {
                row.get(format!("i.{f}"))
                    .or_else(|| row.get(f))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            img.rows.insert(
                field_str(row, "key")?.to_owned(),
                ItemRow {
                    kind: field_str(row, "kind")?.to_owned(),
                    ty: field_str(row, "ty")?.to_owned(),
                    from_id: opt("from_id"),
                    to_id: opt("to_id"),
                    live: field_bool(row, "live")?,
                    body,
                },
            );
        }
        let mut st = self.images();
        if over {
            st.too_big = true;
            return Ok(None);
        }
        img.bytes = bytes;
        let img = Arc::new(img);
        st.kept.insert(0, (og.to_owned(), Arc::clone(&img)));
        st.kept.truncate(IMAGES_KEPT);
        while st.kept.len() > 1
            && st.kept.iter().map(|(_, i)| i.bytes).sum::<usize>() > IMAGES_BUDGET_BYTES
        {
            st.kept.pop();
        }
        Ok(Some(img))
    }

    pub(crate) async fn get_item(
        &self,
        og: &str,
        key: String,
    ) -> Result<Option<String>, StoreError> {
        if let Some(img) = self.image(og).await? {
            return Ok(img
                .rows
                .get(&key)
                .filter(|r| r.live)
                .map(|r| r.body.clone()));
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
                .filter(|i| img.rows.get(&node_key(**i)).is_some_and(|r| r.live))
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
            let mut out = Vec::new();
            for r in img.rows.values() {
                if r.live && r.kind == "n" && r.ty == ty {
                    out.push(serde_json::from_str::<Node>(&r.body).map_err(be)?);
                }
            }
            out.sort_by_key(|n| n.id);
            return Ok(out);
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
            let at = node.to_string();
            let mut out = Vec::new();
            for r in img.rows.values() {
                let end = if outgoing { &r.from_id } else { &r.to_id };
                if r.live && r.kind == "e" && end.as_deref() == Some(at.as_str()) {
                    let e: Edge = serde_json::from_str(&r.body).map_err(be)?;
                    if ty.is_none_or(|t| e.ty.as_str() == t) {
                        out.push(e);
                    }
                }
            }
            out.sort_by_key(|e| e.id);
            return Ok(out);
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
            let mut snap = Snapshot::default();
            for r in img.rows.values().filter(|r| r.live) {
                if r.kind == "n" {
                    let n: Node = serde_json::from_str(&r.body).map_err(be)?;
                    snap.nodes.insert(n.id, n);
                } else {
                    let e: Edge = serde_json::from_str(&r.body).map_err(be)?;
                    snap.edges.insert(e.id, e);
                }
            }
            return Ok(snap);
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

    /// Every commit record of the global index, in no particular order.
    pub(crate) async fn all_recs(&self) -> Result<Vec<Rec>, StoreError> {
        let found = self
            .query(
                ReadTarget::Branch(INDEX_BRANCH.to_owned()),
                "all_index",
                ParamMap::new(),
            )
            .await?;
        let mut out = Vec::with_capacity(found.len());
        for row in &found {
            let body: RecBody = serde_json::from_str(field_str(row, "body")?).map_err(be)?;
            out.push(Rec {
                commit: body.commit,
                depth: body.depth,
                og: field_str(row, "og")?.to_owned(),
                redacted: body.redacted,
            });
        }
        Ok(out)
    }

    /// The `Item` rows stored at `og` for `keys`, exactly as stored (tombstones included),
    /// by key.
    pub(crate) async fn raw_items(
        &self,
        og: &str,
        keys: &[String],
    ) -> Result<HashMap<String, Value>, StoreError> {
        let mut out = HashMap::new();
        if let Some(img) = self.image(og).await? {
            for key in keys {
                let Some(r) = img.rows.get(key) else { continue };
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

    /// Repairs the global index after a crash between a data commit and its index write.
    /// Under the per-tenant write lock only the newest commit of a branch can be missing, so
    /// this checks each branch head and indexes it from its ledger row when absent.
    pub(crate) async fn reindex(&self) -> Result<(), StoreError> {
        for ob in self.og_branches().await? {
            let Some(b) = our_branch(&ob) else { continue };
            let (cur, og) = self.head(&b).await?;
            if self.rec(&cur).await.is_ok() {
                continue;
            }
            let found = self
                .query_at(&og, "ledger_by_key", params(&[("k", lit(cur.as_str()))]))
                .await?;
            let Some(row) = found.first() else { continue };
            let body: RecBody = serde_json::from_str(field_str(row, "body")?).map_err(be)?;
            let rec = Rec {
                commit: body.commit,
                depth: body.depth,
                og,
                redacted: body.redacted,
            };
            self.index(&rec).await?;
        }
        Ok(())
    }
}
