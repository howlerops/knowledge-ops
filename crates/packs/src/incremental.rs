//! Making a Tenant or Type pack current from what changed, not from the whole tenant (spec 0150).
//!
//! A Tenant pack cites the best claims of the whole tenant and a Type pack those of one type, so
//! planning one used to list every Claim and every Conflict. A pack that already exists was
//! built from the claims at `built_from`; the claims that decide the new selection are
//!
//! * the ones it cited,
//! * the ones that changed since (read from the log, [`crate::delta`]), counting the claims of a
//!   changed conflict and, for a Type pack, the claims about a changed node of that type,
//! * the other claims with the same subject and predicate as a changed claim (the one-per-
//!   predicate rule can move to them).
//!
//! The selection (`build::choose`) over exactly those is the selection over the whole tenant when
//! nothing that was left out can come in: a claim left out did not change, so it was left out
//! before for one of two reasons. A claim shadowed by a stronger one of its subject and predicate
//! stays shadowed unless that one changed, and then it is among the peers read. A claim cut by
//! the cap stays cut unless a cited claim fell out or ranks lower than it did; when the pack was
//! full that is checked for every cited claim that changed, and a cited claim that is gone,
//! ineligible, moved to another subject or predicate, or sorts after where it sorted, makes the
//! read give up (`None`) and the caller list the tenant as before. A pack that was not full
//! cited every eligible claim, so the claims read are all there are.
//!
//! Every give-up path is the old read, so the pack is the one the full listing gives.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use ko_kernel::{
    Claim, ClaimStatus, Conflict, KernelType, LogOdds, Node, NodeId, Pack, PackTarget, Record,
    TenantCtx, TypeName,
};
use ko_store::{Ref, Store};

use crate::PackError;
use crate::build::{ConflictsAt, choose, claim_key, contested_in, pack_order, prop_value, rank_of};
use crate::delta::changed_since;
use crate::key::{PackConfig, PackKey};

type Selection = (Vec<Record<Claim>>, Vec<Record<Conflict>>);

/// The selection a full read would give for `key` at `at` (the commit `head`), or `None` when
/// it cannot be made exactly from `existing` and what changed since it was built.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn select_incremental(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    head: &ko_kernel::CommitId,
    key: &PackKey,
    config: &PackConfig,
    existing: &Pack,
    memo: &Mutex<ConflictsAt>,
) -> Result<Option<Selection>, PackError> {
    let wanted_type: Option<&TypeName> = match &key.target {
        PackTarget::Tenant => None,
        PackTarget::Type(t) => Some(t),
        PackTarget::Node(_) | PackTarget::Goal(_) => return Ok(None),
    };
    match store.get_node(ctx, at, key.scope.into()).await? {
        Some(n) if n.ty.as_str() == "Scope" => {}
        _ => return Err(PackError::UnknownScope(key.scope)),
    }
    let Some(changed) = changed_since(store, ctx, head, &existing.built_from).await? else {
        return Ok(None);
    };
    let since = Ref::Commit(existing.built_from.clone());
    let old_nodes = store.get_nodes(ctx, &since, &changed).await?;
    let new_nodes = store.get_nodes(ctx, at, &changed).await?;

    // What changed: claims (both versions), conflicts (the claims of both versions), and for a
    // Type pack the nodes of its type.
    let mut changed_claims: BTreeSet<NodeId> = BTreeSet::new();
    let mut old_claims: BTreeMap<NodeId, Record<Claim>> = BTreeMap::new();
    let mut typed: Vec<NodeId> = Vec::new();
    for ((id, old), new) in changed.iter().zip(&old_nodes).zip(&new_nodes) {
        for (version, node) in [(true, old), (false, new)] {
            let Some(node) = node else { continue };
            match node.ty.as_str() {
                t if t == Claim::TYPE => {
                    changed_claims.insert(*id);
                    if version {
                        old_claims.insert(*id, Record::from_node(node)?);
                    }
                }
                t if t == Conflict::TYPE => {
                    let conflict: Record<Conflict> = Record::from_node(node)?;
                    changed_claims.extend(conflict.value.claims.iter().map(|c| NodeId::from(*c)));
                }
                t if wanted_type.is_some_and(|w| w.as_str() == t) => typed.push(*id),
                _ => {}
            }
        }
    }

    // The claims that decide: cited, changed, and about a changed node of the Type.
    let mut pool: BTreeMap<NodeId, Record<Claim>> = BTreeMap::new();
    let mut ids: BTreeSet<NodeId> = existing
        .citations
        .iter()
        .map(|c| NodeId::from(*c))
        .collect();
    ids.extend(changed_claims.iter().copied());
    read_claims(
        store,
        ctx,
        at,
        &ids.into_iter().collect::<Vec<_>>(),
        &mut pool,
    )
    .await?;
    for id in typed.iter().collect::<BTreeSet<_>>() {
        for node in store
            .nodes_by_prop(
                ctx,
                at,
                &TypeName::new(Claim::TYPE),
                "subject",
                &prop_value(id)?,
            )
            .await?
        {
            if node.ty.as_str() == Claim::TYPE {
                let rec: Record<Claim> = Record::from_node(&node)?;
                pool.insert(NodeId::from(rec.value.id), rec);
            }
        }
    }
    // Claims that share a subject and predicate with a changed claim, before or after.
    let mut peers: BTreeMap<NodeId, BTreeSet<String>> = BTreeMap::new();
    for id in &changed_claims {
        for rec in old_claims.get(id).into_iter().chain(pool.get(id)) {
            let (subject, predicate) = claim_key(rec);
            peers.entry(subject).or_default().insert(predicate);
        }
    }
    for (subject, predicates) in &peers {
        for node in store
            .nodes_by_prop(
                ctx,
                at,
                &TypeName::new(Claim::TYPE),
                "subject",
                &prop_value(subject)?,
            )
            .await?
        {
            let rec: Record<Claim> = Record::from_node(&node)?;
            if predicates.contains(&claim_key(&rec).1) {
                pool.insert(NodeId::from(rec.value.id), rec);
            }
        }
    }

    // The conflicts that name a claim that can be cited, and from them what is contested.
    let live: Vec<&Record<Claim>> = pool
        .values()
        .filter(|c| {
            c.value.status == ClaimStatus::Active
                && c.scopes.contains(&key.scope)
                && c.labels.is_subset(&key.profile)
        })
        .collect();
    let mut found: BTreeMap<ko_kernel::ConflictId, Record<Conflict>> = BTreeMap::new();
    for claim in &live {
        for rec in conflicts_at_head(store, ctx, at, head, claim, memo).await? {
            found.entry(rec.value.id).or_insert(rec);
        }
    }
    let all_conflicts: Vec<Record<Conflict>> = found.into_values().collect();
    let contested = contested_in(&all_conflicts, key);
    let mut matched: Vec<Record<Claim>> = live
        .into_iter()
        .filter(|c| LogOdds::new(rank_of(c, &contested)).probability() >= config.min_probability)
        .cloned()
        .collect();
    if let Some(wanted) = wanted_type {
        let subjects: Vec<NodeId> = matched
            .iter()
            .map(|c| c.value.subject)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let nodes = store.get_nodes(ctx, at, &subjects).await?;
        let types: BTreeMap<NodeId, TypeName> = subjects
            .into_iter()
            .zip(nodes)
            .filter_map(|(id, n)| n.map(|n: Node| (id, n.ty)))
            .collect();
        matched.retain(|c| types.get(&c.value.subject) == Some(wanted));
    }

    // A full pack: a cited claim that is gone or sorts later could let a claim that was cut by
    // the cap in, and that claim is not among those read.
    if existing.citations.len() >= config.max_claims {
        let kept: BTreeMap<NodeId, &Record<Claim>> = matched
            .iter()
            .map(|c| (NodeId::from(c.value.id), c))
            .collect();
        for cited in &existing.citations {
            let id = NodeId::from(*cited);
            let Some(now) = kept.get(&id) else {
                return Ok(None);
            };
            if !changed_claims.contains(&id) {
                continue;
            }
            let Some(before) = old_claims.get(&id) else {
                return Ok(None);
            };
            if claim_key(before) != claim_key(now) {
                return Ok(None);
            }
            let was = conflicts_naming(store, ctx, &since, before).await?;
            let was_contested = contested_in(&was, key).contains(&before.value.id);
            let rank_before = {
                let set: BTreeSet<_> = was_contested
                    .then_some(before.value.id)
                    .into_iter()
                    .collect();
                rank_of(before, &set)
            };
            let rank_now = rank_of(now, &contested);
            if pack_order(now, rank_now, before, rank_before) == std::cmp::Ordering::Greater {
                return Ok(None);
            }
        }
    }
    Ok(Some((choose(matched, &contested, config), all_conflicts)))
}

