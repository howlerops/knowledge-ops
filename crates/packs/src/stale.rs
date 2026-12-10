//! Which packs a commit invalidates.

use std::collections::{BTreeMap, BTreeSet};

use ko_kernel::{
    Claim, ClaimObject, Conflict, GoalId, KernelError, KernelType, LabelSet, NodeId, Pack,
    PackTarget, Record, SERVES_GOAL, ScopeId, TenantCtx, TypeName,
};
use ko_store::{Commit, Ref, Store};

use crate::PackError;
use crate::build::PackBuilder;
use crate::key::PackKey;

impl PackBuilder {
    /// Keys of every pack that should be rebuilt because of `commit`: for each changed claim
    /// or conflict, the Node pack of its subject (and object node), the Type pack of the
    /// subject's type and the Tenant pack, in each of the claim's scopes, for every profile
    /// that covers the claim's labels. Goal packs that already exist are included too.
    /// Sorted, deduplicated. Both the new and the previous version of a changed item count,
    /// so deletions and label changes invalidate the packs that held the old version.
    pub async fn stale_after(
        &self,
        ctx: &TenantCtx,
        commit: &Commit,
    ) -> Result<Vec<PackKey>, PackError> {
        let store = self.graph.system_store(ctx)?;
        let store = &*store;
        let now = Ref::Commit(commit.id.clone());
        let prev = commit.parents.first().map(|p| Ref::Commit(p.clone()));
        let refs: Vec<Ref> = std::iter::once(now.clone()).chain(prev.clone()).collect();
        let profiles = self.profiles_in(store, ctx, &now).await?;
        let mut goal_packs: BTreeMap<NodeId, Option<GoalId>> = BTreeMap::new();

        // The changed nodes at the commit and at its parent, one read each (spec 0150).
        let changed: Vec<NodeId> = commit.changed_nodes.clone();
        let mut versions: Vec<Vec<Option<ko_kernel::Node>>> = Vec::new();
        for r in &refs {
            versions.push(store.get_nodes(ctx, r, &changed).await?);
        }
        // The claims of the changed conflicts, read the same way: the first ref that has one.
        let mut conflicts: Vec<Option<Record<Conflict>>> = Vec::new();
        let mut wanted: BTreeSet<NodeId> = BTreeSet::new();
        for i in 0..changed.len() {
            for per_ref in &versions {
                let conflict = match &per_ref[i] {
                    Some(node) if node.ty.as_str() == Conflict::TYPE => {
                        Some(Record::<Conflict>::from_node(node)?)
                    }
                    _ => None,
                };
                if let Some(c) = &conflict {
                    wanted.extend(c.value.claims.iter().map(|c| NodeId::from(*c)));
                }
                conflicts.push(conflict);
            }
        }
        let wanted: Vec<NodeId> = wanted.into_iter().collect();
        let mut claim_nodes: BTreeMap<NodeId, ko_kernel::Node> = BTreeMap::new();
        for r in &refs {
            for (id, node) in wanted.iter().zip(store.get_nodes(ctx, r, &wanted).await?) {
                if let Some(node) = node {
                    claim_nodes.entry(*id).or_insert(node);
                }
            }
        }

        // (claim record, extra labels that must also fit the profile)
        let mut affected: Vec<(Record<Claim>, LabelSet)> = Vec::new();
        for (i, _id) in changed.iter().enumerate() {
            for (j, per_ref) in versions.iter().enumerate() {
                let Some(node) = &per_ref[i] else { continue };
                match node.ty.as_str() {
                    t if t == Claim::TYPE => {
                        affected.push((Record::from_node(node)?, LabelSet::empty()));
                    }
                    t if t == Conflict::TYPE => {
                        let Some(conflict) = &conflicts[i * refs.len() + j] else {
                            continue;
                        };
                        for cid in &conflict.value.claims {
                            if let Some(c) = claim_nodes.get(&NodeId::from(*cid)) {
                                affected.push((Record::from_node(c)?, conflict.labels.clone()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // The type of each subject, at the commit or else at its parent, one read each.
        let subjects: Vec<NodeId> = affected
            .iter()
            .map(|(c, _)| c.value.subject)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut types: BTreeMap<NodeId, TypeName> = BTreeMap::new();
        for r in &refs {
            for (id, node) in subjects
                .iter()
                .zip(store.get_nodes(ctx, r, &subjects).await?)
            {
                if let Some(node) = node {
                    types.entry(*id).or_insert(node.ty);
                }
            }
        }
        let mut serving: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();

        let mut keys: Vec<PackKey> = Vec::new();
        for (claim, extra) in &affected {
            let labels = claim.labels.union(extra);
            let targets = self
                .targets_of(
                    store,
                    ctx,
                    &now,
                    &refs,
                    claim,
                    &types,
                    &mut serving,
                    &mut goal_packs,
                )
                .await?;
            let scopes: &BTreeSet<ScopeId> = &claim.scopes;
            for scope in scopes {
                for target in &targets {
                    for profile in profiles.iter().filter(|p| labels.is_subset(p)) {
                        keys.push(PackKey {
                            scope: *scope,
                            target: target.clone(),
                            profile: profile.clone(),
                        });
                    }
                }
            }
        }
        keys.sort_by_key(PackKey::sort_key);
        keys.dedup();
        Ok(keys)
    }

    #[allow(clippy::too_many_arguments)]
    async fn targets_of(
        &self,
        store: &dyn Store,
        ctx: &TenantCtx,
        now: &Ref,
        refs: &[Ref],
        claim: &Record<Claim>,
        types: &BTreeMap<NodeId, TypeName>,
        serving: &mut BTreeMap<NodeId, BTreeSet<NodeId>>,
        goal_packs: &mut BTreeMap<NodeId, Option<GoalId>>,
    ) -> Result<Vec<PackTarget>, PackError> {
        let subject = claim.value.subject;
        let mut targets = vec![PackTarget::Tenant, PackTarget::Node(subject)];
        if let ClaimObject::Node(o) = &claim.value.object {
            targets.push(PackTarget::Node(*o));
        }
        if let Some(ty) = types.get(&subject) {
            targets.push(PackTarget::Type(ty.clone()));
        }
        let serves = match serving.get(&subject) {
            Some(goals) => goals.clone(),
            None => {
                let mut goals: BTreeSet<NodeId> = BTreeSet::new();
                for r in refs {
                    for e in store.edges_from(ctx, r, subject, Some(SERVES_GOAL)).await? {
                        goals.insert(e.to);
                    }
                }
                serving.insert(subject, goals.clone());
                goals
            }
        };
        let mut subject_goals: BTreeSet<NodeId> = BTreeSet::new();
        subject_goals.insert(subject);
        subject_goals.extend(serves);
        // A Goal pack exists for the claim's goal nodes only if some pack (any scope or profile)
        // has `target.goal` equal to the node: one read by nested property per distinct node,
        // at `now`, remembered for the commit.
        for node in subject_goals {
            let found = match goal_packs.get(&node) {
                Some(found) => *found,
                None => {
                    let found = goal_pack_of(store, ctx, now, node).await?;
                    goal_packs.insert(node, found);
                    found
                }
            };
            if let Some(g) = found {
                targets.push(PackTarget::Goal(g));
            }
        }
        Ok(targets)
    }
}

/// The goal `node` names when some Pack at `at` has it as its Goal target.
async fn goal_pack_of(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    node: NodeId,
) -> Result<Option<GoalId>, PackError> {
    let id = serde_json::to_value(node)
        .map_err(|e| PackError::Kernel(KernelError::Decode(e.to_string())))?;
    let nodes = store
        .nodes_by_prop_path(
            ctx,
            at,
            &TypeName::new(Pack::TYPE),
            &["target", "goal"],
            &id,
        )
        .await?;
    for n in &nodes {
        let pack: Record<Pack> = Record::from_node(n)?;
        if let PackTarget::Goal(g) = pack.value.target
            && NodeId::from(g) == node
        {
            return Ok(Some(g));
        }
    }
    Ok(None)
}
