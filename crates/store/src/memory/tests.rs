//! Unit tests of the in-memory backend: differential against the pre-0094 implementation
//! (`reference.rs`), erasure from the index and from shared structure, sharing, locking.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, Label, LabelSet, Node, NodeId,
    Region, TenantCtx, TenantId, TypeName,
};
use serde_json::json;
use uuid::Uuid;

use super::MemoryStore;
use super::reference::ReferenceStore;
use super::state::{State, tokens};
use crate::store::Store;
use crate::types::{
    ChangeSet, Choice, MergeOutcome, MergeResolution, Purge, Ref, Replacement, StoreError,
    VersionPurge,
};

fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap(),
    }
}

fn ctx() -> TenantCtx {
    TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System)
}

fn nid(i: u128) -> NodeId {
    NodeId::from_uuid(Uuid::from_u128(i + 1))
}

fn eid(i: u128) -> EdgeId {
    EdgeId::from_uuid(Uuid::from_u128(1000 + i))
}

fn text_node(id: NodeId, ty: &str, text: &str) -> Node {
    Node {
        id,
        ty: TypeName::new(ty),
        props: [("text".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

/// SplitMix64: a fixed-seed generator, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
}

const WORDS: [&str; 10] = [
    "alpha",
    "Beta",
    "gamma",
    "delta",
    "epsilon",
    "zeta",
    "eta-theta",
    "iota",
    "kappa",
    "Lambda",
];
const TYPES: [&str; 3] = ["Fact", "Person", "Doc"];
const NODES: usize = 24;
const EDGES: usize = 20;

fn random_node(rng: &mut Rng) -> Node {
    let id = nid(rng.below(NODES) as u128);
    let words: Vec<&str> = (0..1 + rng.below(3)).map(|_| *rng.pick(&WORDS)).collect();
    let mut props = BTreeMap::new();
    props.insert("text".to_owned(), json!(words.join(" ")));
    if rng.below(3) == 0 {
        props.insert("n".to_owned(), json!(rng.below(100)));
    }
    if rng.below(3) == 0 {
        props.insert(
            "nested".to_owned(),
            json!({"list": [rng.pick(&WORDS), {"deep": rng.pick(&WORDS)}]}),
        );
    }
    let mut labels = LabelSet::empty();
    if rng.below(4) == 0 {
        labels.insert(Label::new("pii").unwrap());
    }
    Node {
        id,
        ty: TypeName::new(*rng.pick(&TYPES)),
        props,
        labels,
        scopes: Default::default(),
    }
}

fn random_changes(rng: &mut Rng) -> ChangeSet {
    let mut cs = ChangeSet::new();
    for _ in 0..1 + rng.below(4) {
        match rng.below(10) {
            0..=4 => {
                cs.put_node(random_node(rng));
            }
            5 => {
                cs.delete_node(nid(rng.below(NODES) as u128));
            }
            6..=8 => {
                let (from, to) = (rng.below(NODES) as u128, rng.below(NODES) as u128);
                if rng.below(4) != 0 {
                    // Usually bring the endpoints along, so most edges are valid.
                    for end in [from, to] {
                        let mut n = random_node(rng);
                        n.id = nid(end);
                        cs.put_node(n);
                    }
                }
                let mut e = Edge::new(rng.pick(&["knows", "cites"]), nid(from), nid(to));
                e.id = eid(rng.below(EDGES) as u128);
                if rng.below(2) == 0 {
                    e.props.insert("w".to_owned(), json!(rng.pick(&WORDS)));
                }
                cs.put_edge(e);
            }
            _ => {
                cs.delete_edge(eid(rng.below(EDGES) as u128));
            }
        }
    }
    cs
}

fn dbg<T: Debug>(r: &Result<T, StoreError>) -> String {
    format!("{r:?}")
}

/// Every read the trait offers, at every ref, as comparable strings.
async fn read_all<S: Store>(
    s: &S,
    ctx: &TenantCtx,
    refs: &[Ref],
    pairs: &[(Ref, Ref)],
) -> Vec<String> {
    let mut out = Vec::new();
    let types: Vec<TypeName> = TYPES.iter().map(|t| TypeName::new(*t)).collect();
    out.push(dbg(&s.branches(ctx).await));
    out.push(dbg(&s.redacted_commits(ctx).await));
    for at in refs {
        out.push(dbg(&s.resolve(ctx, at).await));
        out.push(dbg(&s.log(ctx, at, 1000).await));
        for ty in &types {
            out.push(dbg(&s.nodes_by_type(ctx, at, ty).await));
        }
        for i in 0..NODES {
            let n = nid(i as u128);
            out.push(dbg(&s.get_node(ctx, at, n).await));
            out.push(dbg(&s.edges_from(ctx, at, n, None).await));
            out.push(dbg(&s.edges_to(ctx, at, n, None).await));
            out.push(dbg(&s.edges_from(ctx, at, n, Some("knows")).await));
            out.push(dbg(&s.edges_to(ctx, at, n, Some("cites")).await));
        }
        for i in 0..EDGES {
            out.push(dbg(&s.get_edge(ctx, at, eid(i as u128)).await));
        }
        for q in [
            "alpha",
            "beta GAMMA",
            "theta eta",
            "lambda kappa iota zeta",
            "pii",
            "deep list",
            "",
            "nothing-here",
        ] {
            for limit in [0, 3, 1000] {
                out.push(dbg(&s.search_text(ctx, at, q, None, limit).await));
            }
            out.push(dbg(&s
                .search_text(ctx, at, q, Some(&types[..1]), 1000)
                .await));
            out.push(dbg(&s.search_text(ctx, at, q, Some(&types[1..]), 5).await));
        }
    }
    for (a, b) in pairs {
        out.push(dbg(&s.diff(ctx, a, b).await));
    }
    out
}

async fn check_equal(
    real: &MemoryStore,
    reference: &ReferenceStore,
    ctx: &TenantCtx,
    refs: &[Ref],
    pairs: &[(Ref, Ref)],
    when: &str,
) {
    let a = read_all(real, ctx, refs, pairs).await;
    let b = read_all(reference, ctx, refs, pairs).await;
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert_eq!(x, y, "read #{i} differs {when}");
    }
}

/// Random commits, branches, merges (with resolutions), purges and bad requests, run
/// against `MemoryStore` and the pre-0094 implementation; every outcome is compared, and
/// every read at every commit is compared after each purge, every few steps and at the end.
/// Returns the number of merge commits made.
async fn differential(seed: u64, steps: usize) -> usize {
    let (real, reference, ctx) = (MemoryStore::new(), ReferenceStore::new(), ctx());
    let a = real.create_graph(&ctx, meta(0)).await.unwrap();
    let b = reference.create_graph(&ctx, meta(0)).await.unwrap();
    assert_eq!(a, b);
    let mut rng = Rng(seed);
    let mut commits: Vec<CommitId> = vec![a.id];
    let mut branches: Vec<BranchName> = vec![BranchName::main()];
    let mut merges = 0;
    for step in 1..=steps {
        let t = step as i64;
        let branch = rng.pick(&branches).clone();
        let what = match rng.below(14) {
            0..=6 => {
                let cs = random_changes(&mut rng);
                let head = real
                    .resolve(&ctx, &Ref::Branch(branch.clone()))
                    .await
                    .unwrap();
                let expected = match rng.below(4) {
                    0 => Some(head),
                    1 => Some(rng.pick(&commits).clone()),
                    _ => None,
                };
                let r = real
                    .commit(&ctx, &branch, expected.as_ref(), cs.clone(), meta(t))
                    .await;
                let x = reference
                    .commit(&ctx, &branch, expected.as_ref(), cs, meta(t))
                    .await;
                assert_eq!(dbg(&r), dbg(&x), "commit at step {step}");
                "commit"
            }
            7 | 8 => {
                let name = BranchName::new(&format!("b{}", rng.below(4))).unwrap();
                let from = if rng.below(2) == 0 {
                    Ref::Branch(branch.clone())
                } else {
                    Ref::Commit(rng.pick(&commits).clone())
                };
                let r = real.create_branch(&ctx, &name, &from).await;
                let x = reference.create_branch(&ctx, &name, &from).await;
                assert_eq!(dbg(&r), dbg(&x));
                if r.is_ok() {
                    branches.push(name);
                }
                "create_branch"
            }
            9 => {
                let r = real.delete_branch(&ctx, &branch).await;
                let x = reference.delete_branch(&ctx, &branch).await;
                assert_eq!(dbg(&r), dbg(&x));
                if r.is_ok() {
                    branches.retain(|b| *b != branch);
                }
                "delete_branch"
            }
            10..=12 => {
                let source = rng.pick(&branches).clone();
                let mut resolutions = Vec::new();
                loop {
                    let r = real
                        .merge(&ctx, &source, &branch, &resolutions, meta(t))
                        .await;
                    let x = reference
                        .merge(&ctx, &source, &branch, &resolutions, meta(t))
                        .await;
                    assert_eq!(dbg(&r), dbg(&x), "merge at step {step}");
                    match r {
                        Ok(MergeOutcome::Conflicts(c)) if resolutions.is_empty() => {
                            resolutions = c
                                .iter()
                                .map(|c| MergeResolution {
                                    item: c.item,
                                    choice: match rng.below(3) {
                                        0 => Choice::Ours,
                                        1 => Choice::Theirs,
                                        _ => Choice::Custom(None),
                                    },
                                })
                                .collect();
                        }
                        Ok(MergeOutcome::Merged(_)) => {
                            merges += 1;
                            break;
                        }
                        _ => break,
                    }
                }
                "merge"
            }
            _ => {
                let mut purge = Purge::new(rng.pick(&commits).clone());
                let id = nid(rng.below(NODES) as u128);
                match rng.below(3) {
                    0 => {
                        purge.nodes.insert(id, Replacement::Remove);
                    }
                    1 => {
                        purge.nodes.insert(
                            id,
                            Replacement::Props(
                                [("text".to_owned(), json!("redacted"))]
                                    .into_iter()
                                    .collect(),
                            ),
                        );
                    }
                    _ => {
                        // A version rewrite of whatever the node holds at some commit.
                        let at = Ref::Commit(rng.pick(&commits).clone());
                        if let Some(n) = real.get_node(&ctx, &at, id).await.unwrap() {
                            purge.versions.push(VersionPurge {
                                node: id,
                                old: n.props,
                                new: [("text".to_owned(), json!("scrubbed"))]
                                    .into_iter()
                                    .collect(),
                            });
                        }
                    }
                }
                let r = real.purge_history(&ctx, &purge).await;
                let x = reference.purge_history(&ctx, &purge).await;
                assert_eq!(dbg(&r), dbg(&x), "purge at step {step}");
                "purge"
            }
        };
        // Every commit reachable from a branch is now known.
        for b in &branches {
            for c in real
                .log(&ctx, &Ref::Branch(b.clone()), 10_000)
                .await
                .unwrap()
            {
                if !commits.contains(&c.id) {
                    commits.push(c.id);
                }
            }
        }
        let mut refs: Vec<Ref> = branches.iter().cloned().map(Ref::Branch).collect();
        let full = what == "purge" || step % 12 == 0 || step == steps;
        if full {
            refs.extend(commits.iter().cloned().map(Ref::Commit));
        } else if let Some(last) = commits.last() {
            refs.push(Ref::Commit(last.clone()));
        }
        let pairs: Vec<(Ref, Ref)> = (0..3)
            .map(|_| {
                (
                    Ref::Commit(rng.pick(&commits).clone()),
                    Ref::Commit(rng.pick(&commits).clone()),
                )
            })
            .collect();
        let when = format!("after step {step} ({what})");
        check_equal(&real, &reference, &ctx, &refs, &pairs, &when).await;
        // The two stores also agree on a ref that does not exist.
        let missing = Ref::Commit(CommitId::new("nope"));
        assert_eq!(
            dbg(&real.get_node(&ctx, &missing, nid(0)).await),
            dbg(&reference.get_node(&ctx, &missing, nid(0)).await)
        );
    }
    assert!(
        commits.len() > steps / 3,
        "the run should make commits: {}",
        commits.len()
    );
    merges
}

#[tokio::test]
async fn differential_seed_1() {
    let merges = differential(0x5EED_0001, 120).await;
    assert!(merges > 0, "the run should land at least one merge");
}

#[tokio::test]
async fn differential_seed_2() {
    differential(0x5EED_0002, 120).await;
}

#[tokio::test]
async fn differential_seed_3() {
    differential(0x5EED_0003, 120).await;
}

#[tokio::test]
async fn differential_refused_commits_match_and_leave_nothing_behind() {
    // Dangling edges and deleted endpoints are refused exactly as the old store refused
    // them, and a refused commit does not change any read.
    let (real, reference, ctx) = (MemoryStore::new(), ReferenceStore::new(), ctx());
    real.create_graph(&ctx, meta(0)).await.unwrap();
    reference.create_graph(&ctx, meta(0)).await.unwrap();
    let main = BranchName::main();
    let mut setup = ChangeSet::new();
    setup
        .put_node(text_node(nid(1), "Fact", "one"))
        .put_node(text_node(nid(2), "Fact", "two"));
    let mut e = Edge::new("knows", nid(1), nid(2));
    e.id = eid(1);
    setup.put_edge(e);
    let mut dangling = ChangeSet::new();
    let mut d = Edge::new("knows", nid(1), nid(9));
    d.id = eid(2);
    dangling.put_edge(d);
    let mut delete_endpoint = ChangeSet::new();
    delete_endpoint.delete_node(nid(2));
    let mut delete_both = ChangeSet::new();
    delete_both.delete_edge(eid(1)).delete_node(nid(2));
    let mut put_then_delete = ChangeSet::new();
    let mut p = Edge::new("knows", nid(1), nid(2));
    p.id = eid(3);
    put_then_delete
        .put_edge(p)
        .delete_node(nid(2))
        .delete_edge(eid(1));
    let mut readd = ChangeSet::new();
    readd
        .delete_node(nid(1))
        .put_node(text_node(nid(1), "Fact", "back"));
    for cs in [
        setup,
        dangling,
        delete_endpoint,
        delete_both,
        put_then_delete,
        readd,
    ] {
        let r = real.commit(&ctx, &main, None, cs.clone(), meta(1)).await;
        let x = reference.commit(&ctx, &main, None, cs, meta(1)).await;
        assert_eq!(dbg(&r), dbg(&x));
        let refs = vec![Ref::Branch(main.clone())];
        check_equal(&real, &reference, &ctx, &refs, &[], "after a commit").await;
    }
}

// ---- erasure ---------------------------------------------------------------------------

fn states_of(real: &MemoryStore, ctx: &TenantCtx) -> Vec<(CommitId, Arc<State>)> {
    let graph = real.graph(ctx).unwrap();
    let g = graph.lock().unwrap();
    g.commits
        .iter()
        .map(|(id, rec)| (id.clone(), Arc::clone(&rec.snap)))
        .collect()
}

#[tokio::test]
async fn purge_clears_the_index_and_the_old_allocations() {
    let (real, ctx) = (MemoryStore::new(), ctx());
    let main = BranchName::main();
    real.create_graph(&ctx, meta(0)).await.unwrap();
    let (secret, other) = (nid(1), nid(2));
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(secret, "Fact", "zebracrossing shared"))
        .put_node(text_node(other, "Fact", "shared plain"));
    let c1 = real.commit(&ctx, &main, None, cs, meta(1)).await.unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(secret, "Fact", "zebracrossing again shared"));
    real.commit(&ctx, &main, None, cs, meta(2)).await.unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(other, "Fact", "shared later"));
    let c3 = real.commit(&ctx, &main, None, cs, meta(3)).await.unwrap();

    // Weak handles on every allocation of the secret node, in every commit.
    let weak: Vec<_> = states_of(&real, &ctx)
        .iter()
        .filter_map(|(_, st)| st.node(secret).map(Arc::downgrade))
        .collect();
    assert!(weak.len() >= 3);
    assert!(
        states_of(&real, &ctx)
            .iter()
            .any(|(_, s)| s.index_tokens().any(|t| t == "zebracrossing"))
    );

    // `before` = c3: c3 itself is kept by contract, everything older is rewritten.
    let mut purge = Purge::new(c3.id.clone());
    purge.nodes.insert(secret, Replacement::Remove);
    let done = real.purge_history(&ctx, &purge).await.unwrap();
    assert!(done.versions >= 2);

    for (id, st) in states_of(&real, &ctx) {
        if id == c3.id {
            continue;
        }
        assert!(
            !st.index_tokens()
                .any(|t| t == "zebracrossing" || t == "again"),
            "erased token still indexed at {id:?}"
        );
        assert!(!st.overlaps(&tokens("shared")).contains_key(&secret));
        assert!(st.overlaps(&tokens("zebracrossing")).is_empty());
    }
    let hits = real
        .search_text(&ctx, &Ref::Commit(c1.id.clone()), "zebracrossing", None, 10)
        .await
        .unwrap();
    assert!(hits.is_empty());
    let hits = real
        .search_text(&ctx, &Ref::Commit(c1.id), "shared", None, 10)
        .await
        .unwrap();
    assert_eq!(hits.iter().map(|h| h.node).collect::<Vec<_>>(), vec![other]);
    // No old allocation of the erased node is reachable: only the kept commit's survives.
    let alive: BTreeSet<_> = weak
        .iter()
        .filter(|w| w.upgrade().is_some())
        .map(|w| w.as_ptr() as usize)
        .collect();
    let alive = alive.len();
    assert_eq!(alive, 1, "only the kept commit may still hold the node");
}

