//! Whether an erase that lost the head race may be written again on the new head without
//! reading again (spec 0182).
//!
//! `Graph::erase_source_for` reads at a head, builds one change set and commits pinned to that
//! head. Under steady saves the head moves in between, always. Reading again every time can
//! lose again every time, and the claims of an erased source stay active meanwhile. Most of the
//! commits that move the head only **add** a new source and the claims drawn from it. For those
//! the change set is still the right one and is written again pinned to the new head.
//!
//! The rule is an allowlist, and `false` (read again) is always safe. [`unrelated_since`] answers
//! `true` only when every commit after the head the erase read, up to the new head,
//!
//! - has exactly one parent and the commits form one chain from the new head down to the head
//!   the erase read (no merge, no gap), within [`SCANS`] and [`MAX_CHANGED`] changes;
//! - is not derived from the source being erased (`CommitMeta::derived_from`), which is what
//!   `orphaned_entities` looks for in the log;
//! - changes only **new** nodes (absent at the commit's parent) of type `Source` or `Claim`,
//!   none of which the erase read by id or listed the edges of (`ReadSet`, see below);
//! - changes only **new** edges (absent at the parent) that start at a node the same commit adds
//!   and end at a node the same commit adds or at a `Scope`, again none of them at a node the
//!   erase read or listed the edges of.
//!
//! Why this covers everything the erase reads (each read below is also recorded in `ReadSet` as
//! it happens, so an id the erase looked at, even one that was missing, is never harmless):
//!
//! - the source node and every other source of a claim (`source_alive`, `has_living_source`):
//!   read by id; an existing source cannot change (only new nodes pass), a new one has a new id;
//! - `derived_from` edges into the source and from each of its claims: those lists are
//!   anchored at the source and at the claims; an edge may only start at a node the commit adds,
//!   so none starts at a claim read, and none ends at the source (not new, not a scope);
//! - the claims, their `about` edges and the entities `orphaned_entities` considers, with every
//!   edge into or out of them (`claim_is_silent`, `edges_to(entity)`): read by id or anchored,
//!   so an edge to or from an existing entity or claim never passes; a new claim cannot be
//!   about an existing entity for the same reason;
//! - the log of `main` (the creator of an entity, the commits derived from the source): a
//!   commit derived from the source is refused; the creator of an entity is found by the
//!   entity's id, which the erase read, and no commit that changes a node it read passes;
//! - the packs listed when an entity is deleted: no `Pack` node, new or old, passes (only
//!   `Source` and `Claim`); a pack's edges would have to end at a node the erase read;
//! - `authorize_erase` and the principal (the person, `has_role` and `member_of` edges, roles,
//!   `reports_to` edges into the reports chain): a role, person, team or policy node is of
//!   another type, so it cannot be new here, and a new edge may not end at an existing person,
//!   role or team (only at a node the commit adds or a `Scope`);
//! - the vault: not in a commit; the erase's decision on each other source asks the vault live
//!   and the key of the source being erased is already gone, so a source erased meanwhile either
//!   commits its own tombstone (an existing source changed: read again) or reads the shredded
//!   key and retracts the shared claim itself.

use std::collections::BTreeSet;

use ko_kernel::{Claim, CommitId, EdgeId, KernelType, NodeId, Scope, Source, SourceId, TenantCtx};
use ko_store::{Commit, Ref, Store, StoreError};

/// Commits read back from the new head, a first look and a longer one. Past the second the log
/// cannot say what changed.
const SCANS: [usize; 2] = [64, 2048];
/// Most nodes and edges the commits between two heads may change for the log to be trusted.
const MAX_CHANGED: usize = 4096;

/// What one erase read: nodes by id (found or not) and nodes whose edges it listed.
#[derive(Debug, Default, Clone)]
pub(crate) struct ReadSet {
    nodes: BTreeSet<NodeId>,
    anchors: BTreeSet<NodeId>,
}

impl ReadSet {
    /// A `get_node` of `id`.
    pub(crate) fn node(&mut self, id: NodeId) {
        self.nodes.insert(id);
    }

    /// An `edges_from` or `edges_to` of `id`.
    pub(crate) fn edges_of(&mut self, id: NodeId) {
        self.anchors.insert(id);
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
    let mut added: BTreeSet<NodeId> = BTreeSet::new();
    for id in &commit.changed_nodes {
        if reads.touches(*id) {
            return Ok(false);
        }
        // Deleted by this commit: never unrelated.
        let Some(node) = store.get_node(ctx, &at, *id).await? else {
            return Ok(false);
        };
        let ty = node.ty.as_str();
        if ty != Source::TYPE && ty != Claim::TYPE {
            return Ok(false);
        }
        // A node that was already there changed.
        if store.get_node(ctx, &before, *id).await?.is_some() {
            return Ok(false);
        }
        added.insert(*id);
    }
    for id in &commit.changed_edges {
        if !edge_is_unrelated(store, ctx, &at, &before, *id, &added, reads).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn edge_is_unrelated(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    before: &Ref,
    id: EdgeId,
    added: &BTreeSet<NodeId>,
    reads: &ReadSet,
) -> Result<bool, StoreError> {
    let Some(edge) = store.get_edge(ctx, at, id).await? else {
        return Ok(false);
    };
    if store.get_edge(ctx, before, id).await?.is_some()
        || !added.contains(&edge.from)
        || reads.touches(edge.from)
        || reads.touches(edge.to)
    {
        return Ok(false);
    }
    if added.contains(&edge.to) {
        return Ok(true);
    }
    Ok(store
        .get_node(ctx, at, edge.to)
        .await?
        .is_some_and(|to| to.ty.as_str() == Scope::TYPE))
}
