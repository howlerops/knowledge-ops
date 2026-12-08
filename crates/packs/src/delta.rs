//! What changed between two commits of one branch, read from the log, not from a diff.
//!
//! A pack built at `built_from` is made current by reading what changed since, not by reading the
//! tenant again. The log of `main` is walked back from the head to `built_from`; every commit on
//! the way names the nodes it changed. The walk gives up (`None`) whenever it cannot be sure it
//! saw everything: `since` is not among the last [`MAX_COMMITS`] first parents, a commit on the
//! way is a merge, or more than [`MAX_NODES`] nodes changed. The caller then reads as it did
//! before.

use std::collections::BTreeSet;

use ko_kernel::{CommitId, NodeId, TenantCtx};
use ko_store::{Ref, Store};

use crate::PackError;

/// Commits walked back from the head at most.
pub(crate) const MAX_COMMITS: usize = 64;
/// Changed nodes read at most.
pub(crate) const MAX_NODES: usize = 256;

/// The nodes changed by the commits after `since` up to and including `head`, sorted, or `None`
/// when that cannot be said exactly (see the module note). `since == head` is an empty change.
pub(crate) async fn changed_since(
    store: &dyn Store,
    ctx: &TenantCtx,
    head: &CommitId,
    since: &CommitId,
) -> Result<Option<Vec<NodeId>>, PackError> {
    let log = store
        .log(ctx, &Ref::Commit(head.clone()), MAX_COMMITS + 1)
        .await?;
    let mut changed: BTreeSet<NodeId> = BTreeSet::new();
    for commit in &log {
        if &commit.id == since {
            return Ok((changed.len() <= MAX_NODES).then(|| changed.into_iter().collect()));
        }
        if commit.parents.len() != 1 {
            return Ok(None);
        }
        changed.extend(commit.changed_nodes.iter().copied());
        if changed.len() > MAX_NODES {
            return Ok(None);
        }
    }
    Ok(None)
}
