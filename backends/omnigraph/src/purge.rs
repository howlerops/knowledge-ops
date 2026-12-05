//! Purging erased history (spec 0067, ADR 0014).
//!
//! Omnigraph keeps every old version of a row on disk (Lance fragments and manifests), has no
//! API that rewrites a past version, and its only way of dropping old versions (`cleanup_as`)
//! also drops the graph commits our history is mapped to. So a purge is a **rebuild**: every
//! commit of ours is replayed, with the erased text replaced, into a fresh graph beside the
//! old one; a one-line pointer file is then atomically switched to the new directory and the
//! old directory is deleted. (The engine records absolute paths inside a graph, so a graph
//! directory cannot be renamed; the pointer is what makes the swap one atomic step.)
//! This module holds the pure rewrite rule, the replay, and the directory swap with its crash
//! recovery. The store (`lib.rs`) drives them under the tenant's writer lock.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ko_kernel::{BranchName, CommitId, Node};
use ko_store::{Purge, PurgeBlock, Purged, Replacement, StoreError};
use omnigraph::storage::StorageAdapter;
use serde_json::Value;

use crate::graph::{Graph, Rec, be, edge_key, node_key, og_branch, our_branch};

/// The step of a purge after which a test makes it fail, leaving the disk exactly as a crash
/// at that point would. Not part of the supported API.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeStep {
    /// The rebuilt graph is complete and flushed; the pointer still names the old graph.
    Built,
    /// The pointer names the new graph; the old directory still exists.
    Switched,
    /// The old directory is deleted.
    OldRemoved,
}

/// The file in a tenant directory that names the live graph directory.
pub(crate) const POINTER: &str = "graph.current";
/// The directory name used when there is no pointer (every graph before the first purge).
pub(crate) const BASE: &str = "graph.omni";

/// What a purge does to one version of a node (the rule of `MemoryStore`).
pub(crate) fn rewrite(purge: &Purge, node: &Node) -> Node {
    let mut new = node.clone();
    if let Some(replacement) = purge.nodes.get(&node.id) {
        match replacement {
            Replacement::Props(set) => {
                for (k, v) in set {
                    if let Some(slot) = new.props.get_mut(k) {
                        *slot = v.clone();
                    }
                }
            }
            Replacement::Remove => new.props.clear(),
        }
    } else if let Some(v) = purge
        .versions
        .iter()
        .find(|v| v.node == node.id && v.old == node.props)
    {
        new.props = v.new.clone();
    }
    new
}

/// Every commit that is `before` or descends from it.
fn descendants(recs: &HashMap<CommitId, Rec>, before: &CommitId) -> HashSet<CommitId> {
    let mut children: HashMap<&CommitId, Vec<&CommitId>> = HashMap::new();
    for r in recs.values() {
        for p in &r.commit.parents {
            children.entry(p).or_default().push(&r.commit.id);
        }
    }
    let mut seen = HashSet::new();
    let mut stack = vec![before.clone()];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if let Some(kids) = children.get(&c) {
            stack.extend(kids.iter().map(|k| (*k).clone()));
        }
    }
    seen
}

/// The `Item` rows a commit wrote (with the purge applied when asked) and how many node
/// versions that rewrote.
struct Replay {
    rows: Vec<Value>,
    versions: usize,
}

async fn replay_rows(
    old_graph: &Graph,
    rec: &Rec,
    purge: &Purge,
    rewrite_it: bool,
) -> Result<Replay, StoreError> {
    let mut keys: Vec<String> = rec
        .commit
        .changed_nodes
        .iter()
        .map(|n| node_key(*n))
        .collect();
    keys.extend(rec.commit.changed_edges.iter().map(|e| edge_key(*e)));
    let mut found = old_graph.raw_items(&rec.og, &keys).await?;
    let mut rows = Vec::with_capacity(keys.len());
    let mut versions = 0;
    for k in &keys {
        let mut row = found.remove(k).ok_or_else(|| {
            StoreError::Backend(format!(
                "commit {} lost its row {k} (stored data is inconsistent)",
                rec.commit.id
            ))
        })?;
        let live = row.get("live").and_then(Value::as_bool).unwrap_or(false);
        let is_node = row.get("kind").and_then(Value::as_str) == Some("n");
        if rewrite_it && live && is_node {
            let body = row.get("body").and_then(Value::as_str).unwrap_or_default();
            let node: Node = serde_json::from_str(body).map_err(be)?;
            let new = rewrite(purge, &node);
            if new != node {
                versions += 1;
                row["body"] = Value::String(serde_json::to_string(&new).map_err(be)?);
            }
        }
        rows.push(row);
    }
    Ok(Replay { rows, versions })
}

/// What a rebuild found.
pub(crate) struct Built {
    pub purged: Purged,
}

