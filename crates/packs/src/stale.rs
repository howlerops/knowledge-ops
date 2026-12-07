//! Which packs a commit invalidates.

use std::collections::{BTreeMap, BTreeSet};

use ko_kernel::{
    Claim, ClaimObject, Conflict, GoalId, KernelError, KernelType, LabelSet, NodeId, Pack,
    PackTarget, Record, SERVES_GOAL, ScopeId, TenantCtx, TypeName,
};
use ko_store::{Commit, Ref, Store, get_record};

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

        // (claim record, extra labels that must also fit the profile)
        let mut affected: Vec<(Record<Claim>, LabelSet)> = Vec::new();
        for id in &commit.changed_nodes {
            for r in &refs {
                let Some(node) = store.get_node(ctx, r, *id).await? else {
                    continue;
                };
                match node.ty.as_str() {
                    t if t == Claim::TYPE => {
                        affected.push((Record::from_node(&node)?, LabelSet::empty()));
                    }
                    t if t == Conflict::TYPE => {
                        let conflict: Record<Conflict> = Record::from_node(&node)?;
                        for cid in &conflict.value.claims {
                            for r2 in &refs {
                                if let Some(c) =
                                    get_record::<Claim>(store, ctx, r2, (*cid).into()).await?
                                {
                                    affected.push((c, conflict.labels.clone()));
                                    break;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut keys: Vec<PackKey> = Vec::new();
        for (claim, extra) in &affected {
            let labels = claim.labels.union(extra);
            let targets = self
                .targets_of(store, ctx, &now, &refs, claim, &mut goal_packs)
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

    async fn targets_of(
        &self,
        store: &dyn Store,
        ctx: &TenantCtx,
        now: &Ref,
        refs: &[Ref],
        claim: &Record<Claim>,
        goal_packs: &mut BTreeMap<NodeId, Option<GoalId>>,
    ) -> Result<Vec<PackTarget>, PackError> {
        let subject = claim.value.subject;
        let mut targets = vec![PackTarget::Tenant, PackTarget::Node(subject)];
        if let ClaimObject::Node(o) = &claim.value.object {
            targets.push(PackTarget::Node(*o));
        }
        for r in refs {
            if let Some(node) = store.get_node(ctx, r, subject).await? {
                targets.push(PackTarget::Type(node.ty.clone()));
                break;
            }
        }
        let mut subject_goals: BTreeSet<NodeId> = BTreeSet::new();
        subject_goals.insert(subject);
        for r in refs {
            for e in store.edges_from(ctx, r, subject, Some(SERVES_GOAL)).await? {
                subject_goals.insert(e.to);
            }
        }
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
