//! What changed on `main` since a commit, from the log (spec 0146, shared with spec 0194).
//!
//! Any index derived from the graph keeps itself current the same way: it remembers the commit
//! it reflects, asks what changed since, and reads only those nodes. This is that question,
//! answered without `Store::diff`. The text index (`TextIndexer`) and the file catalog of
//! `ko-files` both use it.

use std::collections::{BTreeSet, HashMap};

use ko_kernel::{CommitId, NodeId, TenantCtx};
use ko_store::{Commit, Ref, Store, StoreError};

use crate::{IndexError, RebuildReason};

/// A catch-up over more changed nodes than this is a rebuild instead.
const CATCH_UP_LIMIT: usize = 100_000;
/// The log is read in windows of this many commits, times `WINDOW_GROWTH` each time, up to `WINDOW_MAX`.
const WINDOW_START: usize = 64;
const WINDOW_GROWTH: usize = 8;
const WINDOW_MAX: usize = 32_768;

/// How the head of `main` differs from the commit an index reflects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    /// The index is at the head, or ahead of it (it is never set back).
    Current,
    /// These nodes changed (were written, or deleted) between the index's commit and `head`.
    Changed { head: CommitId, ids: Vec<NodeId> },
    /// The difference cannot be told cheaply and safely: read everything at `head` again.
    Rebuild { head: CommitId, why: RebuildReason },
}

/// What `walk` found.
enum Walk {
    /// `target` is on the first-parent chain of `top`: the nodes changed after it.
    Found(Vec<NodeId>),
    /// The whole history was read and `target` is not on the chain (or `top` is unknown).
    Missing,
    /// Too far or too many to tell.
    Beyond,
}

/// The difference between the head of `main` and `from`, the commit an index reflects (`None`:
/// it reflects nothing). Reads `Store::log` at the head in windows (64, 512, 4,096, 32,768
/// commits) and walks the first-parent chain, so the cost follows what changed, not the size of
/// the tenant. See `TextIndexer::catch_up` for why the chain and not "every newer commit".
///
/// Needs a ctx the store accepts for reading the log (the system's).
pub async fn changes_since(
    store: &dyn Store,
    ctx: &TenantCtx,
    from: Option<&CommitId>,
) -> Result<Delta, IndexError> {
    let head = store.resolve(ctx, &Ref::main()).await?;
    let Some(from) = from else {
        return Ok(Delta::Rebuild {
            head,
            why: RebuildReason::NoCommit,
        });
    };
    if *from == head {
        return Ok(Delta::Current);
    }
    let rebuild = |why| {
        Ok(Delta::Rebuild {
            head: head.clone(),
            why,
        })
    };
    match walk(store, ctx, &head, from).await? {
        Walk::Found(ids) => Ok(Delta::Changed { head, ids }),
        Walk::Beyond => rebuild(RebuildReason::OverLimit),
        Walk::Missing => {
            // The caller's head may be older than the index's commit: the index is then
            // ahead of it, which is current enough, and must not be set back.
            match walk(store, ctx, from, &head).await? {
                Walk::Found(_) => Ok(Delta::Current),
                Walk::Beyond => rebuild(RebuildReason::OverLimit),
                Walk::Missing => rebuild(RebuildReason::Purged),
            }
        }
    }
}

/// The nodes changed by the commits after `target` on the first-parent chain of `top`, or why
/// that cannot be told cheaply and safely. `top` unknown to the store is `Missing`; any other
/// failure of the log is an error.
async fn walk(
    store: &dyn Store,
    ctx: &TenantCtx,
    top: &CommitId,
    target: &CommitId,
) -> Result<Walk, IndexError> {
    let at = Ref::Commit(top.clone());
    let mut window = WINDOW_START;
    loop {
        let log = match store.log(ctx, &at, window).await {
            Ok(log) => log,
            Err(StoreError::CommitNotFound(_)) => return Ok(Walk::Missing),
            Err(e) => return Err(e.into()),
        };
        let by_id: HashMap<&CommitId, &Commit> = log.iter().map(|c| (&c.id, c)).collect();
        let mut ids: BTreeSet<NodeId> = BTreeSet::new();
        let mut cur = top;
        loop {
            if cur == target {
                return Ok(Walk::Found(ids.into_iter().collect()));
            }
            let Some(commit) = by_id.get(cur) else { break };
            ids.extend(commit.changed_nodes.iter().copied());
            if ids.len() > CATCH_UP_LIMIT {
                return Ok(Walk::Beyond);
            }
            match commit.parents.first() {
                Some(parent) => cur = parent,
                // The root: the target is not below it.
                None => return Ok(Walk::Missing),
            }
        }
        // Not found in this window. A short log is the whole history: nothing to widen to.
        if log.len() < window {
            return Ok(Walk::Missing);
        }
        if window >= WINDOW_MAX {
            return Ok(Walk::Beyond);
        }
        window = (window * WINDOW_GROWTH).min(WINDOW_MAX);
    }
}