/// Replays the whole history of `old_graph` into a new graph at `new_uri`, with `purge`
/// applied to the commits that are neither `purge.before` nor its descendants. Returns
/// `None` (and writes nothing) when no stored version needs rewriting.
///
/// The new graph has the same commit ids, parents, metadata, depths, branch heads and index
/// as the old one; the engine's own history differs (it is one linear replay per fork).
pub(crate) async fn rebuild(
    old_graph: &Graph,
    purge: &Purge,
    new_uri: &str,
    lock: Arc<tokio::sync::Mutex<()>>,
    beat: Option<&Heartbeat<'_>>,
) -> Result<Option<Built>, StoreError> {
    let recs: HashMap<CommitId, Rec> = old_graph
        .all_recs()
        .await?
        .into_iter()
        .map(|r| (r.commit.id.clone(), r))
        .collect();
    if !recs.contains_key(&purge.before) {
        return Err(StoreError::CommitNotFound(purge.before.to_string()));
    }
    let keep = descendants(&recs, &purge.before);

    // Pass one: what would change, without writing anything.
    let mut order: Vec<&Rec> = recs.values().collect();
    order.sort_by(|a, b| (a.depth, &a.commit.id).cmp(&(b.depth, &b.commit.id)));
    let mut versions = 0usize;
    let mut redacted: BTreeSet<CommitId> = BTreeSet::new();
    if !purge.is_empty() {
        for rec in &order {
            if let Some(b) = beat {
                b.beat().await?;
            }
            if keep.contains(&rec.commit.id) {
                continue;
            }
            let r = replay_rows(old_graph, rec, purge, true).await?;
            if r.versions > 0 {
                versions += r.versions;
                redacted.insert(rec.commit.id.clone());
            }
        }
    }
    if versions == 0 {
        return Ok(None);
    }

    // The heads to reproduce, and the first-parent chain of main's head (the commits that
    // are written on main, because an engine branch cannot be re-pointed afterwards).
    let mut heads: BTreeMap<BranchName, CommitId> = BTreeMap::new();
    for ob in old_graph.og_branches().await? {
        if let Some(name) = our_branch(&ob) {
            let (head, _) = old_graph.head(&name).await?;
            heads.insert(name, head);
        }
    }
    let main_head = heads
        .get(&BranchName::main())
        .cloned()
        .ok_or_else(|| StoreError::Backend("main branch is missing".to_owned()))?;
    let mut main_chain: HashSet<CommitId> = HashSet::new();
    let mut cur = Some(main_head.clone());
    while let Some(c) = cur {
        cur = recs
            .get(&c)
            .ok_or_else(|| StoreError::CommitNotFound(c.to_string()))?
            .commit
            .parents
            .first()
            .cloned();
        main_chain.insert(c);
    }

    // Pass two: the replay.
    let new = Graph::create(new_uri, lock, old_graph.limits()).await?;
    new.create_index_branch().await?;
    let mut new_og: HashMap<CommitId, String> = HashMap::new();
    // Scratch branches (`ko/purge-N`, ignored by `our_branch`) keyed by their head.
    let mut scratch: HashMap<String, String> = HashMap::new();
    let mut made = 0usize;
    for rec in &order {
        if let Some(b) = beat {
            b.beat().await?;
        }
        let id = &rec.commit.id;
        let r = replay_rows(old_graph, rec, purge, !keep.contains(id)).await?;
        let is_redacted = rec.redacted || redacted.contains(id);
        let branch = match rec.commit.parents.first() {
            None => "main".to_owned(),
            Some(p) => {
                let p_og = new_og
                    .get(p)
                    .ok_or_else(|| StoreError::Backend(format!("parent {p} not replayed")))?
                    .clone();
                if main_chain.contains(id) {
                    "main".to_owned()
                } else if let Some(b) = scratch.remove(&p_og) {
                    b
                } else {
                    made += 1;
                    let name = format!("ko/purge-{made}");
                    new.create_raw_branch(&name, Graph::snap(&p_og)).await?;
                    name
                }
            }
        };
        let og = new
            .write(
                &branch,
                id,
                r.rows,
                Some((&rec.commit, rec.depth, is_redacted)),
            )
            .await?;
        new.index(&Rec {
            commit: rec.commit.clone(),
            depth: rec.depth,
            og: og.clone(),
            redacted: is_redacted,
            compacted: false,
        })
        .await?;
        if branch != "main" {
            scratch.insert(og.clone(), branch);
        }
        new_og.insert(id.clone(), og);
    }
    for (name, head) in &heads {
        if name.is_main() {
            continue;
        }
        let og = new_og
            .get(head)
            .ok_or_else(|| StoreError::Backend(format!("head {head} not replayed")))?;
        new.create_raw_branch(&og_branch(name), Graph::snap(og))
            .await?;
    }
    // The new graph must say what the old one said.
    for (name, head) in &heads {
        let (got, _) = new.head(name).await?;
        if got != *head {
            return Err(StoreError::Backend(format!(
                "rebuilt branch {name} heads {got}, expected {head}"
            )));
        }
    }
    Ok(Some(Built {
        purged: Purged {
            versions,
            commits: redacted.into_iter().collect(),
        },
    }))
}

