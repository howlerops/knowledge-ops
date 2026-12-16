//! Whether a commit that lost the head race may be written again on the new head (spec 0172).
//!
//! A job that plans against a head, calls a model and only then commits (extraction, conflict
//! detection) loses the race whenever a writer commits meanwhile. Planning again costs the
//! model calls again; with saves arriving all the time it never finishes. Most writers that
//! move the head, though, only **add** things the job's result does not depend on (the API's
//! save of a capture adds a Source and marks a proposal saved). [`only_adds_unread`] reads the
//! commits between the head the job planned at and the new head and answers `true` only when
//! every one of them is of that kind. Then the job writes the same result pinned to the new
//! head; in every other case, and whenever the log cannot say, it answers `false` and the job
//! is planned again from the new head (the caller's existing path).
//!
//! The rule is an allowlist, not a list of what a job reads: a commit is harmless only when
//! each node it changes is
//!
//! - a `Source` that did not exist at the commit's parent (a pure addition; the sources a job
//!   reads exist before it starts, and it never lists the type), or
//! - a node of a type in [`UNREAD_TYPES`], which no job of ingest, conflict detection or belief
//!   scoring reads, or
//! - a `Pack` (spec 0180: a pack refresh runs beside the lane, so its commits land while a lane
//!   job is between its plan and its commit), written, rewritten or **deleted** (an empty pack
//!   is removed); see [`PACK_TYPE`] for why no job of those three reads one, or
//! - a `Scope` of kind `People` that did not exist at the commit's parent and that none of the
//!   `watched` nodes is in (a chat thread's own scope, spec 0176; see
//!   [`new_scope_is_unread`] for why nothing a job reads can change).
//!
//! and each edge it changes starts at one of those nodes and ends at one of them or at a
//! `Scope`. A deletion, a changed existing `Source` (an erasure, a marker), a claim, an
//! entity, a conflict, a question, an ontology node, a person, a role, a changed existing
//! scope, a new scope of another kind or one a watched node is in, a merge commit and
//! anything the list does not name make the answer `false`.

use std::collections::BTreeSet;

use ko_kernel::{
    CommitId, KernelType, Node, NodeId, Pack, Record, Scope, ScopeKind, Source, TenantCtx, TypeName,
};
use ko_store::{Commit, Ref, Store, StoreError};

/// The node type of an ontology type definition (`ko_ontology::ONTOLOGY_TYPE`).
const ONTOLOGY_TYPE: &str = "OntologyType";

/// The node type of a pack (`ko_kernel::Pack`), the only node type a pack refresh commits: the
/// builder (`ko-packs`) only puts and deletes `Pack` nodes and writes no edge at all.
///
/// Why no job whose plan is re-pinned reads one (spec 0180; read in the code, not assumed):
///
/// - **Extraction** (`ko-interview` ingest): reads sources, the ontology (`OntologyType` and
///   `OntologyRelation` nodes), entities by listing the types the ontology defines and `Topic`
///   (`TypeListings`, `resolve_entity`: guarded below for an ontology type named `Pack`),
///   `Person`, and claims by `nodes_by_prop(Claim, "subject", ..)` or by the typed `about` and
///   `derived_from` edges. No listing without a type, no untyped search.
/// - **Conflict detection** (`ko-conflict` detect): `Claim`, `Conflict` and `Question` nodes by
///   type or by property of a named type (`Pack.citations` and `Pack.open_conflicts` are on a
///   `Pack`, which a typed read never returns), text and embedding search filtered to `Claim`,
///   typed edges. The untyped edge reads (`linked_nodes`, `edge_exists_any`) list the edges of a
///   claim's subject; a `Pack` has none, and this rule lets no edge from or to one through
///   except between packs and scopes, so they cannot see one.
/// - **Belief scoring** (`ko-belief`): claims, `Conflict`s by property, and the typed
///   `derived_from`, `supports` and `contradicts` edges. It also never relies on this rule: a
///   lost race is scored again on the new head.
///
/// What does read a `Pack` is the pack step itself (`PackBuilder`, at delay 0 inside a save's
/// job after the commits, and in the refresh job): it plans and commits pinned to a head of its
/// own and does not use this rule. The conflict engine's kept memory (`carry`) sees a changed
/// `Pack` node only as a node without claims. The embedding index does not hold packs
/// (`ko-index`: kernel types are not indexed).
pub const PACK_TYPE: &str = <Pack as KernelType>::TYPE;

