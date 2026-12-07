use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use ko_kernel::{Actor, CommitId, Node, NodeId, TenantCtx};
use ko_store::{Commit, Ref, Store};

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
    /// searched by id. If the index's commit is not on that chain, or not in the largest window,
    /// or the union is over `CATCH_UP_LIMIT`, or the log cannot be read, the index is rebuilt.
    pub async fn catch_up(&self, ctx: &TenantCtx) -> Result<CatchUp, IndexError> {
        Self::system(ctx)?;
        let head = self.store.resolve(ctx, &Ref::main()).await?;
        let Some(from) = self.index.commit(ctx.tenant()).await? else {
            return Ok(CatchUp::Rebuilt(self.rebuild(ctx).await?));
        };
        if from == head {
            return Ok(CatchUp::Current);
        }
        let Some(ids) = self.changed_since(ctx, &head, &from).await else {
            return Ok(CatchUp::Rebuilt(self.rebuild(ctx).await?));
        };
        let at = Ref::Commit(head.clone());
        self.sync(ctx, &ids, &at).await?;
        let seen = ids.len();
        self.index.set_commit(ctx.tenant(), head).await?;
        Ok(CatchUp::Applied(seen))
    }

    /// The nodes changed by the commits after `from` on the first-parent chain of `head`, or
    /// `None` when that cannot be told cheaply and safely (see `catch_up`).
    async fn changed_since(
        &self,
        ctx: &TenantCtx,
        head: &CommitId,
        from: &CommitId,
    ) -> Option<Vec<NodeId>> {
        let at = Ref::Commit(head.clone());
        let mut window = WINDOW_START;
        loop {
            let log = self.store.log(ctx, &at, window).await.ok()?;
            let by_id: HashMap<&CommitId, &Commit> = log.iter().map(|c| (&c.id, c)).collect();
            let mut ids: BTreeSet<NodeId> = BTreeSet::new();
            let mut cur = head;
            loop {
                if cur == from {
                    return Some(ids.into_iter().collect());
                }
                let Some(commit) = by_id.get(cur) else { break };
                ids.extend(commit.changed_nodes.iter().copied());
                if ids.len() > CATCH_UP_LIMIT {
                    return None;
                }
                match commit.parents.first() {
                    Some(parent) => cur = parent,
                    None => return None,
                }
            }
            // Not found in this window. A short log is the whole history: nothing to widen to.
            if log.len() < window || window >= WINDOW_MAX {
                return None;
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
        let mut remove: Vec<NodeId> = Vec::new();
        let mut upsert: Vec<TextDoc> = Vec::new();
        let mut done = 0;
        for id in ids {
            let doc = match self.store.get_node(ctx, at, *id).await? {
                Some(node) => text_doc_of(&node),
                None => None,
            };
            match doc {
                Some(d) => upsert.push(d),
                None => remove.push(*id),
            }
            if upsert.len() >= BATCH {
                done += self
                    .write(
                        ctx,
                        std::mem::take(&mut remove),
                        std::mem::take(&mut upsert),
                    )
                    .await?;
            }
        }
        done += self.write(ctx, remove, upsert).await?;
        Ok(done)
    }
}