// ---- the directory swap ---------------------------------------------------------------------

/// The live graph directory name of a tenant on disk: what the pointer says, else [`BASE`].
pub(crate) async fn current_name(tenant_dir: &Path) -> Result<String, StoreError> {
    match tokio::fs::read_to_string(tenant_dir.join(POINTER)).await {
        Ok(s) => {
            let name = s.lines().next().unwrap_or_default().trim();
            valid_name(name)?;
            Ok(name.to_owned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BASE.to_owned()),
        Err(e) => Err(be(e)),
    }
}

/// The directory name that follows `current` on disk (`graph.omni` then `graph.omni.g1`,
/// `.g2`, ...). One process purges a local tenant at a time, so the name needs no attempt id.
pub(crate) fn next_name(current: &str) -> String {
    name_of(generation(current) + 1)
}

pub(crate) async fn remove_dir(p: &Path) -> Result<(), StoreError> {
    match tokio::fs::remove_dir_all(p).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(be(e)),
    }
}

/// Flushes every file under `root` and every directory to disk.
pub(crate) async fn sync_tree(root: PathBuf) -> Result<(), StoreError> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        fn walk(p: &Path) -> std::io::Result<()> {
            let meta = std::fs::metadata(p)?;
            if meta.is_dir() {
                for e in std::fs::read_dir(p)? {
                    walk(&e?.path())?;
                }
            }
            std::fs::File::open(p)?.sync_all()
        }
        walk(&root)
    })
    .await
    .map_err(be)?
    .map_err(be)
}

/// Flushes one directory entry change.
pub(crate) async fn sync_dir(dir: PathBuf) -> Result<(), StoreError> {
    tokio::task::spawn_blocking(move || std::fs::File::open(dir)?.sync_all())
        .await
        .map_err(be)?
        .map_err(be)
}

/// The commit point of a purge: from the rename of the pointer on, `name` is the live graph.
/// The pointer is written beside itself and renamed over, so it is the old one or the new one.
pub(crate) async fn switch_to(tenant_dir: &Path, name: &str) -> Result<(), StoreError> {
    let tmp = tenant_dir.join(format!("{POINTER}.tmp"));
    tokio::fs::write(&tmp, format!("{name}\n"))
        .await
        .map_err(be)?;
    sync_tree(tmp.clone()).await?;
    tokio::fs::rename(&tmp, tenant_dir.join(POINTER))
        .await
        .map_err(be)?;
    sync_dir(tenant_dir.to_path_buf()).await
}

/// Deletes every graph directory of the tenant except `keep` (and a stray pointer temp file).
pub(crate) async fn sweep(tenant_dir: &Path, keep: &str) -> Result<(), StoreError> {
    let mut rd = match tokio::fs::read_dir(tenant_dir).await {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(be(e)),
    };
    while let Some(entry) = rd.next_entry().await.map_err(be)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == format!("{POINTER}.tmp") {
            tokio::fs::remove_file(entry.path()).await.map_err(be)?;
        } else if name.starts_with(BASE) && name != keep {
            remove_dir(&entry.path()).await?;
        }
    }
    sync_dir(tenant_dir.to_path_buf()).await
}

// ---- the tenant directory, local or on an object store --------------------------------------

/// The directory (a key prefix on a store) of one marker object per build in progress.
pub(crate) const ATTEMPTS: &str = "graph.attempts";

/// The message of a lost pointer race (the documented outcome of the loser).
pub(crate) const LOST_RACE: &str = "graph pointer changed during the purge; another writer won";

/// Where a tenant's graph generations and pointer live: a local directory, or a key prefix of
/// an object store (`s3://bucket/root/<tenant>`).
///
/// **On disk** (one process, the tenant's writer lock): build `graph.omni.g<N+1>`, switch the
/// pointer file, delete every other generation.
///
/// **On an object store** (spec 0088) several purgers may overlap, so every attempt builds under
/// a name no other attempt can choose, `graph.omni.g<N+1>.<attempt id>`, and writes a marker
/// object `graph.attempts/<name>` (the time, refreshed while it builds) before it builds. The
/// pointer write is the commit point and is **conditional** (`If-Match` on the ETag read when
/// the purge started, `If-None-Match: *` when there was no pointer): of any number of attempts
/// that read one pointer, one wins. The pointer also names the generation it replaced
/// (`retired <name>`), so whoever finds it can finish the winner's clean-up. The only deletes
/// of a generation are in [`TenantDir::delete_generation`], which re-reads the pointer first and
/// never deletes the name it holds; callers are: the loser (its own build), the winner (the
/// generation it replaced, and the one the previous pointer retired), and a sweep (a retired
/// generation the pointer names, or an abandoned build whose marker is older than the limit).
#[derive(Clone)]
pub(crate) enum TenantDir {
    Local(PathBuf),
    Object {
        adapter: Arc<dyn StorageAdapter>,
        /// `s3://bucket/root/<tenant>`, no trailing slash.
        prefix: String,
    },
}