/// Most times one commit is written again on a new head because the head moved. A re-pin costs
/// a log read, a few reads of the changed nodes and a commit, no model call, so the bound is
/// far above the number of planning passes a job may make; past it the head-moved error is
/// returned and the existing path (the worker runs the job again) applies.
pub const MAX_REPINS: usize = 32;

/// Node types nobody on the ingest path reads: the capture proposal an API save marks as saved
/// and the chat thread, turns, running thread summary and topic counters a chat exchange writes
/// (`ko-chat`; a higher layer, so by name). A commit that changes them, and only them, new
/// Sources and (see [`new_scope_is_unread`]) new chat-thread scopes, is harmless to a job.
///
/// `ThreadSummary` and `TopicStats` (spec 0176): no ingest, detection or belief read lists
/// either type or reaches it by property (every `nodes_by_prop` there names `Claim` or
/// `Conflict`; `TopicStats` has a `subject` property, which only a read of that type could
/// match); the text search detection uses is asked for `Claim` nodes only (the index filters by
/// type before it ranks, and the store's search likewise); the embedding index never holds
/// either (`ko-index` `NOT_KNOWLEDGE`); entities are listed only for types the ontology defines
/// (guarded below) and `Topic`/`Person`.
pub const UNREAD_TYPES: &[&str] = &[
    // The record of the tenant's re-check pass (spec 0199, `crate::recheck::PASS_TYPE`): written
    // by its own job after each batch; no ingest, detection or belief read lists or reaches it.
    crate::recheck::PASS_TYPE,
    "CaptureProposal",
    "Thread",
    "Turn",
    "ThreadSummary",
    "CarriedSummary",
    "TopicStats",
];

/// Commits read back from the new head, a first look and a longer one. Past the second the log
/// cannot say what changed.
const SCANS: [usize; 2] = [64, 2048];
/// Most nodes and edges the commits between two heads may change for the log to be trusted.
const MAX_CHANGED: usize = 4096;

/// The commits after `since`, up to `head`, newest first; `None` when `since` is not found
/// within the scans (a merge, or a gap longer than the scan).
pub async fn commits_between(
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
            return Ok(Some(log[..at].to_vec()));
        }
        if log.len() <= limit {
            break;
        }
    }
    Ok(None)
}

