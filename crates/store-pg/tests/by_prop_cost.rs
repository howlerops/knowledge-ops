//! Spec 0160: the by-property read costs per call what it did before spec 0157.
//!
//! * The statement a read starts with (`by_prop_narrow`) has the plan of the statement before
//!   0157 (`by_prop_pre0157`, kept for this comparison): no more plan nodes, no more buffers, in a
//!   custom and a generic plan, with and without statistics, on the shape of the load tenant (a
//!   claim's subject named by claims and by a few versions of other types).
//! * A (type, key) whose value is named by many versions of other types (`Memory` by `person`) is
//!   switched to the typed statement (`by_prop`) by the first read, and then costs what the
//!   memories cost, as in 0157's tests, at two sizes of the other types.
//! * Whatever the statement, the rows are the same: the three statements and the type listing
//!   agree at several refs, after updates, deletions, type changes, a branch and a version whose
//!   `ty` is NULL.
//! * `migrate` on a database made by 0157 replaces its typed index (and its statistics, which
//!   copied text); a graph made later gets the index without statistics.
//!
//! Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_pg::PgStore;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use common::{ctx, meta};

fn node(ty: &str, props: Vec<(&str, Value)>) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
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

/// What a plan did: shared buffers (hit + read) of the whole plan, and the number of its nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    buffers: u64,
    nodes: u64,
    seq_scans: u64,
}

fn count_nodes(n: &Value, out: &mut Plan) {
    if n.get("Node Type").is_some() {
        out.nodes += 1;
    }
    if n.get("Node Type").and_then(Value::as_str) == Some("Seq Scan") {
        out.seq_scans += 1;
    }
    for c in n
        .get("Plans")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        count_nodes(c, out);
    }
}

