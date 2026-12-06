//! A seeded differential test: the same random operations (commits with puts, deletes and
//! edges, branches, merges) run against `MemoryStore` and `PgStore`; every result and every
//! read at every commit must agree. Covers the lineage logic (lines, fast-forward, forks from
//! old commits) beyond what the conformance kit does. Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_pg_store_spike::{PgStore, connect};
use ko_store::{ChangeSet, MemoryStore, Ref, Store};
use serde_json::json;
use uuid::Uuid;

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

fn nid(i: usize) -> NodeId {
    NodeId::from_uuid(Uuid::from_u128(0x1000 + i as u128))
}
fn eid(i: usize) -> EdgeId {
    EdgeId::from_uuid(Uuid::from_u128(0x9000 + i as u128))
}

fn meta(i: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{i}"),
        derived_from: vec![],
        at: chrono::DateTime::from_timestamp(1_700_000_000 + i, 0).unwrap(),
    }
}

fn node(i: usize, ty: &str, v: u64) -> Node {
    Node {
        id: nid(i),
        ty: TypeName::new(ty),
        props: [
            ("v".to_owned(), json!(v)),
            ("t".to_owned(), json!(format!("word{} common", v % 5))),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn show<T: std::fmt::Debug, E: std::fmt::Debug>(r: &Result<T, E>) -> String {
    format!("{r:?}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_matches_memory_on_random_histories() {
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED pg_matches_memory_on_random_histories: KO_TEST_DATABASE_URL is not set");
        return;
    };
    let admin = connect(&url, None, 1).await.unwrap();
    let schema = format!("ko_t_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let pool = connect(&url, Some(&schema), 4).await.unwrap();
    let pg = PgStore::new(pool.clone());
    pg.migrate().await.unwrap();
    let mem = MemoryStore::new();
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);

    let r0 = mem.create_graph(&ctx, meta(0)).await.unwrap();
    let r1 = pg.create_graph(&ctx, meta(0)).await.unwrap();
    assert_eq!(r0, r1);

    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut commits: Vec<CommitId> = vec![r0.id];
    let mut branches: Vec<BranchName> = vec![BranchName::main()];
    let types = ["A", "B", "C"];
    let mut applied = 0;
    for step in 0..400usize {
        match rng.below(10) {
            0..=5 => {
                let b = branches[rng.below(branches.len())].clone();
                let mut cs = ChangeSet::new();
                for _ in 0..1 + rng.below(3) {
                    let i = rng.below(25);
                    match rng.below(8) {
                        0 => {
                            cs.delete_node(nid(i));
                        }
                        1 => {
                            cs.put_edge(Edge {
                                id: eid(rng.below(15)),
                                ty: TypeName::new("rel"),
                                from: nid(i),
                                to: nid(rng.below(25)),
                                props: Default::default(),
                            });
                        }
                        2 => {
                            cs.delete_edge(eid(rng.below(15)));
                        }
                        _ => {
                            cs.put_node(node(i, types[rng.below(3)], rng.next()));
                        }
                    }
                }
                let m = meta(step as i64 + 1);
                let a = mem.commit(&ctx, &b, None, cs.clone(), m.clone()).await;
                let c = pg.commit(&ctx, &b, None, cs, m).await;
                assert_eq!(show(&a), show(&c), "commit at step {step}");
                if let Ok(c) = a {
                    commits.push(c.id);
                    applied += 1;
                }
            }
            6 | 7 => {
                let name = BranchName::new(&format!("b{}", branches.len())).unwrap();
                let from = if rng.below(2) == 0 {
                    Ref::Branch(branches[rng.below(branches.len())].clone())
                } else {
                    Ref::Commit(commits[rng.below(commits.len())].clone())
                };
                let a = mem.create_branch(&ctx, &name, &from).await;
                let c = pg.create_branch(&ctx, &name, &from).await;
                assert_eq!(show(&a), show(&c), "create_branch at step {step}");
                if a.is_ok() {
                    branches.push(name);
                }
            }
            _ => {
                let s = branches[rng.below(branches.len())].clone();
                let t = branches[rng.below(branches.len())].clone();
                let m = meta(step as i64 + 1);
                let a = mem.merge(&ctx, &s, &t, &[], m.clone()).await;
                let c = pg.merge(&ctx, &s, &t, &[], m).await;
                assert_eq!(show(&a), show(&c), "merge {s} into {t} at step {step}");
                if let Ok(ko_store::MergeOutcome::Merged(c)) = a {
                    commits.push(c.id);
                }
            }
        }
        if step % 100 == 99 {
            let mut refs: Vec<Ref> = commits.iter().cloned().map(Ref::Commit).collect();
            refs.extend(branches.iter().cloned().map(Ref::Branch));
            for at in &refs {
                for i in 0..25 {
                    let a = mem.get_node(&ctx, at, nid(i)).await.unwrap();
                    let c = pg.get_node(&ctx, at, nid(i)).await.unwrap();
                    assert_eq!(a, c, "get_node {i} at {at:?}");
                    let a = mem.edges_from(&ctx, at, nid(i), None).await.unwrap();
                    let c = pg.edges_from(&ctx, at, nid(i), None).await.unwrap();
                    assert_eq!(a, c, "edges_from {i} at {at:?}");
                    let a = mem.edges_to(&ctx, at, nid(i), Some("rel")).await.unwrap();
                    let c = pg.edges_to(&ctx, at, nid(i), Some("rel")).await.unwrap();
                    assert_eq!(a, c, "edges_to {i} at {at:?}");
                }
                for t in types {
                    let a = mem
                        .nodes_by_type(&ctx, at, &TypeName::new(t))
                        .await
                        .unwrap();
                    let c = pg.nodes_by_type(&ctx, at, &TypeName::new(t)).await.unwrap();
                    assert_eq!(a, c, "nodes_by_type {t} at {at:?}");
                }
                let a = mem
                    .search_text(&ctx, at, "word3 common", None, 10)
                    .await
                    .unwrap();
                let c = pg
                    .search_text(&ctx, at, "word3 common", None, 10)
                    .await
                    .unwrap();
                assert_eq!(a, c, "search at {at:?}");
                assert_eq!(
                    mem.log(&ctx, at, 1000).await.unwrap(),
                    pg.log(&ctx, at, 1000).await.unwrap(),
                    "log at {at:?}"
                );
            }
            assert_eq!(
                mem.branches(&ctx).await.unwrap(),
                pg.branches(&ctx).await.unwrap()
            );
        }
    }
    assert!(
        applied > 100,
        "the random history applied {applied} commits"
    );
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
