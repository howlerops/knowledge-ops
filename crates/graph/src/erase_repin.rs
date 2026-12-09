//! Whether an erase that lost the head race may be written again on the new head without
//! reading again (spec 0182).
//!
//! `Graph::erase_source_for` reads at a head, builds one change set and commits pinned to that
//! head. Under steady traffic the head moves in between, always. Reading again every time can
//! lose again every time, and the claims of an erased source stay active meanwhile. Most commits
//! that move the head have nothing to do with the erase. For those the change set is still the
//! right one and is written again pinned to the new head.
//!
//! The rule is based on the **read set**, and `false` (read again) is always safe.
//! [`unrelated_since`] answers `true` only when every commit after the head the erase read, up
//! to the new head,
//!
//! 1. is a single-parent commit on one chain from the new head down to the head the erase read
//!    (no merge, no gap), within [`SCANS`] and [`MAX_CHANGED`] changes;
//! 2. has `meta.derived_from` that does not contain the source being erased;
//! 3. changes no node (new, rewritten or deleted) whose id is in the read set;
//! 4. changes no edge (added, rewritten or deleted) that is in the read set or has an end in it
//!    (an edge is looked up at the commit and at its parent: whichever exist);
//! 5. changes no node of a type the erase read by LISTING it (today: `Pack`, and only when the
//!    erase deletes an entity), whether the node is new, rewritten or deleted.
//!
//! The read set: every id passed to `get_node` (found or not), every node whose edges were
//! listed (an anchor), every edge returned by a listing with BOTH its ends (read as nodes), and
//! the types listed. Anything a commit does to a node or edge the erase read is seen by 3 and 4.
//! What a NEW node or edge outside the set can do is limited to what the erase never looked at:
//! a new edge into or out of anything the erase read has an end in the set (so a late claim
//! `derived_from` the source, a claim `about` an entity about to be deleted, a new source that
//! becomes a second living source of a claim, all re-read, whether or not `meta.derived_from`
//! says so); a new node with no edge to anything read is not seen by the erase.
//!
//! Every read of the erase, line by line:
//!
//! | read | where | how it is covered |
//! |---|---|---|
//! | `store.resolve(main)` | first head, `new_head` | not a node read |
//! | `principal`: `resolve(at)` | `plan_erase` | not a node read |
//! | `principal`: person node | `Graph::principal` | by id, recorded by `record_principal_reads` |
//! | `principal`: `edges_from(person, has_role)`, then each role node | same | anchor (person) + edge ends, so the role node is read by id too |
//! | `principal`: `edges_from(person, member_of)` | same | anchor + ends |
//! | `principal`: `edges_to(x, reports_to)` for each person on the chain | same | anchors + ends |
//! | `authorize_erase` | `plan_erase` | no store read: the policy set is in memory; the inputs are the principal (above) and the source's labels (source node, below) |
//! | `get_node(source)` | `plan_erase` | by id |
//! | `edges_to(source, derived_from)` | `plan_erase` | anchor (source) + edge ends (claims) |
//! | `get_node(claim)` for each edge | `plan_erase` | by id |
//! | `edges_from(claim, derived_from)` | `has_living_source` | anchor (claim) + ends (its sources) |
//! | `get_node(other source)` | `source_alive` | by id; the source being erased is never read (answered `false`) |
//! | vault `has_key(other source)` | `source_alive` | not in the graph: asked live (see below) |
//! | `log(main, all)` | `orphaned_entities` | scan: used for the commits derived from the source (refused by 2) and for the oldest commit that changed a candidate entity (the entity is read by id, so no commit changing it passes, 3) |
//! | `edges_to(source, derived_from)` | `orphaned_entities` | anchor, as above |
//! | `edges_from(claim, about)` | `orphaned_entities` | anchor (claim) + ends (candidate entities) |
//! | `get_node(candidate)` | `orphaned_entities` | by id |
//! | `edges_to(entity, any)` and `edges_from(entity, any)` | `orphaned_entities` | anchor (entity) + ends (referencing nodes, far ends of the edges to delete) |
//! | `get_node(claim)` | `claim_is_silent` | by id |
//! | `get_node(creator.derived_from source)` | `source_alive` | by id |
//! | `nodes_by_type(Pack)` | `plan_erase`, only if an entity is deleted | by type: listed type `Pack` (5); the packs it returns are also read by id |
//! | `edges_from/edges_to(pack)` | `plan_erase`, packs about a deleted entity | anchor + ends |
//!
//! Writes: the tombstone (source node), the redacted claims, the deleted entities, packs and
//! edges, and the erasure mark. Each is a node or edge in the read set, so a commit that changed
//! one of them is a re-read; the mark's id is the source's.
//!
//! The vault is not in a commit. The erase asks it live for each other source of a claim and the
//! key of the source being erased is already gone, so a source erased meanwhile either commits
//! its own tombstone (a node in the read set: read again) or reads our shredded key and retracts
//! the shared claim itself.