/// Whether every commit after `since`, up to `head`, only adds things that no job on the
/// ingest path reads (see the module doc). `watched` are nodes that must not change at all (the
/// sources of the job): a commit that changes one is never harmless, whatever its type.
///
/// `false` is always safe: the caller plans again.
pub async fn only_adds_unread(
    store: &dyn Store,
    ctx: &TenantCtx,
    since: &CommitId,
    head: &CommitId,
    watched: &BTreeSet<NodeId>,
) -> Result<bool, StoreError> {
    // The head did not move, though a commit says it did: the store and the caller disagree
    // about the head, so there is nothing to write again onto. The caller's error stands.
    if since == head {
        return Ok(false);
    }
    let Some(between) = commits_between(store, ctx, since, head).await? else {
        return Ok(false);
    };
    // The names of `UNREAD_TYPES` belong to `ko-chat`, not to the kernel, so a tenant's
    // ontology may define a domain type of the same name: such a node is read (entities are
    // listed by type) and its change is never harmless.
    let mut defined: BTreeSet<String> = BTreeSet::new();
    for node in store
        .nodes_by_type(
            ctx,
            &Ref::Commit(head.clone()),
            &TypeName::new(ONTOLOGY_TYPE),
        )
        .await?
    {
        if let Some(name) = node.props.get("name").and_then(|n| n.as_str()) {
            defined.insert(name.to_owned());
        }
    }
    let mut changed = 0usize;
    for commit in &between {
        changed += commit.changed_nodes.len() + commit.changed_edges.len();
        if commit.parents.len() != 1 || changed > MAX_CHANGED {
            return Ok(false);
        }
        if !commit_adds_only_unread(store, ctx, commit, watched, &defined).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn commit_adds_only_unread(
    store: &dyn Store,
    ctx: &TenantCtx,
    commit: &Commit,
    watched: &BTreeSet<NodeId>,
    defined: &BTreeSet<String>,
) -> Result<bool, StoreError> {
    let Some(parent) = commit.parents.first() else {
        return Ok(false);
    };
    let at = Ref::Commit(commit.id.clone());
    let before = Ref::Commit(parent.clone());
    let mut added: BTreeSet<NodeId> = BTreeSet::new();
    for id in &commit.changed_nodes {
        if watched.contains(id) {
            return Ok(false);
        }
        let Some(node) = store.get_node(ctx, &at, *id).await? else {
            // Deleted by this commit: never harmless, except a pack (an empty pack is removed).
            if !defined.contains(PACK_TYPE)
                && store
                    .get_node(ctx, &before, *id)
                    .await?
                    .is_some_and(|old| old.ty.as_str() == PACK_TYPE)
            {
                continue;
            }
            return Ok(false);
        };
        let ty = node.ty.as_str();
        if ty == Source::TYPE {
            // A source that was already there changed (erased, relabelled, marked).
            if store.get_node(ctx, &before, *id).await?.is_some() {
                return Ok(false);
            }
        } else if ty == Scope::TYPE {
            // A chat thread's own scope (spec 0176); a changed existing scope is not harmless.
            if defined.contains(ty)
                || !new_scope_is_unread(store, ctx, commit, parent, &node, watched).await?
            {
                return Ok(false);
            }
        } else if ty == PACK_TYPE {
            // Written or rewritten; a tenant type of the same name is read (see `PACK_TYPE`).
            if defined.contains(ty) {
                return Ok(false);
            }
        } else if !UNREAD_TYPES.contains(&ty) || defined.contains(ty) {
            return Ok(false);
        }
        added.insert(*id);
    }
    for id in &commit.changed_edges {
        let Some(edge) = store.get_edge(ctx, &at, *id).await? else {
            return Ok(false);
        };
        if !added.contains(&edge.from) {
            return Ok(false);
        }
        if !added.contains(&edge.to) {
            let Some(to) = store.get_node(ctx, &at, edge.to).await? else {
                return Ok(false);
            };
            if to.ty.as_str() != Scope::TYPE {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Whether the `Scope` node `node`, changed by `commit` (whose parent is `parent`), is a new
/// scope that cannot change any result of a job whose sources or claims are `watched` (spec
/// 0176). All must hold, else `false`:
///
/// - it did not exist at the parent (a changed scope can change who may read what, or which
///   kind a scope id means);
/// - it is of kind `People` (a chat thread's scope; a new `Tenant`, `Team` or private scope
///   could be found by kind, `View::scope_for` and `Tx::ensure_scope`, in place of the
///   existing one);
/// - no watched node is in it, and every watched node can be read at the commit.
///
/// Why nothing else a job reads can be in it: a node that existed at the parent cannot name a
/// scope created after it (scope ids are drawn fresh and a claim naming an unknown scope is an
/// error, `UnknownScope`); a node written after it, up to the head, is checked by this same
/// rule (only unread types and new Sources). What reads the scope table: `Graph::view` and
/// `Tx` list every `Scope` node, but only to look scopes up by id (authorization,
/// `UnknownScope`, `scope_kind`) or by kind (`scope_for`, `ensure_scope`; ingest, detection and
/// belief scoring call neither, and the only caller on a job's path, a connector sync, asks for
/// `Tenant`). Extraction reads the kinds of the scopes of its sources and entities by id.
async fn new_scope_is_unread(
    store: &dyn Store,
    ctx: &TenantCtx,
    commit: &Commit,
    parent: &CommitId,
    node: &Node,
    watched: &BTreeSet<NodeId>,
) -> Result<bool, StoreError> {
    if store
        .get_node(ctx, &Ref::Commit(parent.clone()), node.id)
        .await?
        .is_some()
    {
        return Ok(false);
    }
    let Ok(record) = Record::<Scope>::from_node(node) else {
        return Ok(false);
    };
    if NodeId::from(record.value.id) != node.id
        || !matches!(record.value.kind, ScopeKind::People(_))
    {
        return Ok(false);
    }
    let at = Ref::Commit(commit.id.clone());
    for id in watched {
        let Some(read) = store.get_node(ctx, &at, *id).await? else {
            return Ok(false);
        };
        if read.scopes.contains(&record.value.id) {
            return Ok(false);
        }
    }
    Ok(true)
}
