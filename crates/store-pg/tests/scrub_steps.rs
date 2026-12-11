//! Spec 0193: the scrub in bounded steps.
//!
//! The erasure-file tests (`erasure_files.rs`) show what the scrub guarantees about the files; this
//! file shows how the steps behave: every row survives the swap, commits made between steps are
//! copied, a purge between steps ends the run, a crash between steps (a new store over the same
//! database) is repaired by the next step, an older snapshot stops the swap, and a database made
//! before the table of runs is migrated and scrubbed.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::LazyLock;
use std::time::Duration;

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store};
use ko_store_pg::{PgStore, ScrubStep};
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool};

use common::{ctx, meta};

static SERIAL: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

const MARKER: &str = "quokkafish7788marker";
const MARKER2: &str = "wombatfish9911marker";

fn claim(text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props: [("statement".to_owned(), json!(text))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn with(n: &Node, text: &str) -> Node {
    let mut m = n.clone();
    m.props.insert("statement".to_owned(), json!(text));
    m
}

async fn put(s: &PgStore, c: &TenantCtx, i: i64, nodes: &[Node]) {
    let mut cs = ChangeSet::new();
    for n in nodes {
        cs.put_node(n.clone());
    }
    s.commit(c, &BranchName::main(), None, cs, meta(i))
        .await
        .unwrap();
}

fn erase(before: ko_kernel::CommitId, nodes: &[&Node]) -> Purge {
    let mut p = Purge::new(before);
    for n in nodes {
        p.nodes.insert(
            n.id,
            Replacement::Props(
                [("statement".to_owned(), json!("[erased]"))]
                    .into_iter()
                    .collect(),
            ),
        );
    }
    p
}

/// A digest of every text row of the tenant, in key order.
async fn digest(pool: &PgPool, c: &TenantCtx) -> (i64, String) {
    sqlx::query_as(
        "SELECT count(*), coalesce(md5(string_agg(node_id::text || ':' || seq || ':' || props::text || ':' || array_to_string(tokens, ' ') || ':' || coalesce(ty, '-'), ',' ORDER BY node_id, seq)), '') \
         FROM node_text WHERE tenant = $1",
    )
    .bind(c.tenant().as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Live versions with no text row (must be none) and text rows with no version (must be none).
async fn orphans(pool: &PgPool, c: &TenantCtx) -> (i64, i64) {
    let missing = sqlx::query_scalar(
        "SELECT count(*) FROM node_versions v WHERE v.tenant = $1 AND NOT v.deleted \
         AND NOT EXISTS (SELECT 1 FROM node_text t WHERE t.tenant = $1 AND t.node_id = v.node_id AND t.seq = v.seq)",
    )
    .bind(c.tenant().as_uuid())
    .fetch_one(pool)
    .await
    .unwrap();
    let extra = sqlx::query_scalar(
        "SELECT count(*) FROM node_text t WHERE t.tenant = $1 \
         AND NOT EXISTS (SELECT 1 FROM node_versions v WHERE v.tenant = $1 AND v.node_id = t.node_id AND v.seq = t.seq)",
    )
    .bind(c.tenant().as_uuid())
    .fetch_one(pool)
    .await
    .unwrap();
    (missing, extra)
}

async fn partition(pool: &PgPool, c: &TenantCtx) -> String {
    sqlx::query_scalar(
        "SELECT c.oid::regclass::text FROM pg_class c JOIN pg_inherits i ON i.inhrelid = c.oid \
         WHERE i.inhparent = 'node_text'::regclass AND c.relname = $1",
    )
    .bind(format!("node_text_{}", c.tenant().as_uuid().simple()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn table_exists(pool: &PgPool, name: &str) -> bool {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn run_phase(pool: &PgPool, c: &TenantCtx) -> Option<String> {
    sqlx::query_scalar("SELECT phase FROM scrub_runs WHERE tenant = $1")
        .bind(c.tenant().as_uuid())
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn checkpoint(pool: &PgPool) -> bool {
    sqlx::raw_sql("CHECKPOINT").execute(pool).await.is_ok()
}

/// One unit of work per call, until `Done`; a snapshot held by another test of the shared
/// cluster is waited out (bounded). Returns the number of steps.
async fn finish(store: &PgStore, c: &TenantCtx) -> usize {
    let mut steps = 0;
    for _ in 0..20_000 {
        match store.scrub_step(c, Duration::ZERO).await.unwrap() {
            ScrubStep::Done(_) => return steps,
            ScrubStep::More(_) => steps += 1,
            ScrubStep::Held(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    panic!("the scrub never finished");
}

struct Fixture {
    db: common::TestDb,
    store: PgStore,
    c: TenantCtx,
    other: TenantCtx,
    target: Node,
    filler: Vec<Node>,
}

/// A tenant with `filler` claims of one version each and a target claim with five versions
/// holding MARKER; another tenant that holds MARKER too.
async fn fixture(test: &str, filler: usize) -> Option<Fixture> {
    let db = common::test_db(test).await?;
    let store = db.store().await.with_auto_scrub(false);
    let c = ctx(TenantId::new());
    let other = ctx(TenantId::new());
    store.create_graph(&c, meta(0)).await.unwrap();
    store.create_graph(&other, meta(0)).await.unwrap();
    let target = claim(&format!("the {MARKER} is blue"));
    put(&store, &c, 1, std::slice::from_ref(&target)).await;
    for i in 2..=5 {
        put(
            &store,
            &c,
            i,
            &[with(&target, &format!("the {MARKER} is v{i}"))],
        )
        .await;
    }
    let mut nodes = Vec::new();
    for chunk in 0..filler.div_ceil(100) {
        let batch: Vec<Node> = (chunk * 100..((chunk + 1) * 100).min(filler))
            .map(|i| {
                claim(&format!(
                    "filler statement number {i} of the tenant, with words"
                ))
            })
            .collect();
        put(&store, &c, 10 + chunk as i64, &batch).await;
        nodes.extend(batch);
    }
    put(
        &store,
        &other,
        1,
        &[claim(&format!("other tenant {MARKER}"))],
    )
    .await;
    Some(Fixture {
        db,
        store,
        c,
        other,
        target,
        filler: nodes,
    })
}

async fn purge_target(f: &Fixture, i: i64) -> ko_store::Purged {
    put(&f.store, &f.c, i, &[with(&f.target, "[erased]")]).await;
    let before = f.store.resolve(&f.c, &Ref::main()).await.unwrap();
    f.store
        .purge_history(&f.c, &erase(before, &[&f.target]))
        .await
        .unwrap()
}

/// Steps one at a time, every time through a store that has never seen the run (a process that
/// starts over each step), until done: the swap keeps every row, the old table is gone, the
/// scrub is no longer due.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steps_one_at_a_time_through_new_processes_keep_every_row() {
    let _s = SERIAL.lock().await;
    let Some(f) = fixture("steps_one_at_a_time", 450).await else {
        return;
    };
    let (pool, c) = (&f.db.pool, &f.c);
    let purged = purge_target(&f, 20).await;
    assert_eq!(purged.versions, 5);
    assert!(f.store.scrub_pending(c).await.unwrap());
    let before = digest(pool, c).await;
    let part_before = partition(pool, c).await;
    let file_before: String = sqlx::query_scalar("SELECT pg_relation_filepath($1::regclass)")
        .bind(&part_before)
        .fetch_one(pool)
        .await
        .unwrap();

    let mut steps = 0;
    loop {
        // A new store over the same database: nothing remembered between steps.
        let fresh = PgStore::from_pool(pool.clone()).with_auto_scrub(false);
        match fresh.scrub_step(c, Duration::ZERO).await.unwrap() {
            ScrubStep::Done(r) => {
                assert!(r.complete);
                break;
            }
            ScrubStep::More(p) => {
                steps += 1;
                println!("step {steps}: {p:?}");
            }
            ScrubStep::Held(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
        assert!(steps < 5_000);
    }
    // begin, one copy batch of 1,000 rows (there are 455 versions), the empty one that ends it,
    // the swap, then the drop: a handful of steps, not one per row.
    assert!((4..=8).contains(&steps), "steps: {steps}");
    assert_eq!(before, digest(pool, c).await, "every row, unchanged");
    assert_eq!(orphans(pool, c).await, (0, 0));
    assert!(!f.store.scrub_pending(c).await.unwrap());
    assert_eq!(run_phase(pool, c).await, None);
    assert!(!table_exists(pool, &format!("{part_before}_old")).await);
    assert!(!table_exists(pool, &format!("{part_before}_next")).await);
    let file_after: String = sqlx::query_scalar("SELECT pg_relation_filepath($1::regclass)")
        .bind(partition(pool, c).await)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_ne!(file_before, file_after, "a new relation");
    // Reads work through the new partition: by id, by property, by search.
    let n = f
        .store
        .get_node(c, &Ref::main(), f.target.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.props["statement"], json!("[erased]"));
    let found = f
        .store
        .nodes_by_prop(
            c,
            &Ref::main(),
            &TypeName::new("Claim"),
            "statement",
            &json!("[erased]"),
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    let any = &f.filler[7];
    let found = f
        .store
        .nodes_by_prop(
            c,
            &Ref::main(),
            &TypeName::new("Claim"),
            "statement",
            &any.props["statement"],
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        f.store
            .search_text(c, &Ref::main(), "filler", None, 5)
            .await
            .unwrap()
            .len(),
        5
    );
    // The new partition is attached with its indexes under the parent's.
    let attached: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_index i JOIN pg_inherits h ON h.inhrelid = i.indexrelid \
         WHERE i.indrelid = $1::regclass AND i.indisvalid",
    )
    .bind(&part_before)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(attached, 4, "primary key, tokens, props, typed");
    // The other tenant was not touched.
    assert_eq!(digest(pool, &f.other).await.0, 1);
    // New commits go to the new partition.
    put(&f.store, c, 99, &[claim("after the swap")]).await;
    assert_eq!(orphans(pool, c).await, (0, 0));
    f.db.cleanup().await;
}

/// Commits made between steps, on the main branch and on another one, are in the new partition.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commits_between_steps_are_copied() {
    let _s = SERIAL.lock().await;
    let Some(f) = fixture("commits_between_steps", 250).await else {
        return;
    };
    let (pool, c, store) = (&f.db.pool, &f.c, &f.store);
    purge_target(&f, 20).await;
    // Begin and one batch.
    for _ in 0..2 {
        assert!(matches!(
            store.scrub_step(c, Duration::ZERO).await.unwrap(),
            ScrubStep::More(_)
        ));
    }
    assert_eq!(run_phase(pool, c).await.as_deref(), Some("copy"));
    // Writes while the copy is under way: new nodes, new versions of old nodes (some already
    // copied, some not), a node on a second branch.
    let mut t = 30;
    for i in 0..30 {
        t += 1;
        put(
            store,
            c,
            t,
            &[claim(&format!("written during the copy {i}"))],
        )
        .await;
        t += 1;
        put(
            store,
            c,
            t,
            &[with(
                &f.filler[i * 8],
                &format!("rewritten during the copy {i}"),
            )],
        )
        .await;
    }
    store
        .create_branch(c, &BranchName::new("side").unwrap(), &Ref::main())
        .await
        .unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(claim("on the side branch"));
    store
        .commit(c, &BranchName::new("side").unwrap(), None, cs, meta(500))
        .await
        .unwrap();
    // Run the rest in one go, with commits arriving between units.
    for i in 0..200 {
        match store.scrub_step(c, Duration::ZERO).await.unwrap() {
            ScrubStep::Done(_) => break,
            ScrubStep::More(_) => {
                put(store, c, 600 + i, &[claim(&format!("between units {i}"))]).await;
            }
            ScrubStep::Held(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    finish(store, c).await;
    assert_eq!(orphans(pool, c).await, (0, 0), "no version lost its text");
    for text in ["written during the copy 3", "rewritten during the copy 5"] {
        let found = store
            .nodes_by_prop(
                c,
                &Ref::main(),
                &TypeName::new("Claim"),
                "statement",
                &json!(text),
            )
            .await
            .unwrap();
        assert_eq!(found.len(), 1, "{text}");
    }
    let side = store
        .nodes_by_type(
            c,
            &Ref::Branch(BranchName::new("side").unwrap()),
            &TypeName::new("Claim"),
        )
        .await
        .unwrap();
    assert!(
        side.iter()
            .any(|n| n.props["statement"] == json!("on the side branch"))
    );
    f.db.cleanup().await;
}

/// A purge between steps ends the run and drops the shadow with its copy of the text; the next
/// step starts again; nothing of either erasure is left in any file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_between_steps_ends_the_run_and_the_next_scrub_has_both_erasures() {
    let _s = SERIAL.lock().await;
    let Some(f) = fixture("purge_between_steps", 300).await else {
        return;
    };
    let (pool, c, store) = (&f.db.pool, &f.c, &f.store);
    let second = claim(&format!("the {MARKER2} of another person"));
    put(store, c, 8, std::slice::from_ref(&second)).await;
    purge_target(&f, 20).await;
    let shadow = format!("{}_next", partition(pool, c).await);
    for _ in 0..2 {
        store.scrub_step(c, Duration::ZERO).await.unwrap();
    }
    assert!(table_exists(pool, &shadow).await);
    assert_eq!(run_phase(pool, c).await.as_deref(), Some("copy"));
    // The shadow holds the second person's text now (it was copied before they were erased).
    let files = common::Files::open(pool).await;
    if let Ok(fl) = &files {
        checkpoint(pool).await;
        let hit = common::scan(&fl.of_table(pool, &shadow).await, MARKER2);
        println!("the shadow holds the second marker in: {hit:?}");
    }
    // The second erasure.
    put(store, c, 21, &[with(&second, "[erased]")]).await;
    let before = store.resolve(c, &Ref::main()).await.unwrap();
    let purged = store
        .purge_history(c, &erase(before, &[&second]))
        .await
        .unwrap();
    assert_eq!(purged.versions, 1);
    assert_eq!(
        run_phase(pool, c).await,
        None,
        "the run ended with the purge"
    );
    assert!(!table_exists(pool, &shadow).await, "its copy was dropped");
    assert!(store.scrub_pending(c).await.unwrap());
    finish(store, c).await;
    assert!(!store.scrub_pending(c).await.unwrap());
    assert_eq!(orphans(pool, c).await, (0, 0));
    if let Ok(fl) = &files {
        checkpoint(pool).await;
        let part = partition(pool, c).await;
        for marker in [MARKER, MARKER2] {
            let hit = common::scan(&fl.of_table(pool, &part).await, marker);
            assert!(hit.is_empty(), "{marker} left in {hit:?}");
        }
        // The other tenant still holds its own text.
        let other = partition(pool, &f.other).await;
        assert!(!common::scan(&fl.of_table(pool, &other).await, MARKER).is_empty());
    }
    f.db.cleanup().await;
}

/// A crash after the swap and before the drop: the old table, which holds the erased text, is
/// still there and the scrub is still due, until the next step drops it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_between_the_swap_and_the_drop_leaves_the_scrub_due_until_the_next_step() {
    let _s = SERIAL.lock().await;
    let Some(f) = fixture("crash_before_drop", 120).await else {
        return;
    };
    let (pool, c) = (&f.db.pool, &f.c);
    purge_target(&f, 20).await;
    let part = partition(pool, c).await;
    let old = format!("{part}_old");
    let files = common::Files::open(pool).await;
    let mut old_files = Vec::new();
    for _ in 0..1_000 {
        let s = PgStore::from_pool(pool.clone());
        match s.scrub_step(c, Duration::ZERO).await.unwrap() {
            ScrubStep::Done(_) => panic!("it finished without stopping after the swap"),
            ScrubStep::Held(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            ScrubStep::More(_) => {
                if run_phase(pool, c).await.as_deref() == Some("drop") {
                    break;
                }
            }
        }
    }
    assert_eq!(run_phase(pool, c).await.as_deref(), Some("drop"));
    assert!(
        table_exists(pool, &old).await,
        "the old table is still there"
    );
    assert!(
        f.store.scrub_pending(c).await.unwrap(),
        "the scrub is due while the old table holds the text"
    );
    assert!(f.store.scrub_in_progress(c).await.unwrap());
    if let Ok(fl) = &files {
        checkpoint(pool).await;
        old_files = fl.of_table(pool, &old).await;
        assert!(
            !common::scan(&old_files, MARKER).is_empty(),
            "the old table still holds the marker"
        );
        // The new partition does not.
        assert!(common::scan(&fl.of_table(pool, &part).await, MARKER).is_empty());
    }
    // The next step, from a process that never saw the run, drops it.
    let fresh = PgStore::from_pool(pool.clone());
    assert!(matches!(
        fresh.scrub_step(c, Duration::ZERO).await.unwrap(),
        ScrubStep::Done(_)
    ));
    assert!(!table_exists(pool, &old).await);
    assert!(!f.store.scrub_pending(c).await.unwrap());
    assert!(!f.store.scrub_in_progress(c).await.unwrap());
    if files.is_ok() {
        checkpoint(pool).await;
        for p in &old_files {
            assert!(!p.exists(), "{} is still on disk", p.display());
        }
    }
    f.db.cleanup().await;
}

/// A session with a snapshot older than the purge stops the run before it copies anything; the
/// run goes on when the session ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_snapshot_stops_the_steps() {
    let _s = SERIAL.lock().await;
    let Some(f) = fixture("older_snapshot_steps", 50).await else {
        return;
    };
    let (pool, c, store) = (&f.db.pool, &f.c, &f.store);
    let mut holder = PgConnection::connect(&f.db.url).await.unwrap();
    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut holder)
        .await
        .unwrap();
    let _: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_class")
        .fetch_one(&mut holder)
        .await
        .unwrap();
    purge_target(&f, 20).await;
    match store.scrub_step(c, Duration::from_secs(5)).await.unwrap() {
        ScrubStep::Held(r) => {
            assert!(!r.complete);
            assert!(r.sessions_holding_old_snapshots >= 1, "{r:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(run_phase(pool, c).await, None, "nothing was begun");
    assert!(store.scrub_pending(c).await.unwrap());
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    holder.close().await.unwrap();
    finish(store, c).await;
    assert!(!store.scrub_pending(c).await.unwrap());
    f.db.cleanup().await;
}

/// With nothing due `scrub` returns at once and does not rebuild anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scrub_with_nothing_due_changes_nothing() {
    let _s = SERIAL.lock().await;
    let Some(f) = fixture("nothing_due", 20).await else {
        return;
    };
    let (pool, c, store) = (&f.db.pool, &f.c, &f.store);
    let file_before: String = sqlx::query_scalar("SELECT pg_relation_filepath($1::regclass)")
        .bind(partition(pool, c).await)
        .fetch_one(pool)
        .await
        .unwrap();
    let r = store.scrub(c).await.unwrap();
    assert!(r.complete);
    let file_after: String = sqlx::query_scalar("SELECT pg_relation_filepath($1::regclass)")
        .bind(partition(pool, c).await)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(file_before, file_after);
    f.db.cleanup().await;
}

/// A database made before spec 0193 (no table of runs) is migrated, and a scrub of a tenant
/// that existed before runs to the end on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_database_from_before_the_table_of_runs_is_migrated_and_scrubbed() {
    let _s = SERIAL.lock().await;
    let Some(db) = common::test_db("migrate_scrub_runs").await else {
        return;
    };
    sqlx::raw_sql(include_str!("fixtures/schema_pre0193.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    // Parent indexes of the old schema are `ON ONLY`: the partitions' are made by `migrate` or
    // `create_graph`. Make a graph with data, as the deployed app has.
    let old = PgStore::from_pool(db.pool.clone());
    let c = ctx(TenantId::new());
    old.create_graph(&c, meta(0)).await.unwrap();
    let target = claim(&format!("the {MARKER} is blue"));
    put(&old, &c, 1, std::slice::from_ref(&target)).await;
    put(
        &old,
        &c,
        2,
        &[with(&target, &format!("the {MARKER} again"))],
    )
    .await;
    for i in 0..30 {
        put(&old, &c, 3 + i, &[claim(&format!("old tenant row {i}"))]).await;
    }
    assert!(!table_exists(&db.pool, "scrub_runs").await);
    let before = digest(&db.pool, &c).await;
    // The migration.
    let store = PgStore::from_pool(db.pool.clone()).with_auto_scrub(false);
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
    assert!(table_exists(&db.pool, "scrub_runs").await);
    assert_eq!(before, digest(&db.pool, &c).await);
    // An erasure and its scrub on the migrated database.
    put(&store, &c, 100, &[with(&target, "[erased]")]).await;
    let at = store.resolve(&c, &Ref::main()).await.unwrap();
    let purged = store
        .purge_history(&c, &erase(at, &[&target]))
        .await
        .unwrap();
    assert_eq!(purged.versions, 2);
    let rows = digest(&db.pool, &c).await;
    finish(&store, &c).await;
    assert_eq!(rows, digest(&db.pool, &c).await);
    assert!(!store.scrub_pending(&c).await.unwrap());
    assert_eq!(orphans(&db.pool, &c).await, (0, 0));
    // Migrating again after a scrub changes nothing and finds the partition indexed.
    store.migrate().await.unwrap();
    db.cleanup().await;
}
