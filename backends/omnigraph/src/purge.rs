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
use ko_store::{Purge, Purged, Replacement, StoreError};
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
    let new = Graph::create(new_uri, lock).await?;
    new.create_index_branch().await?;
    let mut new_og: HashMap<CommitId, String> = HashMap::new();
    // Scratch branches (`ko/purge-N`, ignored by `our_branch`) keyed by their head.
    let mut scratch: HashMap<String, String> = HashMap::new();
    let mut made = 0usize;
    for rec in &order {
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

/// The live graph directory name of a tenant: what the pointer says, else [`BASE`].
pub(crate) async fn current_name(tenant_dir: &Path) -> Result<String, StoreError> {
    match tokio::fs::read_to_string(tenant_dir.join(POINTER)).await {
        Ok(s) => {
            let name = s.trim();
            let ok = name.starts_with(BASE) && !name.contains(['/', '\\']) && !name.contains("..");
            if ok {
                Ok(name.to_owned())
            } else {
                Err(StoreError::Backend(format!("bad graph pointer {name:?}")))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BASE.to_owned()),
        Err(e) => Err(be(e)),
    }
}

/// The directory name that follows `current` (`graph.omni` then `graph.omni.g1`, `.g2`, ...).
pub(crate) fn next_name(current: &str) -> String {
    let n = current
        .strip_prefix("graph.omni.g")
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    format!("{BASE}.g{}", n + 1)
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

/// Brings a tenant directory to a consistent state after a purge that stopped anywhere. The
/// pointer decides: its target is the graph, everything else (a half-built copy, or the old
/// graph that still holds the erased text) is deleted.
pub(crate) async fn recover(tenant_dir: &Path) -> Result<(), StoreError> {
    let keep = current_name(tenant_dir).await?;
    sweep(tenant_dir, &keep).await
}
