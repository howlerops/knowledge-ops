use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use ko_kernel::{Actor, CommitId, Node, NodeId, TenantCtx};
use ko_store::{Commit, Ref, Store, StoreError};

use crate::{IndexError, TextDoc, TextIndex, text_tokens};

const HISTORY_LIMIT: usize = 1_000_000;
const BATCH: usize = 5_000;
/// A catch-up over more changed nodes than this is a rebuild instead.
const CATCH_UP_LIMIT: usize = 100_000;
/// The log is read in windows of this many commits, times `WINDOW_GROWTH` each time, up to `WINDOW_MAX`.
const WINDOW_START: usize = 64;
const WINDOW_GROWTH: usize = 8;
const WINDOW_MAX: usize = 32_768;

fn collect_strings(v: &serde_json::Value, out: &mut BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => out.extend(text_tokens(s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// The text index's document for a node: every string anywhere in its props, as the
/// store's search covers it (`node_token_text` in `ko-store-pg`): the distinct lower-cased
/// words, sorted, space-separated. `None` when the node has no word at all.
pub fn text_doc_of(node: &Node) -> Option<TextDoc> {
    let mut words = BTreeSet::new();
    node.props
        .values()
        .for_each(|v| collect_strings(v, &mut words));
    if words.is_empty() {
        return None;
    }
    Some(TextDoc {
        id: node.id,
        ty: node.ty.clone(),
        text: words.into_iter().collect::<Vec<_>>().join(" "),
    })
}

/// What `TextIndexer::catch_up` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatchUp {
    /// The index already reflected the head of `main`.
    Current,
    /// The difference was applied; the number of changed nodes read.
    Applied(usize),
    /// The index was cleared and built again; the number of nodes indexed.
    Rebuilt(usize),
}

/// Why a catch-up rebuilt the index: the only three reasons there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebuildReason {
    /// The index has no recorded commit (new, cleared, or never built).
    NoCommit,
    /// The recorded commit is on no chain of the history (it was rewritten by a purge, or the
    /// index belongs to another history).
    Purged,
    /// The gap to the head is over the limits: more changed nodes than a catch-up applies, or
    /// further back than the widest log window.
    OverLimit,
}

impl RebuildReason {
    /// The word logged for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoCommit => "no_commit",
            Self::Purged => "purged",
            Self::OverLimit => "over_limit",
        }
    }
}

/// What `TextIndexer::walk` found.
enum Walk {
    /// `target` is on the first-parent chain of `top`: the nodes changed after it.
    Found(Vec<NodeId>),
    /// The whole history was read and `target` is not on the chain (or `top` is unknown).
    Missing,
    /// Too far or too many to tell.
    Beyond,
}

/// Keeps the text index in step with `main`. Runs as the system and reads through the
/// store with the tenant's context; only ids, types and words reach the index.
pub struct TextIndexer {
    store: Arc<dyn Store>,
    index: Arc<dyn TextIndex>,
}

impl TextIndexer {
    pub fn new(store: Arc<dyn Store>, index: Arc<dyn TextIndex>) -> Self {
        Self { store, index }
    }

    fn system(ctx: &TenantCtx) -> Result<(), IndexError> {
        if matches!(ctx.actor(), Actor::System) {
            Ok(())
        } else {
            Err(IndexError::NotSystem)
        }
    }

    /// Applies one commit of `main` (nodes read at that commit) and records it as the
    /// index's commit. Returns the number of nodes indexed (not counting removals).
    pub async fn apply(&self, ctx: &TenantCtx, commit: &Commit) -> Result<usize, IndexError> {
        Self::system(ctx)?;
        let n = self
            .sync(ctx, &commit.changed_nodes, &Ref::Commit(commit.id.clone()))
            .await?;
        self.index
            .set_commit(ctx.tenant(), commit.id.clone())
            .await?;
        Ok(n)
    }

    /// Clears the tenant's index and indexes every node of `main` as of its present head:
    /// every node the history ever touched is read there, so deleted ones stay out.
    /// Returns the number of nodes indexed.
    pub async fn rebuild(&self, ctx: &TenantCtx) -> Result<usize, IndexError> {
        Self::system(ctx)?;
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        let at = Ref::Commit(head.clone());
        let mut ids: BTreeSet<NodeId> = BTreeSet::new();
        for commit in self.store.log(ctx, &at, HISTORY_LIMIT).await? {
            ids.extend(commit.changed_nodes);
        }
        let ids: Vec<NodeId> = ids.into_iter().collect();
        self.index.clear(ctx.tenant()).await?;
        let n = self.sync(ctx, &ids, &at).await?;
        self.index.set_commit(ctx.tenant(), head).await?;
        Ok(n)
    }

