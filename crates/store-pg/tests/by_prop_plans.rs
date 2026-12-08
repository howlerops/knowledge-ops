//! Spec 0149: the by-property read costs what it matches, under any plan. The exact statement
//! text the store runs (`statement_text`) is explained with ANALYZE and BUFFERS in four
//! settings: a custom plan and `plan_cache_mode = force_generic_plan` (the plan a reused
//! prepared statement ends up with), each with and without statistics, at 5,000 and at 20,000
//! claims (a tenant four times the size) with the same 10 matches. "Rows" are the rows every
//! scan of the plan produced (plus the rows its filters removed), times loops; "buffers" are
//! shared hit + read of the whole plan. Without statistics: autovacuum is off on the tables of
//! the test and nothing runs `ANALYZE`, which the test checks (`reltuples` is -1).
//! Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

mod common;

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Ref, Store};
use serde_json::{Value, json};
use sqlx::Row;

use common::{ctx, meta};

fn claim(object: Value, k: usize) -> Node {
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

fn source(k: usize) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Source"),
        props: [("title".to_owned(), json!(format!("source {k}")))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

/// Claims `from..to`, in commits of `per` claims, a Source for every fifth claim.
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
            let object = if k % 2 == 0 {
                json!({"node": format!("other-{k}")})
            } else {
                json!({"value": format!("v{k}")})
            };
            cs.put_node(claim(object, k));
            if k % 5 == 0 {
                cs.put_node(source(k));
            }
        }
        i += per;
        t += 1;
        s.commit(c, &BranchName::main(), None, cs, meta(t))
            .await
            .unwrap();
    }
}