/// The pointer as read: the live generation name and the version token to condition on.
pub(crate) struct Pointer {
    pub name: String,
    /// The object's ETag; `None` for a local directory and for "no pointer yet" on a store.
    pub version: Option<String>,
    /// The generation the write of this pointer replaced (store pointers only).
    pub retired: Option<String>,
}

impl Pointer {
    /// Whether `other` is not the pointer this one was read as.
    pub(crate) fn differs(&self, other: &Pointer) -> bool {
        self.name != other.name || self.version != other.version
    }
}

/// How a conditional pointer write ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Switch {
    Won,
    /// The pointer was not the one read: another purger wrote it. Nothing was written.
    Lost,
}

/// The parts of a generation name: its number and, for a name made by an attempt, the id.
fn parse_name(name: &str) -> Option<(u64, Option<&str>)> {
    if name == BASE {
        return Some((0, None));
    }
    let rest = name.strip_prefix("graph.omni.g")?;
    let (n, attempt) = match rest.split_once('.') {
        Some((n, a)) => (n, Some(a)),
        None => (rest, None),
    };
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(a) = attempt
        && (a.is_empty() || !a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return None;
    }
    Some((n.parse().ok()?, attempt))
}

/// A generation name is `graph.omni`, `graph.omni.g<N>` (every root made before spec 0088) or
/// `graph.omni.g<N>.<attempt id>`; nothing else is ever read from a pointer or deleted.
pub(crate) fn valid_name(name: &str) -> Result<(), StoreError> {
    match parse_name(name) {
        Some(_) => Ok(()),
        None => Err(StoreError::Backend(format!("bad graph pointer {name:?}"))),
    }
}

/// The generation number of a directory name (`graph.omni` is 0).
fn generation(name: &str) -> u64 {
    parse_name(name).map_or(0, |(n, _)| n)
}

fn name_of(generation: u64) -> String {
    if generation == 0 {
        BASE.to_owned()
    } else {
        format!("{BASE}.g{generation}")
    }
}

/// The name an attempt builds under when the pointer names `current`: the next generation
/// number and an id nobody else draws.
pub(crate) fn attempt_name(current: &str) -> String {
    format!(
        "{BASE}.g{}.{}",
        generation(current) + 1,
        ko_kernel::NodeId::new()
    )
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// Whether `message` is the failure of deleting the bare prefix key `uri` itself because the
/// store said the key does not exist (`NoSuchKey`): the last step of the engine's
/// `delete_prefix`, after every listed object was deleted.
fn marker_delete_missed(message: &str, uri: &str) -> bool {
    let key = uri
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'));
    match key {
        Some((_, key)) => {
            message.contains("NoSuchKey") && message.contains(&format!("for key {key}:"))
        }
        None => false,
    }
}

/// Keeps the marker of a build in progress fresh, so a long rebuild is not taken for an
/// abandoned one. Writes at most once per `every`.
pub(crate) struct Heartbeat<'a> {
    dir: &'a TenantDir,
    name: &'a str,
    every: std::time::Duration,
    last: std::sync::Mutex<std::time::Instant>,
}

impl<'a> Heartbeat<'a> {
    pub(crate) fn new(
        dir: &'a TenantDir,
        name: &'a str,
        abandoned_after: std::time::Duration,
    ) -> Self {
        Self {
            dir,
            name,
            every: abandoned_after / 4,
            last: std::sync::Mutex::new(std::time::Instant::now()),
        }
    }

    pub(crate) async fn beat(&self) -> Result<(), StoreError> {
        let due = {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.elapsed() >= self.every;
            if due {
                *last = std::time::Instant::now();
            }
            due
        };
        if due {
            self.dir.write_marker(self.name).await?;
        }
        Ok(())
    }
}

