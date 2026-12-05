//! Context gathering. Everything returned here was read through the audience person's own
//! view; the only system reads are existence checks whose results are never shown.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_graph::View;
use ko_kernel::{Claim, Node, NodeId, Record, TenantCtx};
use ko_store::{Commit, Ref, Store};

use crate::error::SkillError;

const MAX_CHANGES: usize = 20;
const LOG_LIMIT: usize = 1000;
const CLIP: usize = 400;

pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

/// A one-line description of a node the view returned.
pub(crate) fn describe(node: &Node) -> String {
    let text = ["statement", "name", "title", "text", "summary", "topic"]
        .iter()
        .find_map(|k| node.props.get(*k).and_then(|v| v.as_str()))
        .unwrap_or("(no text)");
    format!("[{}] {}", node.ty, clip(text, CLIP))
}

/// True when `id` exists at none of the commit's parents.
async fn is_new(
    store: &dyn Store,
    ctx: &TenantCtx,
    commit: &Commit,
    id: NodeId,
) -> Result<bool, SkillError> {
    for parent in &commit.parents {
        if store
            .get_node(ctx, &Ref::Commit(parent.clone()), id)
            .await?
            .is_some()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Readable claims added on `main` in `(since, now]`, newest first, as a context block.
pub(crate) async fn recent_changes(
    store: &dyn Store,
    sys: &TenantCtx,
    view: &View,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<String, SkillError> {
    let commits = store.log(sys, &Ref::main(), LOG_LIMIT).await?;
    let mut seen = BTreeSet::new();
    let mut statements = Vec::new();
    let mut total = 0usize;
    for commit in commits
        .iter()
        .filter(|c| c.meta.at > since && c.meta.at <= now)
    {
        for id in &commit.changed_nodes {
            // Readability first: nothing about a node the person cannot read is used.
            let Some(node) = view.node(*id).await? else {
                continue;
            };
            if node.ty.as_str() != "Claim" || !seen.insert(*id) {
                continue;
            }
            if !is_new(store, sys, commit, *id).await? {
                continue;
            }
            total += 1;
            if statements.len() < MAX_CHANGES {
                let claim: Record<Claim> = Record::from_node(&node)?;
                statements.push(clip(&claim.value.statement, CLIP));
            }
        }
    }
    let mut out = format!("New claims since {}: {total}\n", since.to_rfc3339());
    for s in statements {
        out.push_str("- ");
        out.push_str(&s);
        out.push('\n');
    }
    Ok(out)
}
