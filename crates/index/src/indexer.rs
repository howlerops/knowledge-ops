use std::collections::BTreeSet;
use std::sync::Arc;

use ko_kernel::{Actor, Claim, ClaimStatus, KERNEL_TYPES, Node, NodeId, Record, TenantCtx};
use ko_models::Embedder;
use ko_store::{Commit, Ref, Store};

use crate::{EmbeddingIndex, IndexError};

/// Node types that hold conversations, memories and bookkeeping rather than company
/// knowledge. Never indexed (kernel types other than `Claim` are never indexed either).
const NOT_KNOWLEDGE: &[&str] = &[
    "Thread",
    "ThreadSummary",
    "CarriedSummary",
    "Turn",
    "Memory",
    "CaptureProposal",
    "Feedback",
    "ChatSettings",
    "TopicStats",
    "SkillRun",
];

const EMBED_BATCH: usize = 64;
const MAX_PROP_CHARS: usize = 80;
const MAX_PROPS: usize = 6;
const HISTORY_LIMIT: usize = 1_000_000;

/// What to embed for a node, or `None` if it is never indexed.
fn text_of(node: &Node) -> Result<Option<String>, IndexError> {
    let ty = node.ty.as_str();
    if ty == "Claim" {
        let claim = Record::<Claim>::from_node(node)?.value;
        return Ok(
            (claim.status == ClaimStatus::Active && !claim.statement.trim().is_empty())
                .then_some(claim.statement),
        );
    }
    if KERNEL_TYPES.contains(&ty) || NOT_KNOWLEDGE.contains(&ty) {
        return Ok(None);
    }
    // A domain entity: its name, then a few short string properties in key order.
    let mut parts: Vec<&str> = Vec::new();
    if let Some(name) = node.props.get("name").and_then(|v| v.as_str()) {
        parts.push(name);
    }
    for (k, v) in &node.props {
        if k == "name" || parts.len() > MAX_PROPS {
            continue;
        }
        if let Some(s) = v.as_str()
            && !s.trim().is_empty()
            && s.chars().count() <= MAX_PROP_CHARS
        {
            parts.push(s);
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some(parts.join(" ")))
}

/// Keeps the index in step with the graph: embeds new or changed Claims (their statement)
/// and domain entities (name plus short props), and removes deleted, non-Active or no
/// longer indexable nodes. Runs as the system; only ids and vectors reach the index.
pub struct Indexer {
    store: Arc<dyn Store>,
    embedder: Arc<dyn Embedder>,
    index: Arc<dyn EmbeddingIndex>,
}

impl Indexer {
    pub fn new(
        store: Arc<dyn Store>,
        embedder: Arc<dyn Embedder>,
        index: Arc<dyn EmbeddingIndex>,
    ) -> Self {
        Self {
            store,
            embedder,
            index,
        }
    }

    /// Applies one commit (read at that commit, so pass commits of the branch you index,
    /// normally `main`). Returns the number of nodes embedded.
    pub async fn apply(&self, ctx: &TenantCtx, commit: &Commit) -> Result<usize, IndexError> {
        self.sync(ctx, &commit.changed_nodes, &Ref::Commit(commit.id.clone()))
            .await
    }

    /// Re-embeds everything on `main`: every node touched anywhere in its history is
    /// re-read, so deleted ones are removed. Returns the number of nodes embedded.
    pub async fn rebuild(&self, ctx: &TenantCtx) -> Result<usize, IndexError> {
        if !matches!(ctx.actor(), Actor::System) {
            return Err(IndexError::NotSystem);
        }
        let main = Ref::main();
        let mut ids: BTreeSet<NodeId> = BTreeSet::new();
        for commit in self.store.log(ctx, &main, HISTORY_LIMIT).await? {
            ids.extend(commit.changed_nodes);
        }
        let ids: Vec<NodeId> = ids.into_iter().collect();
        self.sync(ctx, &ids, &main).await
    }

    /// Removes the given nodes from the index whatever the graph says about them (system
    /// ctx). Used after an erasure's purge (ADR 0014): the vectors of redacted claims and
    /// removed entities are derived from erased text and must go. Unknown ids are ignored;
    /// idempotent. Returns the number of ids asked for.
    pub async fn forget(&self, ctx: &TenantCtx, ids: &[NodeId]) -> Result<usize, IndexError> {
        if !matches!(ctx.actor(), Actor::System) {
            return Err(IndexError::NotSystem);
        }
        if !ids.is_empty() {
            self.index.remove(ctx.tenant(), ids).await?;
        }
        Ok(ids.len())
    }

    async fn sync(&self, ctx: &TenantCtx, ids: &[NodeId], at: &Ref) -> Result<usize, IndexError> {
        if !matches!(ctx.actor(), Actor::System) {
            return Err(IndexError::NotSystem);
        }
        let mut remove: Vec<NodeId> = Vec::new();
        let mut upsert: Vec<(NodeId, String)> = Vec::new();
        for id in ids {
            let text = match self.store.get_node(ctx, at, *id).await? {
                Some(node) => text_of(&node)?,
                None => None,
            };
            match text {
                Some(t) => upsert.push((*id, t)),
                None => remove.push(*id),
            }
        }
        if !remove.is_empty() {
            self.index.remove(ctx.tenant(), &remove).await?;
        }
        let mut done = 0;
        for chunk in upsert.chunks(EMBED_BATCH) {
            let texts: Vec<String> = chunk.iter().map(|(_, t)| t.clone()).collect();
            let vectors = self.embedder.embed(&texts).await?;
            if vectors.len() != chunk.len() {
                return Err(IndexError::EmbeddingCount {
                    expected: chunk.len(),
                    got: vectors.len(),
                });
            }
            let items: Vec<(NodeId, Vec<f32>)> =
                chunk.iter().map(|(id, _)| *id).zip(vectors).collect();
            done += items.len();
            self.index.upsert(ctx.tenant(), items).await?;
        }
        Ok(done)
    }
}