impl TenantDir {
    /// The live graph directory name, the pointer's version and the generation it retired.
    pub(crate) async fn pointer(&self) -> Result<Pointer, StoreError> {
        match self {
            Self::Local(dir) => Ok(Pointer {
                name: current_name(dir).await?,
                version: None,
                retired: None,
            }),
            Self::Object { adapter, prefix } => {
                let uri = format!("{prefix}/{POINTER}");
                // The pointer is never deleted once written, so exists-then-read cannot race.
                let found = if adapter.exists(&uri).await.map_err(be)? {
                    Some(adapter.read_text_versioned(&uri).await.map_err(be)?)
                } else {
                    None
                };
                match found {
                    None => Ok(Pointer {
                        name: BASE.to_owned(),
                        version: None,
                        retired: None,
                    }),
                    Some((text, version)) => {
                        let mut lines = text.lines();
                        let name = lines.next().unwrap_or_default().trim().to_owned();
                        valid_name(&name)?;
                        let mut retired = None;
                        for line in lines {
                            if let Some(r) = line.strip_prefix("retired ") {
                                valid_name(r.trim())?;
                                retired = Some(r.trim().to_owned());
                            }
                        }
                        Ok(Pointer {
                            name,
                            version: Some(version),
                            retired,
                        })
                    }
                }
            }
        }
    }

    /// The name an attempt builds under: on a store one that no other attempt can draw, on
    /// disk the next generation number.
    pub(crate) fn attempt_name(&self, current: &str) -> String {
        match self {
            Self::Local(_) => next_name(current),
            Self::Object { .. } => attempt_name(current),
        }
    }

    /// On an object store: checks that the server enforces the conditions the pointer write
    /// relies on, with a throwaway object next to the tenant directory: a create over an
    /// existing key must lose (`If-None-Match: *`) and an update with a stale version must
    /// lose (`If-Match`). A server that accepts either (Garage v1.0.1 does) makes the pointer
    /// swap an unprotected overwrite, so the purge is refused rather than run unguarded.
    /// `Ok(Some(_))` is that refusal (a property of the server, not a failure of the probe);
    /// an `Err` means the probe itself could not run.
    pub(crate) async fn require_conditional_writes(
        &self,
    ) -> Result<Option<PurgeBlock>, StoreError> {
        let Self::Object { adapter, prefix } = self else {
            return Ok(None);
        };
        let uri = format!("{prefix}.conditional-probe-{}", ko_kernel::NodeId::new());
        let outcome = async {
            if !adapter.write_text_if_absent(&uri, "a").await.map_err(be)? {
                return Err(StoreError::Backend(
                    "probe object already exists".to_owned(),
                ));
            }
            if adapter.write_text_if_absent(&uri, "b").await.map_err(be)? {
                return Ok(Some(PurgeBlock::StorageCannotPurgeSafely));
            }
            if adapter
                .write_text_if_match(&uri, "c", "\"not-the-current-etag\"")
                .await
                .map_err(be)?
                .is_some()
            {
                return Ok(Some(PurgeBlock::StorageCannotPurgeSafely));
            }
            Ok(None)
        }
        .await;
        // Best effort: the probe lies beside the tenant directory, not in a graph.
        let _ = adapter.delete(&uri).await;
        outcome
    }

    /// Deletes the prefix of one generation, whatever the pointer says. Private: every caller
    /// outside this block goes through [`TenantDir::delete_generation`].
    async fn remove(&self, name: &str) -> Result<(), StoreError> {
        valid_name(name)?;
        match self {
            Self::Local(dir) => remove_dir(&dir.join(name)).await,
            Self::Object { adapter, prefix } => {
                let uri = format!("{prefix}/{name}");
                match adapter.delete_prefix(&uri).await {
                    Ok(()) => Ok(()),
                    Err(e) if marker_delete_missed(&e.to_string(), &uri) => {
                        // Garage (v1.0.1) answers NoSuchKey to a delete of an absent key
                        // where AWS S3 and R2 answer 204. The engine's `delete_prefix` ends
                        // with a delete of the bare prefix key, so on Garage it fails after
                        // everything under the prefix is already gone (and always on a
                        // prefix that never existed). The failure names that very key; the
                        // prefix is then required to hold no direct file before it counts
                        // as removed. Any other failure is still an error.
                        if adapter.list_dir(&uri).await.map_err(be)?.is_empty() {
                            Ok(())
                        } else {
                            Err(be(e))
                        }
                    }
                    Err(e) => Err(be(e)),
                }
            }
        }
    }

    /// The one delete of a generation. Re-reads the pointer first and does nothing when it
    /// names `name` (`Ok(false)`); otherwise deletes the generation and its marker. The caller
    /// must know that nobody builds into `name` (its own build, a generation the pointer has
    /// moved past, or a build whose marker is old).
    pub(crate) async fn delete_generation(&self, name: &str) -> Result<bool, StoreError> {
        valid_name(name)?;
        if self.pointer().await?.name == name {
            return Ok(false);
        }
        self.remove(name).await?;
        self.drop_marker(name).await?;
        Ok(true)
    }

    fn marker_uri(&self, name: &str) -> Option<(Arc<dyn StorageAdapter>, String)> {
        match self {
            Self::Local(_) => None,
            Self::Object { adapter, prefix } => {
                Some((Arc::clone(adapter), format!("{prefix}/{ATTEMPTS}/{name}")))
            }
        }
    }