/// The claims with these ids at `at`, added to `pool` (an id that is not a claim there is left
/// out).
async fn read_claims(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    ids: &[NodeId],
    pool: &mut BTreeMap<NodeId, Record<Claim>>,
) -> Result<(), PackError> {
    let nodes = store.get_nodes(ctx, at, ids).await?;
    for node in nodes.iter().flatten() {
        if node.ty.as_str() == Claim::TYPE {
            let rec: Record<Claim> = Record::from_node(node)?;
            pool.insert(NodeId::from(rec.value.id), rec);
        }
    }
    Ok(())
}

/// The conflicts at the commit `head` that name `claim`, from the memo when this builder read them
/// at that head already.
async fn conflicts_at_head(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    head: &ko_kernel::CommitId,
    claim: &Record<Claim>,
    memo: &Mutex<ConflictsAt>,
) -> Result<Vec<Record<Conflict>>, PackError> {
    let id = NodeId::from(claim.value.id);
    {
        let mut m = memo.lock().unwrap_or_else(|e| e.into_inner());
        if m.head.as_ref() != Some(head) {
            m.head = Some(head.clone());
            m.by_claim.clear();
        }
        if let Some(found) = m.by_claim.get(&id) {
            return Ok(found.clone());
        }
    }
    let found = conflicts_naming(store, ctx, at, claim).await?;
    let mut m = memo.lock().unwrap_or_else(|e| e.into_inner());
    if m.head.as_ref() == Some(head) {
        m.by_claim.insert(id, found.clone());
    }
    Ok(found)
}

/// The conflicts at `at` that name `claim`.
async fn conflicts_naming(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    claim: &Record<Claim>,
) -> Result<Vec<Record<Conflict>>, PackError> {
    let nodes = store
        .nodes_by_prop(
            ctx,
            at,
            &TypeName::new(Conflict::TYPE),
            "claims",
            &prop_value(&claim.value.id)?,
        )
        .await?;
    let mut out = Vec::with_capacity(nodes.len());
    for node in &nodes {
        out.push(Record::<Conflict>::from_node(node)?);
    }
    Ok(out)
}