/// 10 claims that match `subject = "the-subject"` (8 plain, 2 in a list) and `object.node =
/// "the-node"`, in the first commit.
async fn seed_matches(s: &ko_store_pg::PgStore, c: &ko_kernel::TenantCtx) {
    let mut cs = ChangeSet::new();
    for i in 0..8 {
        let mut n = claim(json!({"node": "the-node"}), i);
        n.props.insert("subject".into(), json!("the-subject"));
        cs.put_node(n);
    }
    for i in 8..10 {
        let mut n = claim(json!({"node": ["the-node", "x"]}), i);
        n.props
            .insert("subject".into(), json!(["the-subject", "y"]));
        cs.put_node(n);
    }
    s.commit(c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
}

#[derive(Debug, Clone, Copy)]
struct Cost {
    buffers: u64,
    rows: u64,
    seq_scans: u64,
}

/// Scans of the plan (JSON): rows each produced (plus rows removed by a filter), times loops.
fn walk(node: &Value, rows: &mut u64, seq: &mut u64) {
    if node.get("Relation Name").is_some() {
        let n = |k: &str| node.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let per =
            n("Actual Rows") + n("Rows Removed by Filter") + n("Rows Removed by Index Recheck");
        *rows += (per * n("Actual Loops")) as u64;
        if node.get("Node Type").and_then(Value::as_str) == Some("Seq Scan") {
            *seq += 1;
        }
    }
    if let Some(ch) = node.get("Plans").and_then(Value::as_array) {
        for c in ch {
            walk(c, rows, seq);
        }
    }
}

fn cost_of(plan: &Value) -> Cost {
    let root = &plan[0]["Plan"];
    let n = |k: &str| root.get(k).and_then(Value::as_u64).unwrap_or(0);
    let (mut rows, mut seq_scans) = (0, 0);
    walk(root, &mut rows, &mut seq_scans);
    Cost {
        buffers: n("Shared Hit Blocks") + n("Shared Read Blocks"),
        rows,
        seq_scans,
    }
}

fn lit_array(v: &[i64]) -> String {
    format!(
        "'{{{}}}'::bigint[]",
        v.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
    )
}

fn lit_json(v: &Value) -> String {
    format!("'{}'::jsonb", v.to_string().replace('\'', "''"))
}

/// EXPLAIN (ANALYZE, BUFFERS) of a statement of the store with these literal parameters, on one
/// connection: `generic` prepares it with the parameter types `types` and forces the generic
/// plan (what a reused prepared statement runs after a few executions); otherwise the plan is
/// made for the values. Rolled back.
async fn explain(
    pool: &sqlx::PgPool,
    stmt: &str,
    types: &str,
    params: &[String],
    generic: bool,
) -> (Cost, String) {
    let mut conn = pool.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    let text = if generic {
        sqlx::raw_sql("SET LOCAL plan_cache_mode = force_generic_plan")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "PREPARE p ({types}) AS {stmt}"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        format!(
            "EXPLAIN (ANALYZE, BUFFERS, TIMING OFF, FORMAT JSON) EXECUTE p({})",
            params.join(", ")
        )
    } else {
        let mut body = stmt.to_owned();
        for i in (0..params.len()).rev() {
            body = body.replace(&format!("${}", i + 1), &params[i]);
        }
        format!("EXPLAIN (ANALYZE, BUFFERS, TIMING OFF, FORMAT JSON) {body}")
    };
    let row = sqlx::raw_sql(sqlx::AssertSqlSafe(text))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let json: Value = row.try_get(0).unwrap();
    if generic {
        sqlx::raw_sql("DEALLOCATE p")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.rollback().await.unwrap();
    fn names(n: &Value, out: &mut Vec<String>) {
        if let Some(t) = n.get("Node Type").and_then(Value::as_str) {
            let rel = n
                .get("Index Name")
                .or_else(|| n.get("Relation Name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            out.push(format!("{t} {rel}"));
        }
        for c in n
            .get("Plans")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            names(c, out);
        }
    }
    let mut v = Vec::new();
    names(&json[0]["Plan"], &mut v);
    (cost_of(&json), v.join(" > "))
}

/// What is probed: by-property values (`key` path, one value that 10 claims have) for the
/// statement `by_prop`, or the ids of those claims for `get_nodes`.
#[derive(Clone, Copy)]
enum Probe {
    Subject,
    ObjectNode,
    GetNodes,
}

const SMALL: usize = 5_000;
const BIG: usize = 20_000;

struct Run {
    /// (generic, claims, cost) in order.
    rows: Vec<(bool, usize, Cost)>,
}

/// A tenant of `SMALL` claims (10 of them match), measured; grown to `BIG` claims and
/// measured again; with or without `ANALYZE` before each measurement.
async fn grow_and_measure(test: &str, analyze: bool, probe: Probe, settings: &[bool]) -> Run {
    let Some(db) = common::test_db(test).await else {
        return Run { rows: vec![] };
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let part = format!("node_text_{}", c.tenant().as_uuid().simple());
    if !analyze {
        for t in ["node_versions", part.as_str()] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {t} SET (autovacuum_enabled = false)"
            )))
            .execute(&db.pool)
            .await
            .unwrap();
        }
    }
    seed_matches(&s, &c).await;
    let ty = TypeName::new("Claim");
    let mut out = Vec::new();
    for (from, to) in [(0, SMALL), (SMALL, BIG)] {
        seed(&s, &c, from, to, 2_500).await;
        if analyze {
            sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();
        } else {
            for t in ["node_versions", part.as_str()] {
                let n: f32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT reltuples FROM pg_class WHERE oid = '{t}'::regclass"
                )))
                .fetch_one(&db.pool)
                .await
                .unwrap();
                assert!(
                    n < 0.0,
                    "{t} was analysed (reltuples {n}): the setting is not 'without statistics'"
                );
            }
        }
        let h = s.lineage(&c, &Ref::main()).await.unwrap();
        let tenant = format!("'{}'::uuid", c.tenant().as_uuid());
        let (name, types, params) = match probe {
            Probe::Subject | Probe::ObjectNode => {
                let (exact, in_array) = match probe {
                    Probe::Subject => (
                        json!({"subject": "the-subject"}),
                        json!({"subject": ["the-subject"]}),
                    ),
                    _ => (
                        json!({"object": {"node": "the-node"}}),
                        json!({"object": {"node": ["the-node"]}}),
                    ),
                };
                // The answer of the real call is the 10 claims, whatever the plan.
                let got = match probe {
                    Probe::Subject => s
                        .nodes_by_prop(&c, &Ref::main(), &ty, "subject", &json!("the-subject"))
                        .await
                        .unwrap(),
                    _ => s
                        .nodes_by_prop_path(
                            &c,
                            &Ref::main(),
                            &ty,
                            &["object", "node"],
                            &json!("the-node"),
                        )
                        .await
                        .unwrap(),
                };
                assert_eq!(got.len(), 10);
                (
                    "by_prop",
                    "uuid, text, bigint[], bigint[], jsonb, jsonb",
                    vec![
                        tenant,
                        "'Claim'".to_owned(),
                        lit_array(&h.lines),
                        lit_array(&h.maxs),
                        lit_json(&exact),
                        lit_json(&in_array),
                    ],
                )
            }
            Probe::GetNodes => {
                let got = s
                    .nodes_by_prop(&c, &Ref::main(), &ty, "subject", &json!("the-subject"))
                    .await
                    .unwrap();
                assert_eq!(got.len(), 10);
                let ids: Vec<String> = got.iter().map(|n| n.id.as_uuid().to_string()).collect();
                (
                    "get_nodes",
                    "uuid, uuid[], bigint[], bigint[]",
                    vec![
                        tenant,
                        format!("'{{{}}}'::uuid[]", ids.join(",")),
                        lit_array(&h.lines),
                        lit_array(&h.maxs),
                    ],
                )
            }
        };
        let stmt = ko_store_pg::statement_text(name, c.tenant().as_uuid()).unwrap();
        for &generic in settings {
            let (cost, plan) = explain(&db.pool, &stmt, types, &params, generic).await;
            println!(
                "{name}: analyze={analyze} generic={generic} claims={to}: buffers {} rows {} seq scans {} | {plan}",
                cost.buffers, cost.rows, cost.seq_scans
            );
            out.push((generic, to, cost));
        }
    }
    db.cleanup().await;
    Run { rows: out }
}