#[tokio::test]
async fn purge_shares_one_rewrite_between_commits_and_leaves_other_tenants() {
    let (real, ctx1, ctx2) = (MemoryStore::new(), ctx(), ctx());
    let main = BranchName::main();
    for c in [&ctx1, &ctx2] {
        real.create_graph(c, meta(0)).await.unwrap();
    }
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(nid(1), "Fact", "secretword"));
    cs.put_node(text_node(nid(2), "Fact", "neighbour"));
    real.commit(&ctx1, &main, None, cs.clone(), meta(1))
        .await
        .unwrap();
    real.commit(&ctx2, &main, None, cs, meta(1)).await.unwrap();
    for i in 3..8 {
        let mut cs = ChangeSet::new();
        cs.put_node(text_node(nid(i), "Fact", "filler"));
        real.commit(&ctx1, &main, None, cs, meta(i as i64))
            .await
            .unwrap();
    }
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(nid(9), "Fact", "tip"));
    let tip = real.commit(&ctx1, &main, None, cs, meta(20)).await.unwrap();
    let mut purge = Purge::new(tip.id);
    purge.nodes.insert(
        nid(1),
        Replacement::Props([("text".to_owned(), json!("gone"))].into_iter().collect()),
    );
    real.purge_history(&ctx1, &purge).await.unwrap();
    let held: Vec<_> = states_of(&real, &ctx1)
        .into_iter()
        .filter_map(|(_, s)| s.node(nid(1)).cloned())
        .collect();
    let unique: BTreeSet<usize> = held.iter().map(|n| Arc::as_ptr(n) as usize).collect();
    assert!(held.len() > 5);
    assert!(
        unique.len() <= 2,
        "one shared rewrite plus the kept commit's original"
    );
    let n = real
        .get_node(&ctx2, &Ref::Branch(main), nid(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.props["text"], json!("secretword"));
}

