//! Spec 0094: the in-memory store does not copy the graph on every commit.
//!
//! * `twenty_thousand_nodes_in_two_thousand_commits`: the workload that never finished
//!   against the old store (it deep-copied and kept the whole snapshot per commit) runs
//!   through `MemoryStore` and stays readable at old commits. There is no wall-time
//!   assertion; the test budget is the test runner's own.
//! * `per_commit_cost_is_flat`: counts, deterministically, how many entries each commit
//!   shares with its parent and how many it had to copy, at commit 100 and at commit 2,000.
//!   It drives `state.rs` (the persistent structure `MemoryStore` stores per commit),
//!   included by path because it is private to the crate.

#![allow(clippy::unwrap_used)]

#[path = "../src/memory/state.rs"]
mod state;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region, TenantCtx,
    TenantId, TypeName,
};
use ko_store::{ChangeSet, MemoryStore, Ref, Store};
use serde_json::json;
use uuid::Uuid;

const COMMITS: u128 = 2_000;
const NODES_PER_COMMIT: u128 = 10;

fn nid(i: u128) -> NodeId {
    NodeId::from_uuid(Uuid::from_u128(i + 1))
}

fn eid(i: u128) -> EdgeId {
    EdgeId::from_uuid(Uuid::from_u128(1 << 64 | i))
}

fn node(i: u128) -> Node {
    // Three tokens per node from fixed vocabularies, so every commit indexes the same amount.
    let text = format!("w{} v{} common", (i * 7) % 97, (i * 13) % 89);
    Node {
        id: nid(i),
        ty: TypeName::new(if i.is_multiple_of(2) {
            "Fact"
        } else {
            "Person"
        }),
        props: [("text".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

/// The edge that joins node `i` to the one before it in the same commit.
fn edge(i: u128) -> Edge {
    let mut e = Edge::new("next", nid(i), nid(i - 1));
    e.id = eid(i);
    e
}

fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap(),
    }
}

/// Commit `c` (1-based) writes nodes `[c*10, c*10+10)` and the edges between neighbours.
fn changes(c: u128) -> ChangeSet {
    let mut cs = ChangeSet::new();
    let first = c * NODES_PER_COMMIT;
    for i in first..first + NODES_PER_COMMIT {
        cs.put_node(node(i));
    }
    for i in first + 1..first + NODES_PER_COMMIT {
        cs.put_edge(edge(i));
    }
    cs
}

#[tokio::test]
async fn twenty_thousand_nodes_in_two_thousand_commits() {
    let store = MemoryStore::new();
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    let main = BranchName::main();
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let mut at_100 = None;
    for c in 1..=COMMITS {
        let commit = store
            .commit(&ctx, &main, None, changes(c), meta(c as i64))
            .await
            .unwrap();
        if c == 100 {
            at_100 = Some(commit.id);
        }
    }
    let head = Ref::Branch(main);
    let at_100 = Ref::Commit(at_100.unwrap());

    // Everything is there at the head and nothing later is there at commit 100.
    let facts = store
        .nodes_by_type(&ctx, &head, &TypeName::new("Fact"))
        .await
        .unwrap();
    assert_eq!(facts.len() as u128, COMMITS * NODES_PER_COMMIT / 2);
    let last = store
        .get_node(&ctx, &head, nid((COMMITS + 1) * NODES_PER_COMMIT - 1))
        .await
        .unwrap();
    assert!(last.is_some());
    let old = store
        .nodes_by_type(&ctx, &at_100, &TypeName::new("Fact"))
        .await
        .unwrap();
    assert_eq!(old.len() as u128, 100 * NODES_PER_COMMIT / 2);
    assert!(
        store
            .get_node(&ctx, &at_100, nid(101 * NODES_PER_COMMIT))
            .await
            .unwrap()
            .is_none()
    );

    // Search is served from the index and agrees with a direct count.
    let hits = store
        .search_text(&ctx, &head, "common", None, usize::MAX)
        .await
        .unwrap();
    assert_eq!(hits.len() as u128, COMMITS * NODES_PER_COMMIT);
    let hits_100 = store
        .search_text(&ctx, &at_100, "common", None, usize::MAX)
        .await
        .unwrap();
    assert_eq!(hits_100.len() as u128, 100 * NODES_PER_COMMIT);
    let some = store
        .search_text(&ctx, &head, "w5 v13", None, 3)
        .await
        .unwrap();
    assert_eq!(some.len(), 3);
    assert!(some.iter().all(|h| h.score > 0.0 && h.score <= 1.0));

    // Edges.
    let from = store
        .edges_from(&ctx, &head, nid(COMMITS * NODES_PER_COMMIT + 5), None)
        .await
        .unwrap();
    assert_eq!(from.len(), 1);
}

#[test]
fn per_commit_cost_is_flat() {
    let mut s = state::State::default();
    let mut prev = s.clone();
    let mut at = Vec::new();
    for c in 1..=COMMITS {
        let first = c * NODES_PER_COMMIT;
        for i in first..first + NODES_PER_COMMIT {
            s.put_node(node(i));
        }
        for i in first + 1..first + NODES_PER_COMMIT {
            s.put_edge(edge(i));
        }
        if c == 100 || c == COMMITS {
            at.push((c, s.sharing_with(&prev), s.node_count() + s.edge_count()));
        }
        prev = s.clone();
    }
    let (_, early, early_size) = at[0];
    let (_, late, late_size) = at[1];
    let written = (NODES_PER_COMMIT + NODES_PER_COMMIT - 1) as usize;

    // Exactly what the commit wrote is new; everything else is the very same allocation.
    assert_eq!(early.copied_items, written);
    assert_eq!(late.copied_items, written);
    assert_eq!(early.shared_items, early_size - written);
    assert_eq!(late.shared_items, late_size - written);
    // The graph is 20x larger at commit 2,000; what a commit copies has not grown.
    assert!(late_size >= 19 * early_size);
    // The index: a commit rebuilds the postings of the tokens it wrote (at most 3 per node,
    // from fixed vocabularies), and shares all the rest, however large the index is.
    let bound = 3 * NODES_PER_COMMIT as usize;
    assert!(early.copied_postings <= bound, "{early:?}");
    assert!(late.copied_postings <= bound, "{late:?}");
    assert!(late.shared_postings >= early.shared_postings);
}
