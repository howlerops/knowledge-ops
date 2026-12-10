use std::collections::BTreeSet;
use std::sync::Arc;

use ko_kernel::{Actor, CommitId, Node, NodeId, TenantCtx};
use ko_store::{Commit, Ref, Store};

use crate::{Delta, IndexError, TextDoc, TextIndex, changes_since, text_tokens};

const HISTORY_LIMIT: usize = 1_000_000;
const BATCH: usize = 5_000;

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
        let from = self.index.commit(ctx.tenant()).await?;
        match changes_since(&*self.store, ctx, from.as_ref()).await? {
            Delta::Current => Ok((CatchUp::Current, None)),
            Delta::Changed { head, ids } => {
                self.sync(ctx, &ids, &Ref::Commit(head.clone())).await?;
                self.index.set_commit(ctx.tenant(), head).await?;
                Ok((CatchUp::Applied(ids.len()), None))
            }
            Delta::Rebuild { why, .. } => self.rebuilt(ctx, why).await,
        }
    }

    async fn rebuilt(
        &self,
        ctx: &TenantCtx,
        why: RebuildReason,
    ) -> Result<(CatchUp, Option<RebuildReason>), IndexError> {
        Ok((CatchUp::Rebuilt(self.rebuild(ctx).await?), Some(why)))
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
