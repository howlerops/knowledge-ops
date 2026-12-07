//! `nodes_by_prop_path` on Postgres (spec 0137): the nested probe reads the GIN index and its
//! cost follows the matches, not the tenant; the answer agrees with the in-memory rule.
//! Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Ref, Store};
use serde_json::json;

use common::{ctx, meta};

fn claim(object: serde_json::Value, k: usize) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props: [
            ("subject".to_owned(), json!(format!("subject-{k}"))),
            ("object".to_owned(), object),
            ("statement".to_owned(), json!(format!("filler {k}"))),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn seed(
    s: &ko_store_pg::PgStore,
    c: &ko_kernel::TenantCtx,
    from: usize,
    to: usize,
    per: usize,
) {
    let mut i = from;
    let mut t = 10 + from as i64;
    while i < to {
        let mut cs = ChangeSet::new();
        for k in i..(i + per).min(to) {
            // Half name another node as object, half hold a plain value: both are nested.
            let object = if k % 2 == 0 {
                json!({"node": format!("other-{k}")})
            } else {
                json!({"value": format!("v{k}")})
            };
            cs.put_node(claim(object, k));
        }
        i += per;
        t += 1;
        s.commit(c, &BranchName::main(), None, cs, meta(t))
            .await
            .unwrap();
    }
}

fn buffers(plan: &[String]) -> u64 {
    plan.iter()
        .find(|l| l.trim_start().starts_with("Buffers:"))
        .map(|l| {
            l.split(|ch: char| !ch.is_ascii_digit())
                .filter_map(|w| w.parse::<u64>().ok())
                .sum()
        })
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_nested_probe_uses_the_index_and_its_cost_follows_the_matches() {
    let Some(db) = common::test_db("the_nested_probe_uses_the_index").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    // 10 claims name the node as object (8 plainly, 2 in a list), one more has it as a value.
    let mut cs = ChangeSet::new();
    for i in 0..8 {
        cs.put_node(claim(json!({"node": "the-node"}), i));
    }
    for i in 8..10 {
        cs.put_node(claim(json!({"node": ["the-node", "x"]}), i));
    }
    cs.put_node(claim(json!({"value": {"node": "the-node"}}), 10));
    s.commit(&c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    seed(&s, &c, 0, 5_000, 1_000).await;
    sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();

    let ty = TypeName::new("Claim");
    let path = ["object", "node"];
    let ask = json!("the-node");
    let time = |s: &ko_store_pg::PgStore, c: &ko_kernel::TenantCtx| {
        let (s, c, ty, ask) = (s.clone(), c.clone(), ty.clone(), ask.clone());
        async move {
            let mut v = Vec::new();
            for _ in 0..25 {
                let t = Instant::now();
                let got = s
                    .nodes_by_prop_path(&c, &Ref::main(), &ty, &path, &ask)
                    .await
                    .unwrap();
                v.push(t.elapsed());
                assert_eq!(got.len(), 10);
            }
            v.sort();
            v[v.len() / 2]
        }
    };
    let small_t = time(&s, &c).await;
    let small_buffers = buffers(
        &s.explain_nodes_by_prop_path(&c, &Ref::main(), &ty, &path, &ask, false)
            .await
            .unwrap(),
    );
    seed(&s, &c, 5_000, 50_000, 5_000).await;
    sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();
    let big_t = time(&s, &c).await;
    let plan = s
        .explain_nodes_by_prop_path(&c, &Ref::main(), &ty, &path, &ask, false)
        .await
        .unwrap();
    let generic = s
        .explain_nodes_by_prop_path(&c, &Ref::main(), &ty, &path, &ask, true)
        .await
        .unwrap();
    let big_buffers = buffers(&plan);
    println!(
        "EXPLAIN (custom plan, 50,000 claims, 10 matches on object.node):\n{}",
        plan.join("\n")
    );
    println!("EXPLAIN (generic plan):\n{}", generic.join("\n"));
    println!(
        "median of 25: {small_t:?} with 5,000 non-matching nodes, {big_t:?} with 50,000; shared buffers {small_buffers} and {big_buffers}"
    );
    for p in [&plan, &generic] {
        let text = p.join("\n");
        assert!(
            text.contains("Bitmap Index Scan") || text.contains("Index Scan"),
            "{text}"
        );
        assert!(text.contains("props"), "the index on props is read: {text}");
        assert!(!text.contains("Seq Scan"), "no sequential scan: {text}");
    }
    assert!(
        big_buffers <= small_buffers * 3 / 2 + 20,
        "buffers grew with the tenant: {small_buffers} -> {big_buffers}"
    );
    assert!(
        big_t < small_t * 4 + Duration::from_millis(20),
        "time grew with the tenant: {small_t:?} -> {big_t:?}"
    );
    db.cleanup().await;
}