    /// Brings the index to the head of `main` without ever asking the store for a diff: nothing
    /// if it is there; a rebuild if it has no commit; otherwise the changed nodes of the commits
    /// newer than the index's commit, read at the head. Those commits come from `Store::log` at
    /// the head, newest first, in windows of 64, 512, 4,096 and 32,768 commits until one holds
    /// the index's commit. Cost follows what changed, not the size of the tenant.
    ///
    /// Only a chain of first parents from the head to the index's commit is trusted: a commit's
    /// `changed_nodes` is relative to its first parent (a merge commit's is what the merge
    /// brought into the target), so their union along that chain is exactly the difference. A
    /// log that also lists merged-in side commits (Postgres, ordered by commit sequence) is
    /// searched by id.
    ///
    /// An index that is *ahead* of the head the caller resolved (that head is on the first-parent
    /// chain of the index's commit) is `Current` for that caller and is left as it is: the
    /// recorded commit never moves backwards. Rebuilds are only for [`RebuildReason`]s: no recorded
    /// commit, a recorded commit on no chain of this history (a purge rewrote it), or a gap over
    /// the limits. A log that cannot be read is an error, not a rebuild.
    pub async fn catch_up(&self, ctx: &TenantCtx) -> Result<CatchUp, IndexError> {
        Ok(self.catch_up_with_reason(ctx).await?.0)
    }

    /// [`TextIndexer::catch_up`], also saying why when it rebuilt.
    pub async fn catch_up_with_reason(
        &self,
        ctx: &TenantCtx,
    ) -> Result<(CatchUp, Option<RebuildReason>), IndexError> {
        Self::system(ctx)?;
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        let Some(from) = self.index.commit(ctx.tenant()).await? else {
            return self.rebuilt(ctx, RebuildReason::NoCommit).await;
        };
        if from == head {
            return Ok((CatchUp::Current, None));
        }
        let ids = match self.walk(ctx, &head, &from).await? {
            Walk::Found(ids) => ids,
            Walk::Beyond => return self.rebuilt(ctx, RebuildReason::OverLimit).await,
            Walk::Missing => {
                // The caller's head may be older than the index's commit: the index is then
                // ahead of it, which is current enough, and must not be set back.
                return match self.walk(ctx, &from, &head).await? {
                    Walk::Found(_) => Ok((CatchUp::Current, None)),
                    Walk::Beyond => self.rebuilt(ctx, RebuildReason::OverLimit).await,
                    Walk::Missing => self.rebuilt(ctx, RebuildReason::Purged).await,
                };
            }
        };
        let at = Ref::Commit(head.clone());
        self.sync(ctx, &ids, &at).await?;
        let seen = ids.len();
        self.index.set_commit(ctx.tenant(), head).await?;
        Ok((CatchUp::Applied(seen), None))
    }

    async fn rebuilt(
        &self,
        ctx: &TenantCtx,
        why: RebuildReason,
    ) -> Result<(CatchUp, Option<RebuildReason>), IndexError> {
        Ok((CatchUp::Rebuilt(self.rebuild(ctx).await?), Some(why)))
    }

    /// The nodes changed by the commits after `target` on the first-parent chain of `top`, or
    /// why that cannot be told cheaply and safely (see `catch_up`). `top` unknown to the store
    /// is `Missing`; any other failure of the log is an error.
    async fn walk(
        &self,
        ctx: &TenantCtx,
        top: &CommitId,
        target: &CommitId,
    ) -> Result<Walk, IndexError> {
        let at = Ref::Commit(top.clone());
        let mut window = WINDOW_START;
        loop {
            let log = match self.store.log(ctx, &at, window).await {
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

    /// Reads `ids` again at the head of `main` and writes their current documents (a node that
    /// is gone, or has no words, is removed), keeping the index's recorded commit. For nodes
    /// an erasure's purge removed from the index and that still exist. Does nothing for an
    /// index that has no recorded commit (it is rebuilt before its next search anyway).
    pub async fn refresh(&self, ctx: &TenantCtx, ids: &[NodeId]) -> Result<usize, IndexError> {
        Self::system(ctx)?;
        let Some(at) = self.index.commit(ctx.tenant()).await? else {
            return Ok(0);
        };
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        let n = self.sync(ctx, ids, &Ref::Commit(head)).await?;
        self.index.set_commit(ctx.tenant(), at).await?;
        Ok(n)
    }

    async fn write(
        &self,
        ctx: &TenantCtx,
        remove: Vec<NodeId>,
        upsert: Vec<TextDoc>,
    ) -> Result<usize, IndexError> {
        if !remove.is_empty() {
            self.index.remove(ctx.tenant(), &remove).await?;
        }
        let n = upsert.len();
        for chunk in upsert.chunks(BATCH) {
            self.index.upsert(ctx.tenant(), chunk.to_vec()).await?;
        }
        Ok(n)
    }

    async fn sync(&self, ctx: &TenantCtx, ids: &[NodeId], at: &Ref) -> Result<usize, IndexError> {
        let mut done = 0;
        // One `get_nodes` per chunk (spec 0148), one write per chunk.
        for chunk in ids.chunks(BATCH) {
            let mut remove: Vec<NodeId> = Vec::new();
            let mut upsert: Vec<TextDoc> = Vec::new();
            let nodes = self.store.get_nodes(ctx, at, chunk).await?;
            for (id, node) in chunk.iter().zip(nodes) {
                match node.as_ref().and_then(text_doc_of) {
                    Some(d) => upsert.push(d),
                    None => remove.push(*id),
                }
            }
            done += self.write(ctx, remove, upsert).await?;
        }
        Ok(done)
    }
}