/// EXPLAIN (ANALYZE, BUFFERS) of `stmt` with these literal parameters on one connection; with
/// `generic` the statement is prepared and the generic plan forced (what a reused prepared
/// statement may run). Rolled back.
async fn explain(pool: &PgPool, stmt: &str, params: &[String], generic: bool) -> Plan {
    let mut conn = pool.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    let text = if generic {
        sqlx::raw_sql("SET LOCAL plan_cache_mode = force_generic_plan")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "PREPARE p (uuid, text, bigint[], bigint[], jsonb, jsonb) AS {stmt}"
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
        // A prepared statement outlives the rollback.
        sqlx::raw_sql("DEALLOCATE p")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.rollback().await.unwrap();
    let root = &json[0]["Plan"];
    let n = |k: &str| root.get(k).and_then(Value::as_u64).unwrap_or(0);
    let mut plan = Plan {
        buffers: n("Shared Hit Blocks") + n("Shared Read Blocks"),
        nodes: 0,
        seq_scans: 0,
    };
    count_nodes(root, &mut plan);
    plan
}

/// The six parameters of a by-property statement for `ty`, the lineage of `at`, `key` = `value`.
async fn params(
    s: &PgStore,
    c: &TenantCtx,
    at: &Ref,
    ty: &str,
    key: &str,
    value: &Value,
) -> Vec<String> {
    let h = s.lineage(c, at).await.unwrap();
    vec![
        format!("'{}'::uuid", c.tenant().as_uuid()),
        format!("'{ty}'"),
        lit_array(&h.lines),
        lit_array(&h.maxs),
        lit_json(&json!({ key: value })),
        lit_json(&json!({ key: [value] })),
    ]
}

/// The node ids a statement returns (rows with no `node_id` are candidates it rejected).
async fn run(
    pool: &PgPool,
    s: &PgStore,
    c: &TenantCtx,
    stmt: &str,
    at: &Ref,
    (ty, key, value): (&str, &str, &Value),
) -> BTreeSet<Uuid> {
    let h = s.lineage(c, at).await.unwrap();
    let rows = sqlx::query(sqlx::AssertSqlSafe(stmt.to_owned()))
        .bind(c.tenant().as_uuid())
        .bind(ty)
        .bind(&h.lines)
        .bind(&h.maxs)
        .bind(json!({ key: value }))
        .bind(json!({ key: [value] }))
        .fetch_all(pool)
        .await
        .unwrap();
    rows.iter()
        .filter_map(|r| r.try_get::<Option<Uuid>, _>("node_id").unwrap())
        .collect()
}

async fn commit(s: &PgStore, c: &TenantCtx, cs: ChangeSet, t: i64) {
    s.commit(c, &BranchName::main(), None, cs, meta(t))
        .await
        .unwrap();
}

/// The load tenant's shape: `claims` claims over `subjects` subjects (the first one gets 18 more),
/// a Belief naming every fifth subject, Sources, and a second version of every tenth claim.
async fn seed_narrow(s: &PgStore, c: &TenantCtx, claims: usize, subjects: usize) {
    let mut t = 1;
    let mut cs = ChangeSet::new();
    let mut ids = Vec::new();
    for k in 0..claims {
        let n = node(
            "Claim",
            vec![
                ("subject", json!(format!("subject-{}", k % subjects))),
                ("statement", json!(format!("claim {k}"))),
                (
                    "object",
                    json!({"node": format!("subject-{}", (k * 7) % subjects)}),
                ),
            ],
        );
        ids.push((n.id, k % subjects));
        cs.put_node(n);
        if cs.changes.len() >= 1_000 {
            commit(s, c, std::mem::take(&mut cs), t).await;
            t += 1;
        }
    }
    for k in 0..18 {
        cs.put_node(node(
            "Claim",
            vec![
                ("subject", json!("subject-0")),
                ("statement", json!(format!("extra {k}"))),
            ],
        ));
    }
    for k in 0..subjects / 5 {
        cs.put_node(node(
            "Belief",
            vec![
                ("subject", json!(format!("subject-{}", k * 5))),
                ("text", json!("b")),
            ],
        ));
    }
    for k in 0..claims / 2 {
        cs.put_node(node(
            "Source",
            vec![("title", json!(format!("source {k}")))],
        ));
    }
    commit(s, c, std::mem::take(&mut cs), t).await;
    t += 1;
    for (id, subj) in ids.iter().step_by(10) {
        let mut n = node(
            "Claim",
            vec![
                ("subject", json!(format!("subject-{subj}"))),
                ("statement", json!("revised")),
            ],
        );
        n.id = *id;
        cs.put_node(n);
    }
    commit(s, c, cs, t).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_narrow_statement_has_the_plan_of_the_statement_before_0157() {
    for analyze in [false, true] {
        let Some(db) = common::test_db("the_narrow_statement_has_the_plan").await else {
            return;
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
        seed_narrow(&s, &c, 6_000, 120).await;
        if analyze {
            db.analyze_own().await;
        }
        let old = ko_store_pg::statement_text("by_prop_pre0157", c.tenant().as_uuid()).unwrap();
        let narrow = ko_store_pg::statement_text("by_prop_narrow", c.tenant().as_uuid()).unwrap();
        // The most claimed subject (68 claims, a Belief too), an ordinary one, a nested path.
        for (key, value) in [
            ("subject", json!("subject-0")),
            ("subject", json!("subject-37")),
        ] {
            let p = params(&s, &c, &Ref::main(), "Claim", key, &value).await;
            for generic in [false, true] {
                // The first run of a statement on fresh data sets hint bits and prunes pages
                // (a few buffers more or less): measure the second.
                for text in [&old, &narrow] {
                    explain(&db.pool, text, &p, generic).await;
                }
                // Buffer counts still move by a few with hint bits and pruning that other sessions
                // on the shared server cause (spec 0215: "785 against 782"): take the least of
                // three interleaved measurements of each, the statement's own cost.
                let mut before = explain(&db.pool, &old, &p, generic).await;
                let mut after = explain(&db.pool, &narrow, &p, generic).await;
                for _ in 0..2 {
                    let b = explain(&db.pool, &old, &p, generic).await;
                    let a = explain(&db.pool, &narrow, &p, generic).await;
                    if b.buffers < before.buffers {
                        before = b;
                    }
                    if a.buffers < after.buffers {
                        after = a;
                    }
                }
                println!(
                    "analyze={analyze} generic={generic} {key}={value}: before 0157 {before:?}, narrow {after:?}"
                );
                assert_eq!(after.seq_scans, 0, "{after:?}");
                assert!(
                    after.nodes <= before.nodes,
                    "more plan nodes than before 0157: {after:?} against {before:?}"
                );
                assert!(
                    after.buffers <= before.buffers,
                    "more buffers than before 0157: {after:?} against {before:?}"
                );
            }
            // The same rows.
            let a = run(&db.pool, &s, &c, &old, &Ref::main(), ("Claim", key, &value)).await;
            let b = run(
                &db.pool,
                &s,
                &c,
                &narrow,
                &Ref::main(),
                ("Claim", key, &value),
            )
            .await;
            assert_eq!(a, b);
            assert!(a.len() >= 50, "{}", a.len());
        }
        db.cleanup().await;
    }
}

/// Every statement returns the same rows as the type listing, at several refs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_three_statements_return_the_same_rows_at_every_ref() {
    let Some(db) = common::test_db("the_three_statements_return_the_same_rows").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let mut cs = ChangeSet::new();
    let mut claims = Vec::new();
    for i in 0..12 {
        let subject = if i % 4 == 3 {
            json!(["s", "y"])
        } else {
            json!("s")
        };
        let n = node("Claim", vec![("subject", subject), ("n", json!(i))]);
        claims.push(n.id);
        cs.put_node(n);
    }
    for i in 0..5 {
        cs.put_node(node(
            "Belief",
            vec![("subject", json!("s")), ("n", json!(i))],
        ));
        cs.put_node(node(
            "Memory",
            vec![("subject", json!("s")), ("n", json!(i))],
        ));
    }
    cs.put_node(node("Claim", vec![("subject", json!("other"))]));
    let at1 = Ref::Commit(
        s.commit(&c, &BranchName::main(), None, cs, meta(1))
            .await
            .unwrap()
            .id,
    );

    // Commit 2: a claim changes subject, one is deleted, one becomes a Belief, a new Memory.
    let mut cs = ChangeSet::new();
    let mut moved = node("Claim", vec![("subject", json!("t"))]);
    moved.id = claims[0];
    cs.put_node(moved);
    cs.delete_node(claims[1]);
    let mut changed = node("Belief", vec![("subject", json!("s"))]);
    changed.id = claims[2];
    cs.put_node(changed);
    cs.put_node(node(
        "Memory",
        vec![("subject", json!("s")), ("n", json!(99))],
    ));
    let at2 = Ref::Commit(
        s.commit(&c, &BranchName::main(), None, cs, meta(3))
            .await
            .unwrap()
            .id,
    );

    // A branch from commit 1 with its own changes.
    let side = BranchName::new("side").unwrap();
    s.create_branch(&c, &side, &at1).await.unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(node(
        "Claim",
        vec![("subject", json!("s")), ("side", json!(true))],
    ));
    let mut gone = node("Claim", vec![("subject", json!("s"))]);
    gone.id = claims[4];
    cs.delete_node(gone.id);
    s.commit(&c, &side, None, cs, meta(4)).await.unwrap();

    // A version written without a type (a build from before the column, after the backfill).
    sqlx::query("UPDATE node_text SET ty = NULL WHERE node_id = $1")
        .bind(claims[5].as_uuid())
        .execute(&db.pool)
        .await
        .unwrap();

    let t = c.tenant().as_uuid();
    let texts = [
        (
            "pre0157",
            ko_store_pg::statement_text("by_prop_pre0157", t).unwrap(),
        ),
        (
            "narrow",
            ko_store_pg::statement_text("by_prop_narrow", t).unwrap(),
        ),
        ("wide", ko_store_pg::statement_text("by_prop", t).unwrap()),
    ];
    let refs = [
        ("commit 1", at1),
        ("commit 2", at2),
        ("main", Ref::main()),
        ("side", Ref::Branch(side)),
    ];
    let mut nonempty = 0;
    for (name, at) in &refs {
        for ty in ["Claim", "Belief", "Memory", "Source"] {
            for value in [json!("s"), json!("t"), json!("y"), json!("nobody")] {
                let listed: BTreeSet<Uuid> = s
                    .nodes_by_type(&c, at, &TypeName::new(ty))
                    .await
                    .unwrap()
                    .into_iter()
                    .filter(|n| ko_store::prop_matches(&n.props, "subject", &value))
                    .map(|n| n.id.as_uuid())
                    .collect();
                for (label, text) in &texts {
                    let got = run(&db.pool, &s, &c, text, at, (ty, "subject", &value)).await;
                    assert_eq!(got, listed, "{label} at {name}: {ty} subject = {value}");
                }
                // And the store, whichever statement it picks.
                let by_store: BTreeSet<Uuid> = s
                    .nodes_by_prop(&c, at, &TypeName::new(ty), "subject", &value)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|n| n.id.as_uuid())
                    .collect();
                assert_eq!(by_store, listed, "store at {name}: {ty} subject = {value}");
                nonempty += usize::from(!listed.is_empty());
            }
        }
    }
    assert!(nonempty >= 10, "the comparison saw rows: {nonempty}");
    db.cleanup().await;
}

/// 30 Memory nodes of person `p1` (three versions each), `others` versions of other types that
/// name `p1`.
async fn seed_person(s: &PgStore, c: &TenantCtx, others: usize, from: usize) -> usize {
    let mut t = 1_000 + from as i64;
    if from == 0 {
        let mut cs = ChangeSet::new();
        let mut ids = Vec::new();
        for i in 0..30 {
            let n = node(
                "Memory",
                vec![("person", json!("p1")), ("text", json!(format!("m{i}")))],
            );
            ids.push(n.id);
            cs.put_node(n);
        }
        for i in 0..100 {
            cs.put_node(node(
                "Memory",
                vec![
                    ("person", json!(format!("p-other-{i}"))),
                    ("text", json!("x")),
                ],
            ));
        }
        commit(s, c, cs, 1).await;
        for round in 0..2 {
            let mut cs = ChangeSet::new();
            for (i, id) in ids.iter().enumerate() {
                let mut n = node(
                    "Memory",
                    vec![
                        ("person", json!("p1")),
                        ("text", json!(format!("m{i} v{round}"))),
                    ],
                );
                n.id = *id;
                cs.put_node(n);
            }
            commit(s, c, cs, 2 + round).await;
        }
    }
    let kinds = ["Turn", "Claim", "Thread", "Source"];
    let mut cs = ChangeSet::new();
    for k in from..others {
        cs.put_node(node(
            kinds[k % 4],
            vec![
                ("person", json!("p1")),
                ("statement", json!(format!("f{k}"))),
            ],
        ));
        if cs.changes.len() >= 2_500 {
            commit(s, c, std::mem::take(&mut cs), t).await;
            t += 1;
        }
    }
    if !cs.changes.is_empty() {
        commit(s, c, cs, t).await;
    }
    others
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wide_value_is_switched_to_the_typed_statement_and_stays_bounded() {
    let Some(db) = common::test_db("a_wide_value_is_switched").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let memory = TypeName::new("Memory");
    let claim = TypeName::new("Claim");
    let mut done = seed_person(&s, &c, 1_000, 0).await;
    let mut seen: Vec<(usize, u64, u64)> = Vec::new();
    for others in [1_000, 8_000] {
        if others > done {
            done = seed_person(&s, &c, others, done).await;
        }
        db.analyze_own().await;
        // The first read of a (type, key) is on the narrow statement; it sees that the value is
        // named by many other versions, and the next reads use the typed one.
        if others == 1_000 {
            assert_eq!(s.by_prop_statement(&c, &memory, &["person"]), "narrow");
        }
        let got = s
            .nodes_by_prop(&c, &Ref::main(), &memory, "person", &json!("p1"))
            .await
            .unwrap();
        assert_eq!(got.len(), 30);
        assert_eq!(s.by_prop_statement(&c, &memory, &["person"]), "wide");
        // Other keys and types of the tenant stay narrow.
        assert_eq!(s.by_prop_statement(&c, &claim, &["person"]), "narrow");
        assert_eq!(s.by_prop_statement(&c, &memory, &["text"]), "narrow");
        let again = s
            .nodes_by_prop(&c, &Ref::main(), &memory, "person", &json!("p1"))
            .await
            .unwrap();
        assert_eq!(again.len(), 30);
        // The plan of the next read is the typed statement's, and it does not follow the other types.
        let custom = s
            .explain_nodes_by_prop(&c, &Ref::main(), &memory, "person", &json!("p1"), false)
            .await
            .unwrap()
            .join("\n");
        assert!(
            !custom.contains("props_idx") && !custom.contains("Seq Scan"),
            "{custom}"
        );
        let wide = ko_store_pg::statement_text("by_prop", c.tenant().as_uuid()).unwrap();
        let p = params(&s, &c, &Ref::main(), "Memory", "person", &json!("p1")).await;
        for generic in [false, true] {
            let plan = explain(&db.pool, &wide, &p, generic).await;
            println!("memories by person, {others} other versions, generic={generic}: {plan:?}");
            assert_eq!(plan.seq_scans, 0);
            seen.push((others, plan.buffers, u64::from(generic)));
        }
    }
    for generic in [0, 1] {
        let at = |n: usize| seen.iter().find(|r| r.0 == n && r.2 == generic).unwrap().1;
        let (small, big) = (at(1_000), at(8_000));
        assert!(
            big <= small * 3 / 2 + 20,
            "generic={generic}: buffers grew with the other types: {small} -> {big}"
        );
    }
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_narrow_value_stays_on_the_narrow_statement_and_an_expired_mark_is_a_trial() {
    let Some(db) = common::test_db("a_narrow_value_stays_narrow").await else {
        return;
    };
    let s = PgStore::from_pool(db.pool.clone()).with_wide_ttl(Duration::ZERO);
    s.migrate().await.unwrap();
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    seed_narrow(&s, &c, 2_000, 40).await;
    let claim = TypeName::new("Claim");
    for _ in 0..3 {
        let got = s
            .nodes_by_prop(&c, &Ref::main(), &claim, "subject", &json!("subject-0"))
            .await
            .unwrap();
        assert_eq!(got.len(), 50 + 18);
        assert_eq!(s.by_prop_statement(&c, &claim, &["subject"]), "narrow");
    }
    // With a mark that expires at once every call is a trial on the narrow statement, wide
    // values included, and the answer is the same.
    seed_person(&s, &c, 1_000, 0).await;
    let memory = TypeName::new("Memory");
    for _ in 0..3 {
        let got = s
            .nodes_by_prop(&c, &Ref::main(), &memory, "person", &json!("p1"))
            .await
            .unwrap();
        assert_eq!(got.len(), 30);
        assert_eq!(s.by_prop_statement(&c, &memory, &["person"]), "narrow");
    }
    db.cleanup().await;
}

// ---- the index: migration from 0157 and statistics -----------------------------------------

async fn typed_indexes(pool: &PgPool) -> Vec<(String, bool)> {
    // Only this test's own schema is read before pg_get_indexdef runs: other tests drop their
    // schemas at the same time, and pg_get_indexdef on a dropped index fails (seen in CI).
    sqlx::query_as(
        "WITH mine AS MATERIALIZED ( \
           SELECT c.relname::text AS relname, x.indisvalid, x.indexrelid FROM pg_index x \
             JOIN pg_class c ON c.oid = x.indexrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
           WHERE n.nspname = current_schema()) \
         SELECT relname, indisvalid FROM mine \
         WHERE pg_get_indexdef(indexrelid) LIKE '%node_text_key(%' \
            OR pg_get_indexdef(indexrelid) LIKE '%jsonb_set(%'",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn statistics_rows(pool: &PgPool, like: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stats s WHERE s.schemaname = current_schema() AND s.tablename LIKE $1",
    )
    .bind(like)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Puts the typed index of spec 0157 where the current one is: over `node_text_key(ty, props)`,
/// named `node_text_typed`, its partition index named `{partition}_typed`, as 0157's `migrate` made it.
async fn make_it_0157(pool: &PgPool, part: &str) {
    for sql in [
        "DROP INDEX node_text_typed".to_owned(),
        "CREATE INDEX node_text_typed ON ONLY node_text USING gin ((node_text_key(ty, props)) jsonb_path_ops) WITH (fastupdate = off)".to_owned(),
        format!("CREATE INDEX {part}_typed ON {part} USING gin ((node_text_key(ty, props)) jsonb_path_ops) WITH (fastupdate = off)"),
        format!("ALTER INDEX node_text_typed ATTACH PARTITION {part}_typed"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_replaces_the_typed_index_of_0157_and_its_statistics() {
    let Some(db) = common::test_db("migrate_replaces_the_typed_index").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let part = format!("node_text_{}", c.tenant().as_uuid().simple());
    seed_narrow(&s, &c, 3_000, 60).await;
    seed_person(&s, &c, 1_000, 0).await;
    make_it_0157(&db.pool, &part).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {part}")))
        .execute(&db.pool)
        .await
        .unwrap();
    // The state 0157 left: a typed index over the function, and statistics on its expression.
    let before = typed_indexes(&db.pool).await;
    assert_eq!(before.len(), 2, "{before:?}");
    assert!(
        statistics_rows(&db.pool, &format!("{part}_typed")).await > 0,
        "the expression index has statistics (a most-common-values list of text)"
    );
    let memory = TypeName::new("Memory");
    let claim = TypeName::new("Claim");
    let ask = json!("subject-0");
    let want_claims = s
        .nodes_by_prop(&c, &Ref::main(), &claim, "subject", &ask)
        .await
        .unwrap()
        .len();
    assert!(want_claims > 0);

    s.migrate().await.unwrap();
    let after = typed_indexes(&db.pool).await;
    assert_eq!(after.len(), 2, "the parent and the partition: {after:?}");
    assert!(after.iter().all(|(_, valid)| *valid), "{after:?}");
    assert!(
        !after.iter().any(|(n, _)| n.contains("old0157")),
        "the old index is gone: {after:?}"
    );
    let def: Vec<String> = sqlx::query_scalar(
        "SELECT pg_get_indexdef(x.indexrelid) FROM pg_index x WHERE x.indrelid = $1::regclass AND x.indisvalid \
           AND pg_get_indexdef(x.indexrelid) LIKE '%jsonb_set(%'",
    )
    .bind(&part)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(def.len(), 1, "{def:?}");
    assert_eq!(
        statistics_rows(&db.pool, &format!("{part}%")).await,
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stats s WHERE s.schemaname = current_schema() AND s.tablename = $1"
        )
        .bind(&part)
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        "no index of the partition has statistics, only the table's columns"
    );
    sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {part}")))
        .execute(&db.pool)
        .await
        .unwrap();
    let index_stats: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stats s JOIN pg_class c ON c.relname = s.tablename AND c.relkind = 'i' \
         WHERE s.schemaname = current_schema()",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        index_stats, 0,
        "no index has statistics, also after ANALYZE"
    );

    // The reads are right, on both statements.
    assert_eq!(
        s.nodes_by_prop(&c, &Ref::main(), &claim, "subject", &ask)
            .await
            .unwrap()
            .len(),
        want_claims
    );
    assert_eq!(
        s.nodes_by_prop(&c, &Ref::main(), &memory, "person", &json!("p1"))
            .await
            .unwrap()
            .len(),
        30
    );
    assert_eq!(s.by_prop_statement(&c, &memory, &["person"]), "wide");

    // Again: nothing to do.
    s.migrate().await.unwrap();
    assert_eq!(typed_indexes(&db.pool).await.len(), 2);
    db.cleanup().await;
}

/// A drop that did not finish (an old index and the new one both valid, as after a `migrate`
/// that could not lock the partitions) is finished by the next `migrate`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_finishes_the_drop_of_an_old_index_left_beside_the_new() {
    let Some(db) = common::test_db("migrate_finishes_the_drop").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let part = format!("node_text_{}", c.tenant().as_uuid().simple());
    seed_narrow(&s, &c, 500, 20).await;
    for sql in [
        "CREATE INDEX node_text_old0157_9 ON ONLY node_text USING gin ((node_text_key(ty, props)) jsonb_path_ops) WITH (fastupdate = off)".to_owned(),
        format!("CREATE INDEX {part}_old0157_9 ON {part} USING gin ((node_text_key(ty, props)) jsonb_path_ops) WITH (fastupdate = off)"),
        format!("ALTER INDEX node_text_old0157_9 ATTACH PARTITION {part}_old0157_9"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&db.pool).await.unwrap();
    }
    assert_eq!(typed_indexes(&db.pool).await.len(), 4);
    s.migrate().await.unwrap();
    let left = typed_indexes(&db.pool).await;
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(
        left.iter().all(|(n, v)| !n.contains("old0157") && *v),
        "{left:?}"
    );
    db.cleanup().await;
}

/// A graph made after the index exists gets its partition's index without statistics, before
/// any `ANALYZE` can see it, and `ANALYZE` makes none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_graph_gets_the_typed_index_without_statistics() {
    let Some(db) = common::test_db("a_new_graph_gets_the_typed_index").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let part = format!("node_text_{}", c.tenant().as_uuid().simple());
    let targets: Vec<i16> = sqlx::query_scalar(
        "SELECT a.attstattarget FROM pg_index x JOIN pg_inherits h ON h.inhrelid = x.indexrelid \
           JOIN pg_attribute a ON a.attrelid = x.indexrelid \
         WHERE x.indrelid = $1::regclass AND h.inhparent = 'node_text_typed'::regclass",
    )
    .bind(&part)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        targets,
        vec![0],
        "the typed index of the partition has its statistics off"
    );
    seed_narrow(&s, &c, 2_000, 40).await;
    db.analyze_own().await;
    let index_stats: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stats s JOIN pg_class c ON c.relname = s.tablename AND c.relkind = 'i' \
         WHERE s.schemaname = current_schema()",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(index_stats, 0);
    // The table's text columns have none either (spec 0149's rule, unchanged).
    let text_stats: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stats WHERE schemaname = current_schema() AND tablename = $1 AND attname IN ('props', 'tokens')",
    )
    .bind(&part)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(text_stats, 0);
    db.cleanup().await;
}