// ---- sharing and locking ---------------------------------------------------------------

#[tokio::test]
async fn a_commit_shares_everything_it_did_not_change() {
    let (real, ctx) = (MemoryStore::new(), ctx());
    let main = BranchName::main();
    real.create_graph(&ctx, meta(0)).await.unwrap();
    let mut ids = Vec::new();
    for i in 0..300u128 {
        let mut cs = ChangeSet::new();
        cs.put_node(text_node(nid(i), "Fact", &format!("word{} common", i % 7)));
        let c = real
            .commit(&ctx, &main, None, cs, meta(i as i64 + 1))
            .await
            .unwrap();
        ids.push(c.id);
    }
    let by_id: BTreeMap<CommitId, Arc<State>> = states_of(&real, &ctx).into_iter().collect();
    let sharing = by_id[&ids[299]].sharing_with(&by_id[&ids[298]]);
    assert_eq!(sharing.copied_items, 1);
    assert_eq!(sharing.shared_items, 299);
    // Postings rebuilt: the node's own tokens, not every token of the graph.
    assert!(sharing.copied_postings <= 2, "{sharing:?}");
    assert!(sharing.shared_postings >= 5, "{sharing:?}");
    // Old reads are unchanged.
    let old = real
        .get_node(&ctx, &Ref::Commit(ids[10].clone()), nid(10))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.props["text"], json!("word3 common"));
    let later = real
        .get_node(&ctx, &Ref::Commit(ids[10].clone()), nid(11))
        .await
        .unwrap();
    assert!(later.is_none());
}