use std::collections::BTreeSet;

use ko_kernel::{CommitId, Edge, EdgeId, NodeId, SourceId, TenantCtx};
use ko_store::{Commit, Ref, Store, StoreError};

/// Commits read back from the new head, a first look and a longer one. Past the second the log
/// cannot say what changed.
const SCANS: [usize; 2] = [64, 2048];
/// Most nodes and edges the commits between two heads may change for the log to be trusted.
const MAX_CHANGED: usize = 4096;

/// What one erase read (see the module doc).
#[derive(Debug, Default, Clone)]
pub(crate) struct ReadSet {
    /// Nodes read by id, and the ends of every edge returned by a listing.
    nodes: BTreeSet<NodeId>,
    /// Nodes whose edges were listed.
    anchors: BTreeSet<NodeId>,
    edges: BTreeSet<EdgeId>,
    /// Types read by listing them.
    listed_types: BTreeSet<String>,
}

impl ReadSet {
    /// A `get_node` of `id`.
    pub(crate) fn node(&mut self, id: NodeId) {
        self.nodes.insert(id);
    }

    /// An `edges_from` or `edges_to` of `id`.
    pub(crate) fn anchor(&mut self, id: NodeId) {
        self.anchors.insert(id);
    }

    /// An edge a listing returned: its id and both ends.
    pub(crate) fn edge(&mut self, edge: &Edge) {
        self.edges.insert(edge.id);
        self.nodes.insert(edge.from);
        self.nodes.insert(edge.to);
    }

    /// A `nodes_by_type` of `ty`.
    pub(crate) fn list_type(&mut self, ty: &str) {
        self.listed_types.insert(ty.to_owned());
    }

    fn touches(&self, id: NodeId) -> bool {
        self.nodes.contains(&id) || self.anchors.contains(&id)
    }
}

/// The commits after `since`, up to `head`, newest first; `None` when `since` is not found
/// within the scans, or the commits do not form one chain of single-parent commits.
async fn commits_between(
    store: &dyn Store,
    ctx: &TenantCtx,
    since: &CommitId,
    head: &CommitId,
) -> Result<Option<Vec<Commit>>, StoreError> {
    for limit in SCANS {
        let log = store
            .log(ctx, &Ref::Commit(head.clone()), limit + 1)
            .await?;
        if let Some(at) = log.iter().position(|c| &c.id == since) {
            let between = log[..at].to_vec();
            let mut expect = head;
            for commit in &between {
                if &commit.id != expect || commit.parents.len() != 1 {
                    return Ok(None);
                }
                expect = &commit.parents[0];
            }
            return Ok((expect == since).then_some(between));
        }
        if log.len() <= limit {
            break;
        }
    }
    Ok(None)
}

/// Whether every commit after `since`, up to `head`, is unrelated to what the erase of `source`
/// read (see the module doc). `false` is always safe: the caller reads again.
pub(crate) async fn unrelated_since(
    store: &dyn Store,
    ctx: &TenantCtx,
    since: &CommitId,
    head: &CommitId,
    source: SourceId,
    reads: &ReadSet,
) -> Result<bool, StoreError> {
    if since == head {
        return Ok(false);
    }
    let Some(between) = commits_between(store, ctx, since, head).await? else {
        return Ok(false);
    };
    let mut changed = 0usize;
    for commit in &between {
        changed += commit.changed_nodes.len() + commit.changed_edges.len();
        if changed > MAX_CHANGED || commit.meta.derived_from.contains(&source) {
            return Ok(false);
        }
        if !commit_is_unrelated(store, ctx, commit, reads).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn commit_is_unrelated(
    store: &dyn Store,
    ctx: &TenantCtx,
    commit: &Commit,
    reads: &ReadSet,
) -> Result<bool, StoreError> {
    let Some(parent) = commit.parents.first() else {
        return Ok(false);
    };
    let at = Ref::Commit(commit.id.clone());
    let before = Ref::Commit(parent.clone());
    for id in &commit.changed_nodes {
        if reads.touches(*id) {
            return Ok(false);
        }
        if reads.listed_types.is_empty() {
            continue;
        }
        // The type of the node, as the commit left it or, when it deleted it, as it was. A node
        // found nowhere is not understood.
        let node = match store.get_node(ctx, &at, *id).await? {
            Some(n) => n,
            None => match store.get_node(ctx, &before, *id).await? {
                Some(n) => n,
                None => return Ok(false),
            },
        };
        if reads.listed_types.contains(node.ty.as_str()) {
            return Ok(false);
        }
    }
    for id in &commit.changed_edges {
        if reads.edges.contains(id) {
            return Ok(false);
        }
        let now = store.get_edge(ctx, &at, *id).await?;
        let was = store.get_edge(ctx, &before, *id).await?;
        if now.is_none() && was.is_none() {
            return Ok(false);
        }
        for edge in now.iter().chain(was.iter()) {
            if reads.touches(edge.from) || reads.touches(edge.to) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
