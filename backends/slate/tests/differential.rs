//! Differential test: random operations (commits with type changes and deletions, branches,
//! merges with and without conflicts) applied to `MemoryStore` and to `SlateGraph`; after every
//! step every read at every commit and branch must agree. This is what checks the vector-clock
//! visibility rule and the tombstone rule, which the conformance kit exercises only lightly.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_store::{
    ChangeSet, Choice, MemoryStore, MergeOutcome, MergeResolution, Ref, Store, StoreError,
};
use ko_store_slate::SlateGraph;
use ko_store_slate::slate_kernel::memory::MemoryStore as KvMemory;
use uuid::Uuid;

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
}

fn meta(i: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{i}"),
        derived_from: vec![],
        at: chrono::DateTime::<chrono::Utc>::from_timestamp(1_700_000_000 + i, 0).unwrap(),
    }
}

fn nid(i: usize) -> NodeId {
    NodeId::from_uuid(Uuid::from_u128(0x1000 + i as u128))
}

fn eid(i: usize) -> EdgeId {
    EdgeId::from_uuid(Uuid::from_u128(0x2000 + i as u128))
}

const NODES: usize = 8;
const EDGES: usize = 6;
const TYPES: [&str; 3] = ["A", "B", "C"];

fn node(rng: &mut Rng, i: usize) -> Node {
    Node {
        id: nid(i),
        ty: TypeName::new(TYPES[rng.below(3)]),
        props: [("v".to_owned(), serde_json::json!(rng.below(4)))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn edge(rng: &mut Rng, i: usize) -> Edge {
    Edge {
        id: eid(i),
        ty: TypeName::new(if rng.below(2) == 0 { "x" } else { "y" }),
        from: nid(rng.below(NODES)),
        to: nid(rng.below(NODES)),
        props: Default::default(),
    }
}

fn changes(rng: &mut Rng) -> ChangeSet {
    let mut cs = ChangeSet::new();
    for _ in 0..1 + rng.below(4) {
        match rng.below(6) {
            0..=2 => {
                let i = rng.below(NODES);
                cs.put_node(node(rng, i));
            }
            3 => {
                cs.delete_node(nid(rng.below(NODES)));
            }
            4 => {
                let i = rng.below(EDGES);
                cs.put_edge(edge(rng, i));
            }
            _ => {
                cs.delete_edge(eid(rng.below(EDGES)));
            }
        }
    }
    cs
}

fn kind<T>(r: &Result<T, StoreError>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => format!("{:?}", std::mem::discriminant(e)),
    }
}

async fn same_reads(a: &dyn Store, b: &dyn Store, ctx: &TenantCtx, refs: &[Ref], what: &str) {
    for at in refs {
        for i in 0..NODES {
            let (x, y) = (
                a.get_node(ctx, at, nid(i)).await.unwrap(),
                b.get_node(ctx, at, nid(i)).await.unwrap(),
            );
            assert_eq!(x, y, "{what}: get_node {i} at {at:?}");
            let (x, y) = (
                a.edges_from(ctx, at, nid(i), None).await.unwrap(),
                b.edges_from(ctx, at, nid(i), None).await.unwrap(),
            );
            assert_eq!(x, y, "{what}: edges_from {i} at {at:?}");
            let (x, y) = (
                a.edges_to(ctx, at, nid(i), Some("x")).await.unwrap(),
                b.edges_to(ctx, at, nid(i), Some("x")).await.unwrap(),
            );
            assert_eq!(x, y, "{what}: edges_to {i} at {at:?}");
        }
        for e in 0..EDGES {
            assert_eq!(
                a.get_edge(ctx, at, eid(e)).await.unwrap(),
                b.get_edge(ctx, at, eid(e)).await.unwrap(),
                "{what}: get_edge {e} at {at:?}"
            );
        }
        for t in TYPES {
            let ty = TypeName::new(t);
            assert_eq!(
                a.nodes_by_type(ctx, at, &ty).await.unwrap(),
                b.nodes_by_type(ctx, at, &ty).await.unwrap(),
                "{what}: nodes_by_type {t} at {at:?}"
            );
        }
        assert_eq!(
            a.log(ctx, at, 100).await.unwrap(),
            b.log(ctx, at, 100).await.unwrap(),
            "{what}: log at {at:?}"
        );
    }
}

async fn run_seed(seed: u64) {
    let mem = MemoryStore::new();
    let slate = SlateGraph::new(KvMemory::new()).unwrap();
    let ctx = TenantCtx::new(
        TenantId::from_uuid(Uuid::from_u128(seed as u128 + 1)),
        Region::new("us-east"),
        Actor::System,
    );
    let mut rng = Rng(seed);
    let r0 = mem.create_graph(&ctx, meta(0)).await.unwrap();
    let r1 = slate.create_graph(&ctx, meta(0)).await.unwrap();
    assert_eq!(r0, r1);
    let mut branches: Vec<BranchName> = vec![BranchName::main()];
    let mut commits: Vec<CommitId> = vec![r0.id];
    let mut t = 1;
    for step in 0..40 {
        t += 1;
        let what = format!("seed {seed} step {step}");
        match rng.below(10) {
            0 | 1 if branches.len() < 4 => {
                let name = BranchName::new(&format!("b{}", branches.len())).unwrap();
                let from = if rng.below(2) == 0 {
                    Ref::Branch(branches[rng.below(branches.len())].clone())
                } else {
                    Ref::Commit(commits[rng.below(commits.len())].clone())
                };
                let (a, b) = (
                    mem.create_branch(&ctx, &name, &from).await,
                    slate.create_branch(&ctx, &name, &from).await,
                );
                assert_eq!(kind(&a), kind(&b), "{what}: create_branch");
                if let (Ok(x), Ok(y)) = (a, b) {
                    assert_eq!(x, y);
                    branches.push(name);
                }
            }
            2 | 3 => {
                let s = branches[rng.below(branches.len())].clone();
                let tg = branches[rng.below(branches.len())].clone();
                if s == tg {
                    continue;
                }
                let mut res: Vec<MergeResolution> = Vec::new();
                for _round in 0..2 {
                    let a = mem.merge(&ctx, &s, &tg, &res, meta(t)).await;
                    let b = slate.merge(&ctx, &s, &tg, &res, meta(t)).await;
                    assert_eq!(kind(&a), kind(&b), "{what}: merge {a:?} vs {b:?}");
                    let (Ok(a), Ok(b)) = (a, b) else { break };
                    match (&a, &b) {
                        (MergeOutcome::Conflicts(x), MergeOutcome::Conflicts(y)) => {
                            assert_eq!(x, y, "{what}: conflicts");
                            res = x
                                .iter()
                                .map(|c| MergeResolution {
                                    item: c.item,
                                    choice: if rng.below(2) == 0 {
                                        Choice::Ours
                                    } else {
                                        Choice::Theirs
                                    },
                                })
                                .collect();
                            continue;
                        }
                        _ => {
                            assert_eq!(a, b, "{what}: merge outcome");
                            if let MergeOutcome::Merged(c) = a {
                                commits.push(c.id);
                            }
                            break;
                        }
                    }
                }
            }
            _ => {
                let b = branches[rng.below(branches.len())].clone();
                let cs = changes(&mut rng);
                let (x, y) = (
                    mem.commit(&ctx, &b, None, cs.clone(), meta(t)).await,
                    slate.commit(&ctx, &b, None, cs, meta(t)).await,
                );
                assert_eq!(kind(&x), kind(&y), "{what}: commit {x:?} vs {y:?}");
                if let (Ok(x), Ok(y)) = (x, y) {
                    assert_eq!(x, y, "{what}: commit");
                    commits.push(x.id);
                }
            }
        }
        // Compare reads at every branch head and at a sample of commits.
        let mut refs: Vec<Ref> = branches.iter().cloned().map(Ref::Branch).collect();
        let mut sample: BTreeMap<usize, ()> = BTreeMap::new();
        for _ in 0..3 {
            sample.insert(rng.below(commits.len()), ());
        }
        refs.extend(sample.keys().map(|i| Ref::Commit(commits[*i].clone())));
        same_reads(&mem, &slate, &ctx, &refs, &what).await;
    }
    // A final full sweep over every commit ever made.
    let all: Vec<Ref> = commits.iter().cloned().map(Ref::Commit).collect();
    same_reads(&mem, &slate, &ctx, &all, &format!("seed {seed} final")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_histories_read_the_same_as_memory_store() {
    for seed in 1..=24 {
        run_seed(seed).await;
    }
}