#[tokio::test]
#[allow(clippy::await_holding_lock)] // held on purpose; the runtime is single-threaded
async fn a_busy_tenant_does_not_block_another() {
    let (real, c1, c2) = (MemoryStore::new(), ctx(), ctx());
    real.create_graph(&c1, meta(0)).await.unwrap();
    real.create_graph(&c2, meta(0)).await.unwrap();
    // Hold tenant 1's mutex, as a long operation would. Tenant 2 is still served; under one
    // global mutex this test would deadlock.
    let graph = real.graph(&c1).unwrap();
    let _held = graph.lock().unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(nid(1), "Fact", "x"));
    real.commit(&c2, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    assert!(real.graph_exists(&c1).await.unwrap());
    assert!(real.graph_exists(&c2).await.unwrap());
}

#[tokio::test]
async fn a_read_handle_outlives_later_commits() {
    let (real, ctx) = (MemoryStore::new(), ctx());
    real.create_graph(&ctx, meta(0)).await.unwrap();
    let main = BranchName::main();
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(nid(1), "Fact", "x"));
    real.commit(&ctx, &main, None, cs, meta(1)).await.unwrap();
    // The handle is taken and the tenant mutex released; a commit then goes through and the
    // handle still shows the commit it was taken at.
    let handle = real.state_at(&ctx, &Ref::Branch(main.clone())).unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(text_node(nid(2), "Fact", "y"));
    real.commit(&ctx, &main, None, cs, meta(2)).await.unwrap();
    assert_eq!(handle.node_count(), 1);
}