/// For each plan mode measured: no sequential scan; cost small in itself (10 matches) and the
/// same within a small constant factor when the tenant is four times the size.
fn check(label: &str, run: &Run) {
    if run.rows.is_empty() {
        return;
    }
    for &(generic, claims, c) in &run.rows {
        assert_eq!(c.seq_scans, 0, "{label} generic={generic} {claims}: {c:?}");
        assert!(
            c.buffers <= 150 && c.rows <= 150,
            "{label} generic={generic} at {claims} claims reads more than its 10 matches need: {c:?}"
        );
    }
    for generic in [false, true] {
        let at = |n: usize| run.rows.iter().find(|r| r.0 == generic && r.1 == n);
        let (Some(small), Some(big)) = (at(SMALL), at(BIG)) else {
            continue;
        };
        assert!(
            big.2.buffers <= small.2.buffers * 3 / 2 + 20,
            "{label} generic={generic}: buffers grew with the tenant: {:?} -> {:?}",
            small.2,
            big.2
        );
        assert!(
            big.2.rows <= small.2.rows * 3 / 2 + 20,
            "{label} generic={generic}: rows grew with the tenant: {:?} -> {:?}",
            small.2,
            big.2
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cost_follows_the_matches_under_a_generic_plan() {
    // The generic plan with and without statistics, for the by-property read and `get_nodes`.
    for analyze in [true, false] {
        for probe in [Probe::Subject, Probe::GetNodes] {
            let run = grow_and_measure(
                "cost_follows_the_matches_under_a_generic_plan",
                analyze,
                probe,
                &[true],
            )
            .await;
            check(&format!("analyze={analyze}"), &run);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cost_follows_the_matches_without_statistics() {
    // No `ANALYZE` has run: the custom plan and the generic plan.
    for probe in [Probe::Subject, Probe::GetNodes] {
        let run = grow_and_measure(
            "cost_follows_the_matches_without_statistics",
            false,
            probe,
            &[false, true],
        )
        .await;
        check("no statistics", &run);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cost_follows_the_matches_for_a_nested_path() {
    // `nodes_by_prop_path` on `object.node`: all four settings.
    for analyze in [false, true] {
        let run = grow_and_measure(
            "cost_follows_the_matches_for_a_nested_path",
            analyze,
            Probe::ObjectNode,
            &[false, true],
        )
        .await;
        check(&format!("nested, analyze={analyze}"), &run);
    }
}