    /// Writes (or refreshes) the marker of the build `name`. Nothing on disk.
    pub(crate) async fn write_marker(&self, name: &str) -> Result<(), StoreError> {
        valid_name(name)?;
        match self.marker_uri(name) {
            Some((adapter, uri)) => adapter
                .write_text(&uri, &format!("{}\n", now_millis()))
                .await
                .map_err(be),
            None => Ok(()),
        }
    }

    /// Deletes the marker of `name` (absent is fine).
    pub(crate) async fn drop_marker(&self, name: &str) -> Result<(), StoreError> {
        match self.marker_uri(name) {
            // Garage (v1.0.1) answers NoSuchKey to a delete of an absent key where AWS S3 and
            // R2 answer 204 (and the adapter documents Ok): an absent marker is what is wanted.
            Some((adapter, uri)) => match adapter.delete(&uri).await {
                Ok(()) => Ok(()),
                Err(e) if marker_delete_missed(&e.to_string(), &uri) => Ok(()),
                Err(e) => Err(be(e)),
            },
            None => Ok(()),
        }
    }

    /// Whether the marker of `name` is older than `limit`. A vanished marker (its attempt
    /// finished) is not; one that cannot be parsed is.
    async fn marker_is_old(
        &self,
        name: &str,
        limit: std::time::Duration,
    ) -> Result<bool, StoreError> {
        let Some((adapter, uri)) = self.marker_uri(name) else {
            return Ok(false);
        };
        match adapter.read_text_if_exists(&uri).await.map_err(be)? {
            None => Ok(false),
            Some(text) => {
                let at = text.trim().parse::<u128>().unwrap_or(0);
                Ok(now_millis().saturating_sub(at) >= limit.as_millis())
            }
        }
    }

    /// Makes the new generation durable where that is our job: fsync on disk, nothing on a
    /// store (a put is acknowledged only once stored).
    pub(crate) async fn make_durable(&self, name: &str) -> Result<(), StoreError> {
        match self {
            Self::Local(dir) => sync_tree(dir.join(name)).await,
            Self::Object { .. } => Ok(()),
        }
    }

    /// The commit point: from here on `name` is the live generation. `seen` is the pointer as
    /// read when the purge started; on a store the write is conditional on it and `Lost` means
    /// nothing was written. An `Err` leaves it unknown whether the write landed.
    pub(crate) async fn switch(&self, name: &str, seen: &Pointer) -> Result<Switch, StoreError> {
        match self {
            Self::Local(dir) => switch_to(dir, name).await.map(|()| Switch::Won),
            Self::Object { adapter, prefix } => {
                let uri = format!("{prefix}/{POINTER}");
                // The second line names this attempt: the adapter reads a create back after a
                // lost answer and takes equal bytes as its own, so two writers must not write
                // equal bytes. The third names the generation this write replaces.
                let body = format!(
                    "{name}\n{}\nretired {}\n",
                    ko_kernel::NodeId::new(),
                    seen.name
                );
                let won = match &seen.version {
                    Some(version) => adapter
                        .write_text_if_match(&uri, &body, version)
                        .await
                        .map_err(be)?
                        .is_some(),
                    None => adapter
                        .write_text_if_absent(&uri, &body)
                        .await
                        .map_err(be)?,
                };
                Ok(if won { Switch::Won } else { Switch::Lost })
            }
        }
    }

    /// The winner's clean-up after its switch to `new_name` from the pointer `seen`: on disk
    /// every other generation; on a store the generation it replaced and the one the previous
    /// pointer had retired (each only if the pointer does not name it now), then its marker.
    pub(crate) async fn finish_switch(
        &self,
        new_name: &str,
        seen: &Pointer,
    ) -> Result<(), StoreError> {
        match self {
            Self::Local(dir) => sweep(dir, new_name).await,
            Self::Object { .. } => {
                self.delete_generation(&seen.name).await?;
                if let Some(r) = &seen.retired {
                    self.delete_generation(r).await?;
                }
                self.drop_marker(new_name).await
            }
        }
    }