#[test]
fn state_edits_leave_the_older_state_alone() {
    let mut a = State::default();
    a.put_node(text_node(nid(1), "Fact", "one two"));
    let b = a.clone();
    a.put_node(text_node(nid(1), "Fact", "three"));
    a.put_node(text_node(nid(2), "Fact", "two"));
    assert!(b.overlaps(&tokens("one")).contains_key(&nid(1)));
    assert!(a.overlaps(&tokens("one")).is_empty());
    assert_eq!(a.overlaps(&tokens("two")).len(), 1);
    a.remove_node(nid(1));
    a.remove_node(nid(2));
    assert_eq!(a.index_tokens().count(), 0);
    assert_eq!(b.index_tokens().count(), 2);
}

#[test]
fn type_index_follows_type_changes_removals_and_old_states() {
    let mut a = State::default();
    a.put_node(text_node(nid(1), "Fact", "one"));
    a.put_node(text_node(nid(2), "Fact", "two"));
    a.put_node(text_node(nid(3), "Doc", "three"));
    let old = a.clone();
    // A put that changes the type moves the node between postings.
    a.put_node(text_node(nid(1), "Doc", "one"));
    a.remove_node(nid(3));
    let ids = |s: &State, ty: &str| -> Vec<NodeId> {
        s.nodes_of_type(&TypeName::new(ty)).map(|n| n.id).collect()
    };
    assert_eq!(ids(&a, "Fact"), vec![nid(2)]);
    assert_eq!(ids(&a, "Doc"), vec![nid(1)]);
    assert_eq!(a.type_count(&TypeName::new("Doc")), 1);
    // The older state is untouched.
    assert_eq!(ids(&old, "Fact"), vec![nid(1), nid(2)]);
    assert_eq!(ids(&old, "Doc"), vec![nid(3)]);
    // An emptied posting leaves no entry behind.
    a.remove_node(nid(1));
    a.remove_node(nid(2));
    assert_eq!(a.types().count(), 0);
}

