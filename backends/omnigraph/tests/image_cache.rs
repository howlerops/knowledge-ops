//! Spec 0092: what the handle keeps in memory never makes a read wrong.
//!
//! The reads of a handle come from images of the `Item` table built from the commits it wrote
//! (no scan), from a scan, or from the engine when the table does not fit the budget. All three
//! must give exactly what `MemoryStore` gives for the same history, at the head and at older
//! commits, including after the tables were compacted and after a restart.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, MemoryStore, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use serde_json::{Value, json};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const WORDS: &[&str] = &[
    "payment", "terms", "net", "Invoice", "customer", "CONTRACT", "renewal", "annual", "price",
    "discount", "volume", "support",
];
const TYPES: &[&str] = &["Doc", "Claim", "Note"];

fn meta(s: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    }
}

fn props(r: &mut Rng) -> std::collections::BTreeMap<String, Value> {
    let words = |r: &mut Rng, n: usize| {
        (0..n)
            .map(|_| WORDS[r.below(WORDS.len())])
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut p = std::collections::BTreeMap::new();
    let n = 1 + r.below(4);
    p.insert("t".to_owned(), json!(words(r, n)));
    if r.below(3) == 0 {
        p.insert("nested".to_owned(), json!({"x": [words(r, 2)], "n": 5}));
    }
    if r.below(4) == 0 {
        p.insert("n".to_owned(), json!(r.below(100)));
    }
    p
}

fn node_of(r: &mut Rng, id: Option<NodeId>) -> Node {
    Node {
        id: id.unwrap_or_default(),
        ty: TypeName::new(TYPES[r.below(TYPES.len())]),
        props: props(r),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

/// What the generator knows is in the graph (so every change set is valid).
#[derive(Default)]
struct Model {
    nodes: Vec<(NodeId, TypeName)>,
    edges: Vec<(EdgeId, NodeId, NodeId)>,
}

/// One random valid change set against `model`, which it updates.
fn step(r: &mut Rng, model: &mut Model) -> ChangeSet {
    let mut cs = ChangeSet::new();
    let mut touched_edges = Vec::new();
    for _ in 0..(1 + r.below(4)) {
        let n = node_of(r, None);
        model.nodes.push((n.id, n.ty.clone()));
        cs.put_node(n);
    }
    // Rewrite a few nodes in place (a new type too: a node may change type).
    for _ in 0..r.below(3) {
        if model.nodes.is_empty() {
            break;
        }
        let at = r.below(model.nodes.len());
        let id = model.nodes[at].0;
        let n = node_of(r, Some(id));
        model.nodes[at].1 = n.ty.clone();
        cs.put_node(n);
    }
    for _ in 0..r.below(3) {
        if model.nodes.len() < 2 {
            break;
        }
        let a = model.nodes[r.below(model.nodes.len())].0;
        let b = model.nodes[r.below(model.nodes.len())].0;
        let e = Edge::new(["about", "contains"][r.below(2)], a, b);
        model.edges.push((e.id, a, b));
        touched_edges.push(e.id);
        cs.put_edge(e);
    }
    // Delete an edge, and now and then a node with every edge it has.
    if r.below(3) == 0 && !model.edges.is_empty() {
        let at = r.below(model.edges.len());
        let (id, ..) = model.edges[at];
        if !touched_edges.contains(&id) {
            model.edges.remove(at);
            cs.delete_edge(id);
        }
    }
    if r.below(4) == 0 && model.nodes.len() > 6 {
        let at = r.below(model.nodes.len());
        let id = model.nodes[at].0;
        let incident: Vec<EdgeId> = model
            .edges
            .iter()
            .filter(|(_, a, b)| *a == id || *b == id)
            .map(|(e, ..)| *e)
            .collect();
        if incident.iter().all(|e| !touched_edges.contains(e)) {
            for e in incident {
                cs.delete_edge(e);
                model.edges.retain(|(x, ..)| *x != e);
            }
            cs.delete_node(id);
            model.nodes.remove(at);
        }
    }
    cs
}

fn sorted<T: Clone, K: Ord>(v: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut v = v;
    v.sort_by_key(|x| key(x));
    v
}

const QUERIES: &[&str] = &[
    "payment",
    "PAYMENT terms",
    "invoice contract renewal",
    "net  annual, price; discount volume support payment terms",
    "nothing here",
    "5",
    "",
];

/// The same answers from both stores for everything a reader can ask at `at`.
async fn same(
    hot: &OmnigraphStore,
    mem: &MemoryStore,
    ctx: &TenantCtx,
    at: &Ref,
    model: &Model,
    what: &str,
) {
    for ty in TYPES {
        let ty = TypeName::new(*ty);
        let a = sorted(hot.nodes_by_type(ctx, at, &ty).await.unwrap(), |n| n.id);
        let b = sorted(mem.nodes_by_type(ctx, at, &ty).await.unwrap(), |n| n.id);
        assert_eq!(a, b, "{what}: nodes_by_type {ty:?} at {at:?}");
    }
    for (id, _) in model.nodes.iter().step_by(3) {
        assert_eq!(
            hot.get_node(ctx, at, *id).await.unwrap(),
            mem.get_node(ctx, at, *id).await.unwrap(),
            "{what}: get_node at {at:?}"
        );
        for ty in [None, Some("about")] {
            for outgoing in [true, false] {
                let (a, b) = if outgoing {
                    (
                        hot.edges_from(ctx, at, *id, ty).await.unwrap(),
                        mem.edges_from(ctx, at, *id, ty).await.unwrap(),
                    )
                } else {
                    (
                        hot.edges_to(ctx, at, *id, ty).await.unwrap(),
                        mem.edges_to(ctx, at, *id, ty).await.unwrap(),
                    )
                };
                assert_eq!(
                    sorted(a, |e| e.id),
                    sorted(b, |e| e.id),
                    "{what}: edges outgoing={outgoing} {ty:?} at {at:?}"
                );
            }
        }
    }
    for (id, ..) in model.edges.iter().step_by(4) {
        assert_eq!(
            hot.get_edge(ctx, at, *id).await.unwrap(),
            mem.get_edge(ctx, at, *id).await.unwrap(),
            "{what}: get_edge at {at:?}"
        );
    }
    let doc = [TypeName::new("Doc")];
    let two = [TypeName::new("Doc"), TypeName::new("Note")];
    for q in QUERIES {
        for types in [None, Some(&doc[..]), Some(&two[..])] {
            for limit in [0, 1, 3, 50] {
                let a = hot.search_text(ctx, at, q, types, limit).await.unwrap();
                let b = mem.search_text(ctx, at, q, types, limit).await.unwrap();
                assert_eq!(
                    a, b,
                    "{what}: search {q:?} {types:?} limit {limit} at {at:?}"
                );
            }
        }
    }
}

async fn run(
    config: impl Fn(String) -> OmnigraphConfig,
    commits: usize,
    what: &str,
) -> ko_store_omnigraph::CacheStats {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let hot = OmnigraphStore::open(config(root.clone())).await.unwrap();
    let mem = MemoryStore::new();
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    let a = hot.create_graph(&ctx, meta(0)).await.unwrap();
    let b = mem.create_graph(&ctx, meta(0)).await.unwrap();
    assert_eq!(a.id, b.id);
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let mut model = Model::default();
    let main = BranchName::main();
    let mut ids: Vec<CommitId> = vec![a.id];
    for i in 1..=commits {
        let cs = step(&mut r, &mut model);
        let x = hot
            .commit(&ctx, &main, None, cs.clone(), meta(i as i64))
            .await
            .unwrap();
        let y = mem
            .commit(&ctx, &main, None, cs, meta(i as i64))
            .await
            .unwrap();
        assert_eq!(x.id, y.id);
        ids.push(x.id);
        // The write is visible to the very next read of the same handle.
        if i % 3 == 0 || i == commits {
            same(&hot, &mem, &ctx, &Ref::main(), &model, what).await;
            same(&hot, &mem, &ctx, &Ref::Commit(ids[i].clone()), &model, what).await;
        }
        if i % 7 == 0 {
            // An older commit reads as it did (the model only grows, so ids missing then are
            // simply absent in both).
            let old = ids[r.below(ids.len())].clone();
            same(&hot, &mem, &ctx, &Ref::Commit(old), &model, what).await;
        }
    }
    let hot_stats = hot.cache_stats(&ctx).await.unwrap();
    // A restart: a new handle scans (or compacted snapshots are read) and gives the same.
    drop(hot);
    let cold = OmnigraphStore::open(config(root)).await.unwrap();
    same(&cold, &mem, &ctx, &Ref::main(), &model, what).await;
    for c in ids.iter().step_by(4) {
        same(&cold, &mem, &ctx, &Ref::Commit(c.clone()), &model, what).await;
    }
    assert_eq!(
        cold.resolve(&ctx, &Ref::main()).await.unwrap(),
        mem.resolve(&ctx, &Ref::main()).await.unwrap()
    );
    let stats = cold.cache_stats(&ctx).await.unwrap();
    assert!(stats.bytes <= stats.budget, "{what}: {stats:?}");
    hot_stats
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn images_derived_from_writes_answer_as_the_reference_store_does() {
    let stats = run(
        |root| OmnigraphConfig {
            compact_every_commits: 0,
            ..OmnigraphConfig::new(root)
        },
        24,
        "derived images",
    )
    .await;
    assert_eq!(stats.compacted_depth, 0, "{stats:?}");
    assert!(stats.pending_commits > 0 && !stats.too_big, "{stats:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compaction_in_the_middle_of_a_history_changes_no_answer() {
    let stats = run(
        |root| OmnigraphConfig {
            compact_every_commits: 6,
            ..OmnigraphConfig::new(root)
        },
        26,
        "compacted",
    )
    .await;
    // Compacted at depth 6, 12, 18 and 24.
    assert_eq!(stats.compacted_depth, 24, "{stats:?}");
}

/// A budget the table outgrows part way: the handle switches to engine queries, and the
/// answers stay the same on both sides of the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_table_that_outgrows_the_budget_is_still_read_correctly() {
    let stats = run(
        |root| OmnigraphConfig {
            cache_budget_bytes: 24 << 10,
            compact_every_commits: 8,
            ..OmnigraphConfig::new(root)
        },
        26,
        "outgrown budget",
    )
    .await;
    assert!(stats.too_big && stats.images == 0, "{stats:?}");
}

/// A budget smaller than any image: nothing is ever held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_budget_that_holds_nothing_still_answers() {
    let stats = run(
        |root| OmnigraphConfig {
            cache_budget_bytes: 512,
            compact_every_commits: 0,
            ..OmnigraphConfig::new(root)
        },
        14,
        "no budget",
    )
    .await;
    assert!(
        stats.too_big && stats.images == 0 && stats.bytes == 0,
        "{stats:?}"
    );
}

/// The image fits but its text index does not: search scans the nodes and still ranks the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_text_index_over_the_budget_is_skipped_and_search_is_unchanged() {
    // Measure the image alone (a read that is not a search), then allow it only a little more.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    let mem = MemoryStore::new();
    let mut model = Model::default();
    let mut r = Rng(42);
    {
        let store = OmnigraphStore::open(OmnigraphConfig::new(root.clone()))
            .await
            .unwrap();
        store.create_graph(&ctx, meta(0)).await.unwrap();
        mem.create_graph(&ctx, meta(0)).await.unwrap();
        for i in 1..=12 {
            let cs = step(&mut r, &mut model);
            store
                .commit(&ctx, &BranchName::main(), None, cs.clone(), meta(i))
                .await
                .unwrap();
            mem.commit(&ctx, &BranchName::main(), None, cs, meta(i))
                .await
                .unwrap();
        }
    }
    let image_only = {
        let store = OmnigraphStore::open(OmnigraphConfig::new(root.clone()))
            .await
            .unwrap();
        store
            .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Doc"))
            .await
            .unwrap();
        store.cache_stats(&ctx).await.unwrap().bytes
    };
    assert!(image_only > 0);
    let tight = OmnigraphStore::open(OmnigraphConfig {
        cache_budget_bytes: image_only + 64,
        ..OmnigraphConfig::new(root)
    })
    .await
    .unwrap();
    same(&tight, &mem, &ctx, &Ref::main(), &model, "no room for text").await;
    let stats = tight.cache_stats(&ctx).await.unwrap();
    assert!(!stats.too_big, "{stats:?}");
    assert_eq!(stats.images, 1, "{stats:?}");
    assert!(stats.bytes <= stats.budget, "{stats:?}");
}
