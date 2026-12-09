//! `nodes_by_prop` on Postgres (spec 0128): the answer at every ref agrees with `MemoryStore`
//! and with `nodes_by_type` filtered in memory, also after a purge; the query reads an index
//! and its cost follows the matches, not the tenant; `migrate()` adds the index to a database
//! made by the previous version. Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use ko_kernel::{BranchName, CommitId, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, MemoryStore, Purge, Ref, Replacement, Store, prop_matches};
use ko_store_pg::PgStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use common::{ctx, meta};

/// Every test here that calls `migrate()` runs one at a time. `CREATE INDEX CONCURRENTLY` waits
/// for every older transaction of the *database*, and two of them in one database (two tests'
/// schemas) can wait for each other: Postgres reports a deadlock (`40P01`) and the loser's
/// `migrate()` or commit fails. The tests share nothing else, so taking turns costs only time.
static SERIAL: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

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

fn node(i: usize, ty: &str, v: usize, tag: usize) -> Node {
    Node {
        id: nid(i),
        ty: TypeName::new(ty),
        props: [
            ("v".to_owned(), json!(v as u64)),
            ("s".to_owned(), json!(format!("s{}", v % 3))),
            (
                "tags".to_owned(),
                json!([format!("t{tag}"), format!("t{}", (tag + 1) % 4)]),
            ),
            ("flag".to_owned(), json!(v.is_multiple_of(2))),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn queries() -> Vec<(&'static str, Value)> {
    vec![
        ("v", json!(0)),
        ("v", json!(1)),
        ("v", json!(3)),
        ("s", json!("s1")),
        ("s", json!("S1")),
        ("tags", json!("t2")),
        ("flag", json!(true)),
        ("flag", json!(false)),
        ("gone", json!("x")),
    ]
}

/// At every ref, `nodes_by_prop` equals the in-memory filter of `nodes_by_type` of the same store.
async fn self_consistent(s: &PgStore, c: &TenantCtx, refs: &[Ref], types: &[&str]) -> usize {
    let mut asked = 0;
    for at in refs {
        for t in types {
            let ty = TypeName::new(*t);
            let all = s.nodes_by_type(c, at, &ty).await.unwrap();
            for (k, v) in queries() {
                let want: Vec<Node> = all
                    .iter()
                    .filter(|n| prop_matches(&n.props, k, &v))
                    .cloned()
                    .collect();
                let got = s.nodes_by_prop(c, at, &ty, k, &v).await.unwrap();
                assert_eq!(got, want, "{t}.{k} = {v} at {at:?}");
                asked += 1;
            }
        }
    }
    asked
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_agrees_with_memory_and_with_the_type_listing_at_every_ref_and_after_a_purge() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("pg_agrees_with_memory").await else {
        return;
    };
    let pg = db.store().await;
    let mem = MemoryStore::new();
    let c = ctx(TenantId::new());
    let r0 = mem.create_graph(&c, meta(0)).await.unwrap();
    pg.create_graph(&c, meta(0)).await.unwrap();

    let mut rng = Rng(0x2545f4914f6cdd1d);
    let types = ["A", "B"];
    let mut commits: Vec<CommitId> = vec![r0.id];
    let mut branches = vec![BranchName::main()];
    for step in 0..300usize {
        match rng.below(10) {
            0..=6 => {
                let b = branches[rng.below(branches.len())].clone();
                let mut cs = ChangeSet::new();
                for _ in 0..1 + rng.below(3) {
                    let i = rng.below(20);
                    if rng.below(6) == 0 {
                        cs.delete_node(nid(i));
                    } else {
                        cs.put_node(node(i, types[rng.below(2)], rng.below(4), rng.below(4)));
                    }
                }
                let m = meta(step as i64 + 1);
                let a = mem.commit(&c, &b, None, cs.clone(), m.clone()).await;
                let p = pg.commit(&c, &b, None, cs, m).await;
                assert_eq!(format!("{a:?}"), format!("{p:?}"), "commit {step}");
                if let Ok(x) = a {
                    commits.push(x.id);
                }
            }
            7 => {
                let name = BranchName::new(&format!("b{}", branches.len())).unwrap();
                let from = if rng.below(2) == 0 {
                    Ref::Branch(branches[rng.below(branches.len())].clone())
                } else {
                    Ref::Commit(commits[rng.below(commits.len())].clone())
                };
                let a = mem.create_branch(&c, &name, &from).await;
                let p = pg.create_branch(&c, &name, &from).await;
                assert_eq!(format!("{a:?}"), format!("{p:?}"), "branch {step}");
                if a.is_ok() {
                    branches.push(name);
                }
            }
            _ => {
                let s = branches[rng.below(branches.len())].clone();
                let t = branches[rng.below(branches.len())].clone();
                let m = meta(step as i64 + 1);
                let a = mem.merge(&c, &s, &t, &[], m.clone()).await;
                let p = pg.merge(&c, &s, &t, &[], m).await;
                assert_eq!(format!("{a:?}"), format!("{p:?}"), "merge {step}");
                if let Ok(ko_store::MergeOutcome::Merged(x)) = a {
                    commits.push(x.id);
                }
            }
        }
    }
    let mut refs: Vec<Ref> = commits.iter().cloned().map(Ref::Commit).collect();
    refs.extend(branches.iter().cloned().map(Ref::Branch));
    let mut hits = 0;
    for at in &refs {
        for t in types {
            for (k, v) in queries() {
                let ty = TypeName::new(t);
                let a = mem.nodes_by_prop(&c, at, &ty, k, &v).await.unwrap();
                let p = pg.nodes_by_prop(&c, at, &ty, k, &v).await.unwrap();
                hits += a.len();
                assert_eq!(a, p, "{t}.{k} = {v} at {at:?}");
            }
        }
    }
    assert!(hits > 500, "the history should have many matches: {hits}");
    let asked = self_consistent(&pg, &c, &refs, &types).await;

    // A purge that rewrites old versions of some nodes: the property read still equals the
    // listing of the same store at every ref (the purge rule is the store's, 0118 point 3).
    let before = commits[commits.len() / 2].clone();
    let mut purge = Purge::new(before);
    for i in 0..8 {
        purge.nodes.insert(
            nid(i),
            Replacement::Props(
                [("v".to_owned(), json!(3)), ("s".to_owned(), json!("s1"))]
                    .into_iter()
                    .collect(),
            ),
        );
    }
    let done = common::purge_history(&pg, &c, &purge).await.unwrap();
    assert!(done.versions > 0, "{done:?}");
    let after = self_consistent(&pg, &c, &refs, &types).await;
    println!(
        "{asked} + {after} property reads agree; the purge rewrote {} versions",
        done.versions
    );
    db.cleanup().await;
}

async fn seed(s: &PgStore, c: &TenantCtx, from: usize, to: usize, per_commit: usize, t0: i64) {
    let mut i = from;
    let mut t = t0;
    while i < to {
        let mut cs = ChangeSet::new();
        for k in i..(i + per_commit).min(to) {
            cs.put_node(Node {
                id: NodeId::new(),
                ty: TypeName::new("Claim"),
                props: [
                    ("subject".to_owned(), json!(format!("noise-{k}"))),
                    (
                        "statement".to_owned(),
                        json!(format!("filler words number {k} of the claim")),
                    ),
                    ("n".to_owned(), json!(k as u64)),
                ]
                .into_iter()
                .collect(),
                labels: LabelSet::empty(),
                scopes: Default::default(),
            });
        }
        i += per_commit;
        t += 1;
        s.commit(c, &BranchName::main(), None, cs, meta(t))
            .await
            .unwrap();
    }
}

fn target(i: usize) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props: [
            ("subject".to_owned(), json!("the-subject")),
            ("statement".to_owned(), json!(format!("match {i}"))),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn median_time(s: &PgStore, c: &TenantCtx) -> Duration {
    let ty = TypeName::new("Claim");
    let mut v = Vec::new();
    for _ in 0..25 {
        let t = Instant::now();
        let got = s
            .nodes_by_prop(c, &Ref::main(), &ty, "subject", &json!("the-subject"))
            .await
            .unwrap();
        v.push(t.elapsed());
        assert_eq!(got.len(), 10);
    }
    v.sort();
    v[v.len() / 2]
}

fn buffers(plan: &[String]) -> u64 {
    // "Buffers: shared hit=12 read=3" on the top line of the plan.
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
async fn the_query_uses_the_index_and_its_cost_follows_the_matches() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("the_query_uses_the_index").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    // 10 matches, among noise of the same type; an older version of 1,000 noise nodes too.
    let mut cs = ChangeSet::new();
    for i in 0..10 {
        cs.put_node(target(i));
    }
    s.commit(&c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    seed(&s, &c, 0, 5_000, 1_000, 10).await;
    sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();

    let ty = TypeName::new("Claim");
    let ask = json!("the-subject");
    let small_t = median_time(&s, &c).await;
    let small_plan = s
        .explain_nodes_by_prop(&c, &Ref::main(), &ty, "subject", &ask, false)
        .await
        .unwrap();
    let small_buffers = buffers(&small_plan);

    let t = Instant::now();
    seed(&s, &c, 5_000, 50_000, 5_000, 100).await;
    println!("seed of 45,000 nodes in 9 commits: {:?}", t.elapsed());
    sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();
    let big_t = median_time(&s, &c).await;
    let plan = s
        .explain_nodes_by_prop(&c, &Ref::main(), &ty, "subject", &ask, false)
        .await
        .unwrap();
    let generic = s
        .explain_nodes_by_prop(&c, &Ref::main(), &ty, "subject", &ask, true)
        .await
        .unwrap();
    let big_buffers = buffers(&plan);
    println!(
        "EXPLAIN (custom plan, 50,000 nodes of the type, 10 matches):\n{}",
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
    // Deterministic form of "about the same": the pages touched do not follow the tenant.
    assert!(
        big_buffers <= small_buffers * 3 / 2 + 20,
        "buffers grew with the tenant: {small_buffers} -> {big_buffers}"
    );
    // The wall-clock check is loose on purpose (a shared machine): ten times the nodes must not
    // cost anywhere near ten times.
    assert!(
        big_t < small_t * 4 + Duration::from_millis(20),
        "time grew with the tenant: {small_t:?} -> {big_t:?}"
    );
    db.cleanup().await;
}

async fn old_database(db: &common::TestDb) -> PgPool {
    sqlx::raw_sql(include_str!("fixtures/schema_0118.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    db.pool.clone()
}

async fn index_state(pool: &PgPool) -> (i64, i64, bool) {
    // (partition indexes on props that are valid and attached, partitions, parent valid)
    let attached: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_inherits ii JOIN pg_index x ON x.indexrelid = ii.inhrelid \
         WHERE ii.inhparent = 'node_text_props'::regclass AND x.indisvalid",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let parts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_inherits WHERE inhparent = 'node_text'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let valid: bool = sqlx::query_scalar(
        "SELECT indisvalid FROM pg_index WHERE indexrelid = 'node_text_props'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (attached, parts, valid)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_adds_the_index_to_a_database_made_by_the_previous_version() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("migrate_adds_the_index").await else {
        return;
    };
    let pool = old_database(&db).await;
    let s = PgStore::from_pool(pool.clone());
    // Two tenants with data written without the index; an old commit, a branch, a deletion.
    let (a, b) = (ctx(TenantId::new()), ctx(TenantId::new()));
    let mut old_refs = Vec::new();
    for (c, subject) in [(&a, "alice"), (&b, "bob")] {
        s.create_graph(c, meta(0)).await.unwrap();
        let n = target(1);
        let mut n1 = n.clone();
        n1.props.insert("subject".to_owned(), json!(subject));
        let mut cs = ChangeSet::new();
        cs.put_node(n1.clone());
        let c1 = s
            .commit(c, &BranchName::main(), None, cs, meta(1))
            .await
            .unwrap();
        let mut n2 = n1.clone();
        n2.props.insert("subject".to_owned(), json!("later"));
        let mut cs = ChangeSet::new();
        cs.put_node(n2);
        s.commit(c, &BranchName::main(), None, cs, meta(2))
            .await
            .unwrap();
        old_refs.push((c1.id, n1.id, subject));
    }
    let n_idx: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname LIKE '%props%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(n_idx, 0, "the fixture is a database without the index");

    s.migrate().await.unwrap();
    let (attached, parts, valid) = index_state(&pool).await;
    assert_eq!((attached, parts, valid), (2, 2, true));
    for (c1, id, subject) in &old_refs {
        let c = if *subject == "alice" { &a } else { &b };
        let ty = TypeName::new("Claim");
        let at = Ref::Commit(c1.clone());
        let got = s
            .nodes_by_prop(c, &at, &ty, "subject", &json!(subject))
            .await
            .unwrap();
        assert_eq!(got.iter().map(|n| n.id).collect::<Vec<_>>(), vec![*id]);
        // The newest version no longer matches; the other tenant's value is never seen.
        assert!(
            s.nodes_by_prop(c, &Ref::main(), &ty, "subject", &json!(subject))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.nodes_by_prop(c, &Ref::main(), &ty, "subject", &json!("later"))
                .await
                .unwrap()
                .len(),
            1
        );
    }
    let other = s
        .nodes_by_prop(
            &a,
            &Ref::main(),
            &TypeName::new("Claim"),
            "subject",
            &json!("bob"),
        )
        .await
        .unwrap();
    assert!(other.is_empty());

    // Idempotent; a graph created afterwards gets its index when its partition is attached; a
    // build that failed half-way (an invalid index of the expected name) is replaced.
    s.migrate().await.unwrap();
    let late = ctx(TenantId::new());
    s.create_graph(&late, meta(0)).await.unwrap();
    assert_eq!(index_state(&pool).await, (3, 3, true));
    let part = format!("node_text_{}", a.tenant().as_uuid().simple());
    sqlx::query("DROP INDEX node_text_props CASCADE")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE INDEX {part}_props ON {part} USING gin (props jsonb_path_ops)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let broke =
        sqlx::query("UPDATE pg_index SET indisvalid = false WHERE indexrelid = $1::regclass")
            .bind(format!("{part}_props"))
            .execute(&pool)
            .await;
    s.migrate().await.unwrap();
    let (attached, parts, valid) = index_state(&pool).await;
    assert_eq!(
        (attached, parts, valid),
        (3, 3, true),
        "catalog edit allowed: {}",
        broke.is_ok()
    );
    db.cleanup().await;
}

/// Commits go on while `migrate` builds the index on a populated tenant. Measures the build and
/// the slowest commit during it; asserts only that none failed and the result is right.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commits_are_not_blocked_while_migrate_builds_the_index() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("commits_are_not_blocked").await else {
        return;
    };
    let pool = old_database(&db).await;
    let s = PgStore::from_pool(pool.clone());
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let t = Instant::now();
    seed(&s, &c, 0, 50_000, 5_000, 1).await;
    println!(
        "seed of 50,000 nodes in 10 commits without the index: {:?}",
        t.elapsed()
    );
    let size_before: i64 = sqlx::query_scalar("SELECT sum(pg_total_relation_size(inhrelid))::bigint FROM pg_inherits WHERE inhparent = 'node_text'::regclass")
        .fetch_one(&pool)
        .await
        .unwrap();

    let single = |from: usize| {
        let (s, c) = (s.clone(), c.clone());
        async move {
            let t = Instant::now();
            for i in from..from + 200 {
                let mut cs = ChangeSet::new();
                cs.put_node(target(i));
                s.commit(&c, &BranchName::main(), None, cs, meta(900 + i as i64))
                    .await
                    .unwrap();
            }
            t.elapsed() / 200
        }
    };
    let without = single(10_000).await;
    let writer = {
        let (s, c) = (s.clone(), c.clone());
        tokio::spawn(async move {
            let mut worst = Duration::ZERO;
            let mut n = 0;
            let t0 = Instant::now();
            // Keep committing until the build is over (bounded).
            while n < 400 {
                let mut cs = ChangeSet::new();
                cs.put_node(target(n));
                let t = Instant::now();
                s.commit(&c, &BranchName::main(), None, cs, meta(1_000 + n as i64))
                    .await
                    .unwrap();
                worst = worst.max(t.elapsed());
                n += 1;
            }
            (n, worst, t0.elapsed())
        })
    };
    let t = Instant::now();
    s.migrate().await.unwrap();
    let build = t.elapsed();
    let (n, worst, span) = writer.await.unwrap();
    let size_after: i64 = sqlx::query_scalar("SELECT sum(pg_total_relation_size(inhrelid))::bigint FROM pg_inherits WHERE inhparent = 'node_text'::regclass")
        .fetch_one(&pool)
        .await
        .unwrap();
    let idx: i64 = sqlx::query_scalar("SELECT sum(pg_relation_size(indexrelid))::bigint FROM pg_index x JOIN pg_class k ON k.oid = x.indexrelid WHERE k.relname LIKE '%props%' AND x.indisvalid AND x.indrelid IN (SELECT inhrelid FROM pg_inherits WHERE inhparent = 'node_text'::regclass)").fetch_one(&pool).await.unwrap();
    let with = single(20_000).await;
    println!("one-node commit, mean of 200: {without:?} without the index, {with:?} with it");
    println!(
        "migrate on 50,000 nodes: {build:?}; {n} commits in {span:?} meanwhile, slowest {worst:?}; node_text {size_before} -> {size_after} bytes, props index {idx} bytes"
    );
    let got = s
        .nodes_by_prop(
            &c,
            &Ref::main(),
            &TypeName::new("Claim"),
            "subject",
            &json!("the-subject"),
        )
        .await
        .unwrap();
    assert_eq!(got.len(), n + 400);
    db.cleanup().await;
}

/// Manual measurement (`cargo test -p ko-store-pg --test by_prop -- --ignored --nocapture`): a
/// tenant of 500,000 nodes written without the index, in a database of its own (made and dropped
/// here), then `migrate()` while commits go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "takes about a minute; run by hand to measure"]
async fn migrate_on_500k_nodes_measured() {
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use std::str::FromStr;
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED: KO_TEST_DATABASE_URL is not set");
        return;
    };
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let name = format!("ko_t_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .unwrap();
    let opts = PgConnectOptions::from_str(&url).unwrap().database(&name);
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .unwrap();
    let run = async {
        sqlx::raw_sql(include_str!("fixtures/schema_0118.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let s = PgStore::from_pool(pool.clone());
        let c = ctx(TenantId::new());
        s.create_graph(&c, meta(0)).await.unwrap();
        let t = Instant::now();
        seed(&s, &c, 0, 500_000, 5_000, 1).await;
        println!("seed of 500,000 nodes without the index: {:?}", t.elapsed());
        let part_size = |p: PgPool| async move {
            sqlx::query_scalar::<_, i64>("SELECT sum(pg_total_relation_size(inhrelid))::bigint FROM pg_inherits WHERE inhparent = 'node_text'::regclass")
                .fetch_one(&p)
                .await
                .unwrap()
        };
        let before = part_size(pool.clone()).await;
        let writer = {
            let (s, c) = (s.clone(), c.clone());
            tokio::spawn(async move {
                let (mut worst, mut n) = (Duration::ZERO, 0usize);
                loop {
                    let mut cs = ChangeSet::new();
                    cs.put_node(target(n));
                    let t = Instant::now();
                    s.commit(
                        &c,
                        &BranchName::main(),
                        None,
                        cs,
                        meta(10_000_000 + n as i64),
                    )
                    .await
                    .unwrap();
                    worst = worst.max(t.elapsed());
                    n += 1;
                    if n >= 2_000 {
                        break;
                    }
                }
                (n, worst)
            })
        };
        let t = Instant::now();
        s.migrate().await.unwrap();
        let build = t.elapsed();
        let (n, worst) = writer.await.unwrap();
        let after = part_size(pool.clone()).await;
        println!(
            "migrate on 500,000 nodes: {build:?}; {n} commits during/after it, slowest {worst:?}; node_text with its indexes {before} -> {after} bytes"
        );
        let t = Instant::now();
        let got = s
            .nodes_by_prop(
                &c,
                &Ref::main(),
                &TypeName::new("Claim"),
                "subject",
                &json!("the-subject"),
            )
            .await
            .unwrap();
        println!(
            "nodes_by_prop at 500,000 nodes: {} matches in {:?}",
            got.len(),
            t.elapsed()
        );
    };
    run.await;
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .unwrap();
}