    /// Deletes what a stopped purge left, by the rules above: on disk everything but the live
    /// generation (one process, nothing is building); on a store the generation the pointer
    /// retired, and every build whose marker is older than `abandoned_after`. A marker of the
    /// live generation is stale and goes. A build that is not old is never touched.
    pub(crate) async fn sweep(
        &self,
        abandoned_after: std::time::Duration,
    ) -> Result<(), StoreError> {
        let live = self.pointer().await?;
        match self {
            Self::Local(dir) => sweep(dir, &live.name).await,
            Self::Object { adapter, prefix } => {
                if let Some(r) = &live.retired {
                    self.delete_generation(r).await?;
                }
                let markers = adapter
                    .list_dir(&format!("{prefix}/{ATTEMPTS}"))
                    .await
                    .map_err(be)?;
                for uri in markers {
                    let name = uri.rsplit('/').next().unwrap_or_default();
                    if valid_name(name).is_err() {
                        continue;
                    }
                    if name == live.name {
                        self.drop_marker(name).await?;
                    } else if self.marker_is_old(name, abandoned_after).await? {
                        self.delete_generation(name).await?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Brings the tenant to a consistent state after a purge that stopped anywhere: the
    /// pointer decides, and see [`TenantDir::sweep`] for what is deleted.
    pub(crate) async fn recover(
        &self,
        abandoned_after: std::time::Duration,
    ) -> Result<(), StoreError> {
        self.sweep(abandoned_after).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn only_the_missing_bare_prefix_key_counts_as_removed() {
        let uri = "s3://b/graphs/t/graph.omni.g1";
        let msg = "storage delete_prefix failed for 's3://b/graphs/t/graph.omni.g1': Generic S3 \
                   error: DeleteObjects request failed for key graphs/t/graph.omni.g1: Key not \
                   found (code: NoSuchKey)";
        assert!(marker_delete_missed(msg, uri));
        // another key, another error, or a local path: still failures
        assert!(!marker_delete_missed(&msg.replace("g1:", "g1/x:"), uri));
        assert!(!marker_delete_missed(
            &msg.replace("NoSuchKey", "AccessDenied"),
            uri
        ));
        assert!(!marker_delete_missed(msg, "/tmp/graph.omni.g1"));
        // the same answer for a marker object (`TenantDir::drop_marker`)
        let marker = "s3://b/graphs/t/graph.attempts/graph.omni";
        let msg = "storage delete failed for 's3://b/graphs/t/graph.attempts/graph.omni': Generic \
                   S3 error: DeleteObjects request failed for key graphs/t/graph.attempts/graph.omni: \
                   Key not found (code: NoSuchKey)";
        assert!(marker_delete_missed(msg, marker));
    }

    use omnigraph_storage::simulated_bucket::{Provider, SimulatedBucket};

    /// A tenant prefix on a fresh simulated bucket, with the engine's own storage client.
    fn object_dir(name: &str) -> (TenantDir, Arc<dyn StorageAdapter>, impl Drop) {
        let sim = SimulatedBucket::new(Provider::S3);
        let names = sim.answer_to(&[name]).unwrap();
        let prefix = format!("s3://{name}/kb/t");
        let adapter = omnigraph::storage::storage_for_uri(&prefix).unwrap();
        (
            TenantDir::Object {
                adapter: Arc::clone(&adapter),
                prefix,
            },
            adapter,
            names,
        )
    }

    #[tokio::test]
    async fn a_lost_pointer_race_is_an_error_and_keeps_the_winners_pointer() {
        let (dir, adapter, _names) = object_dir("ko-unit-race-create");
        // Both purgers read "no pointer"; the other one writes first.
        let seen = dir.pointer().await.unwrap();
        assert!(seen.version.is_none());
        let uri = "s3://ko-unit-race-create/kb/t/graph.current";
        assert!(
            adapter
                .write_text_if_absent(uri, "graph.omni.g1\nother-purger\n")
                .await
                .unwrap()
        );
        let lost = dir.switch("graph.omni.g1.mine", &seen).await.unwrap();
        assert_eq!(lost, Switch::Lost, "the create must lose");
        assert_eq!(dir.pointer().await.unwrap().name, "graph.omni.g1");

        // Both read the pointer at g1; the other one swaps it to g2 first.
        let seen = dir.pointer().await.unwrap();
        assert!(seen.version.is_some());
        let other = adapter
            .write_text_if_match(
                uri,
                "graph.omni.g2\nother-purger\n",
                seen.version.as_ref().unwrap(),
            )
            .await
            .unwrap();
        assert!(other.is_some());
        let lost = dir.switch("graph.omni.g2.mine", &seen).await.unwrap();
        assert_eq!(lost, Switch::Lost, "the swap must lose");
        assert_eq!(dir.pointer().await.unwrap().name, "graph.omni.g2");

        // With a fresh read the swap goes through.
        let seen = dir.pointer().await.unwrap();
        assert_eq!(
            dir.switch("graph.omni.g3.mine", &seen).await.unwrap(),
            Switch::Won
        );
        let now = dir.pointer().await.unwrap();
        assert_eq!(now.name, "graph.omni.g3.mine");
        assert_eq!(now.retired.as_deref(), Some("graph.omni.g2"));
    }

    async fn put(adapter: &Arc<dyn StorageAdapter>, uri: &str) {
        assert!(adapter.write_text_if_absent(uri, "x").await.unwrap());
    }

    async fn has(adapter: &Arc<dyn StorageAdapter>, uri: &str) -> bool {
        adapter.exists(uri).await.unwrap()
    }

    #[tokio::test]
    async fn sweep_deletes_by_marker_age_and_never_by_number() {
        use std::time::Duration;
        let (dir, adapter, _names) = object_dir("ko-unit-sweep");
        let base = "s3://ko-unit-sweep/kb/t";
        // The live generation (made by an attempt), a leftover marker of it, an unmarked
        // neighbour of the live number (an old-style build: never deleted by number), and two
        // builds with markers.
        let live = "graph.omni.g2.live";
        for name in [
            live,
            "graph.omni.g3",
            "graph.omni.g3.young",
            "graph.omni.g1.gone",
        ] {
            put(&adapter, &format!("{base}/{name}/f")).await;
        }
        put(&adapter, &format!("{base}/other/f")).await;
        let seen = dir.pointer().await.unwrap();
        assert_eq!(dir.switch(live, &seen).await.unwrap(), Switch::Won);
        dir.write_marker(live).await.unwrap();
        dir.write_marker("graph.omni.g3.young").await.unwrap();
        dir.write_marker("graph.omni.g1.gone").await.unwrap();

        // Young markers: nothing but the live one's marker goes.
        dir.sweep(Duration::from_secs(3600)).await.unwrap();
        assert!(has(&adapter, &format!("{base}/{live}/f")).await);
        assert!(has(&adapter, &format!("{base}/graph.omni.g3.young/f")).await);
        assert!(has(&adapter, &format!("{base}/graph.omni.g1.gone/f")).await);
        assert!(has(&adapter, &format!("{base}/graph.omni.g3/f")).await);
        assert!(!has(&adapter, &format!("{base}/{ATTEMPTS}/{live}")).await);

        // Old markers: the builds go, the live generation, the unmarked name and `other` stay.
        dir.sweep(Duration::ZERO).await.unwrap();
        assert!(has(&adapter, &format!("{base}/{live}/f")).await);
        assert!(has(&adapter, &format!("{base}/graph.omni.g3/f")).await);
        assert!(has(&adapter, &format!("{base}/other/f")).await);
        assert!(!has(&adapter, &format!("{base}/graph.omni.g3.young/f")).await);
        assert!(!has(&adapter, &format!("{base}/graph.omni.g1.gone/f")).await);
        assert!(!has(&adapter, &format!("{base}/{ATTEMPTS}")).await);
    }

    #[tokio::test]
    async fn delete_generation_never_deletes_the_name_the_pointer_holds() {
        let (dir, adapter, _names) = object_dir("ko-unit-guard");
        let base = "s3://ko-unit-guard/kb/t";
        put(&adapter, &format!("{base}/graph.omni/f")).await;
        put(&adapter, &format!("{base}/graph.omni.g1.a/f")).await;
        let seen = dir.pointer().await.unwrap();
        assert_eq!(dir.pointer().await.unwrap().name, BASE);
        // No pointer: `graph.omni` is the live one and stays.
        assert!(!dir.delete_generation(BASE).await.unwrap());
        assert!(has(&adapter, &format!("{base}/graph.omni/f")).await);
        dir.switch("graph.omni.g1.a", &seen).await.unwrap();
        assert!(!dir.delete_generation("graph.omni.g1.a").await.unwrap());
        assert!(has(&adapter, &format!("{base}/graph.omni.g1.a/f")).await);
        assert!(dir.delete_generation(BASE).await.unwrap());
        assert!(!has(&adapter, &format!("{base}/graph.omni/f")).await);
        // Anything that is not a generation name is refused.
        assert!(dir.delete_generation("other").await.is_err());
        assert!(dir.delete_generation("graph.omni.g1/../x").await.is_err());
    }

    #[test]
    fn generation_names_round_trip() {
        assert_eq!(generation(BASE), 0);
        assert_eq!(name_of(0), BASE);
        assert_eq!(name_of(generation("graph.omni.g7")), "graph.omni.g7");
        assert_eq!(generation("graph.omni.g7.0a-9f"), 7);
        assert_eq!(next_name(&name_of(3)), name_of(4));
        for ok in [BASE, "graph.omni.g1", "graph.omni.g12.ab-12"] {
            assert!(valid_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "graph.omni.g",
            "graph.omni.gx",
            "graph.omni.g1.",
            "graph.omni.g1.a/b",
            "graph.omni.g1..",
            "graph.omni2",
            "graph.omni.g1.a.b",
            "../graph.omni",
            "",
        ] {
            assert!(valid_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn two_attempts_never_draw_one_name() {
        let a = attempt_name("graph.omni.g4.x");
        let b = attempt_name("graph.omni.g4.x");
        assert_ne!(a, b);
        assert_eq!(generation(&a), 5);
        assert!(valid_name(&a).is_ok(), "{a}");
    }
}