#[tokio::test]
async fn nodes_by_type_touches_only_the_matching_type() {
    let (real, ctx) = (MemoryStore::new(), ctx());
    real.create_graph(&ctx, meta(0)).await.unwrap();
    let main = BranchName::main();
    let mut cs = ChangeSet::new();
    for i in 0..5_000u128 {
        cs.put_node(text_node(nid(i), &format!("Type{}", i % 20), "x"));
    }
    real.commit(&ctx, &main, None, cs, meta(1)).await.unwrap();
    let at = Ref::Branch(main);

    let before = real.typed_visits();
    let got = real
        .nodes_by_type(&ctx, &at, &TypeName::new("Type7"))
        .await
        .unwrap();
    assert_eq!(got.len(), 250);
    assert!(got.iter().all(|n| n.ty == TypeName::new("Type7")));
    // 250 entries visited, not 5,000.
    assert_eq!(real.typed_visits() - before, 250);
    // The index itself: 20 postings of 250.
    let state = real.state_at(&ctx, &at).unwrap();
    assert_eq!(state.types().count(), 20);
    assert!(state.types().all(|t| state.type_count(t) == 250));
    // A type with no node visits nothing.
    let before = real.typed_visits();
    assert!(
        real.nodes_by_type(&ctx, &at, &TypeName::new("Nothing"))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(real.typed_visits(), before);
}
