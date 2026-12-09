//! `migrate` and commits cannot deadlock (spec 0175), driven with two sessions and no timing luck.
//!
//! The deadlock found by `by_prop::commits_are_not_blocked_while_migrate_builds_the_index` was the
//! schema step of `migrate`: `CREATE INDEX IF NOT EXISTS` on `node_versions` (a `SHARE` lock, even when
//! the index exists) and then `ALTER TABLE node_text ADD COLUMN IF NOT EXISTS` (`ACCESS EXCLUSIVE`,
//! even when the column exists), against a commit that holds `node_text` (`ROW EXCLUSIVE`) and asks for
//! `node_versions` next (the plan cache's order; the first run of the statement on a connection asks in
//! the other order). Each test here plays a commit by hand: it takes the first lock, lets `migrate` run,
//! then takes the second.
//!
//! Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use ko_kernel::{BranchName, Edge, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Store};
use ko_store_pg::PgStore;
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use common::{ctx, meta};

/// One at a time: a held-open transaction of one test would make the `CREATE INDEX CONCURRENTLY`
/// of another wait for it (it waits for every older transaction of the database).
static SERIAL: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn old_database(db: &common::TestDb) -> PgStore {
    sqlx::raw_sql(include_str!("fixtures/schema_0118.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    let s = PgStore::from_pool(db.pool.clone());
    // A tenant with a partition and a few rows, so the index steps have something to build.
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();
    let mut cs = ChangeSet::new();
    cs.put_node(node(1));
    s.commit(&c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    s
}

fn node(i: u128) -> Node {
    Node {
        id: NodeId::from_uuid(Uuid::from_u128(0x7000 + i)),
        ty: TypeName::new("Doc"),
        props: [("t".to_owned(), json!(format!("text {i}")))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn exec(c: &mut PgConnection, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *c)
        .await
        .unwrap();
}

/// A session that plays the part of a commit: it holds locks until `release`.
struct Holder {
    conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
    pid: i32,
}

impl Holder {
    async fn begin(pool: &PgPool) -> Holder {
        let mut conn = pool.acquire().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        exec(&mut conn, "BEGIN").await;
        exec(&mut conn, "SET LOCAL lock_timeout = '20s'").await;
        Holder { conn, pid }
    }
    async fn lock(&mut self, table: &str, mode: &str) {
        exec(
            &mut self.conn,
            &format!("LOCK TABLE {table} IN {mode} MODE"),
        )
        .await;
    }
    async fn end(mut self) {
        exec(&mut self.conn, "COMMIT").await;
    }
}

/// Relation locks of the test schema held or awaited by sessions other than `not`.
async fn others_locks(pool: &PgPool, schema: &str, not: i32) -> Vec<(i32, String, String, bool)> {
    sqlx::query_as(
        "SELECT l.pid, c.relname::text, l.mode, l.granted FROM pg_locks l \
         JOIN pg_class c ON c.oid = l.relation JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND l.pid NOT IN ($2, pg_backend_pid()) AND c.relkind IN ('r', 'p') \
           AND c.relname IN ('node_text', 'node_versions', 'edge_versions')",
    )
    .bind(schema)
    .bind(not)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Looks at the locks of everything but `holder` for a while, collecting any lock that is waited for.
async fn watch_for_waits(
    db: &common::TestDb,
    holder: i32,
    polls: usize,
) -> Vec<(i32, String, String, bool)> {
    let mut waits = Vec::new();
    for _ in 0..polls {
        for l in others_locks(&db.pool, &db.schema, holder).await {
            if !l.3 {
                waits.push(l);
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    waits
}

/// Both parent indexes are valid and every partition has its attached, valid index of each.
async fn props_index_valid(pool: &PgPool) -> bool {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM pg_inherits WHERE inhparent = 'node_text'::regclass) > 0 \
           AND (SELECT indisvalid FROM pg_index WHERE indexrelid = 'node_text_props'::regclass) \
           AND (SELECT indisvalid FROM pg_index WHERE indexrelid = 'node_text_typed'::regclass) \
           AND (SELECT count(*) FROM pg_inherits ii JOIN pg_index x ON x.indexrelid = ii.inhrelid \
                 WHERE ii.inhparent IN ('node_text_props'::regclass, 'node_text_typed'::regclass) AND x.indisvalid) \
             = 2 * (SELECT count(*) FROM pg_inherits WHERE inhparent = 'node_text'::regclass)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The commit holds `first`, `migrate` runs on a database that needs its schema step, then the
/// commit asks for `second`. Before spec 0175 `migrate` held the one while waiting for the other.
async fn commit_then_migrate_then_commit_again(first: &str, second: &str) {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("migrate_locks_order").await else {
        return;
    };
    let s = old_database(&db).await;
    let mut commit = Holder::begin(&db.pool).await;
    commit.lock(first, "ROW EXCLUSIVE").await;

    let m = tokio::spawn({
        let s = s.clone();
        async move { s.migrate().await }
    });
    // Over about a second of attempts `migrate` never waits for a relation lock.
    let waits = watch_for_waits(&db, commit.pid, 200).await;
    assert!(
        waits.is_empty(),
        "migrate waited for a lock while a commit held {first}: {waits:?}"
    );
    // The commit's next lock is granted (it may queue behind an attempt for a moment, never behind a
    // migrate that waits for the commit).
    commit.lock(second, "ROW EXCLUSIVE").await;
    commit.end().await;

    tokio::time::timeout(Duration::from_secs(120), m)
        .await
        .expect("migrate finished")
        .unwrap()
        .unwrap();
    assert!(props_index_valid(&db.pool).await);
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_that_holds_node_text_and_then_asks_for_node_versions_is_not_blocked_by_migrate() {
    commit_then_migrate_then_commit_again("node_text", "node_versions").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_that_holds_node_versions_and_then_asks_for_node_text_is_not_blocked_by_migrate() {
    commit_then_migrate_then_commit_again("node_versions", "node_text").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_that_holds_edge_versions_is_not_blocked_by_migrate_either() {
    commit_then_migrate_then_commit_again("edge_versions", "node_text").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_on_a_complete_database_takes_no_table_lock() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("migrate_complete_no_locks").await else {
        return;
    };
    let s = db.store().await;
    // Every table exclusively locked by another session: a server that starts now must still start.
    let mut other = Holder::begin(&db.pool).await;
    other
        .lock(
            "node_text, node_versions, edge_versions",
            "ACCESS EXCLUSIVE",
        )
        .await;
    tokio::time::timeout(Duration::from_secs(20), s.migrate())
        .await
        .expect("migrate did not wait for a table lock")
        .unwrap();
    // And twice at once.
    let (a, b) = tokio::join!(s.migrate(), s.migrate());
    a.unwrap();
    b.unwrap();
    other.end().await;
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_migrates_at_once_on_an_old_database_both_finish() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("two_migrates_old").await else {
        return;
    };
    let s = old_database(&db).await;
    let s2 = s.clone();
    let (a, b) = tokio::join!(s.migrate(), s2.migrate());
    a.unwrap();
    b.unwrap();
    assert!(props_index_valid(&db.pool).await);
    db.cleanup().await;
}

/// A commit that is the victim of a deadlock (here with a session of the test, in an order no
/// `migrate` takes) is tried again, and succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_that_is_chosen_as_the_deadlock_victim_is_tried_again() {
    let _serial = SERIAL.lock().await;
    let Some(db) = common::test_db("commit_is_the_victim").await else {
        return;
    };
    let s = db.store().await;
    let c = ctx(TenantId::new());
    s.create_graph(&c, meta(0)).await.unwrap();

    // The test's session holds edge_versions; the commit writes its nodes (taking node_text and
    // node_versions) and then waits for edge_versions.
    let mut other = Holder::begin(&db.pool).await;
    other.lock("edge_versions", "ACCESS EXCLUSIVE").await;
    let writer = tokio::spawn({
        let (s, c) = (s.clone(), c.clone());
        async move {
            let mut cs = ChangeSet::new();
            cs.put_node(node(1));
            cs.put_node(node(2));
            cs.put_edge(Edge::new("rel", node(1).id, node(2).id));
            s.commit(&c, &BranchName::main(), None, cs, meta(1)).await
        }
    });
    // Wait (state, not time) until the commit is queued for edge_versions.
    let mut queued = false;
    for _ in 0..1000 {
        if others_locks(&db.pool, &db.schema, other.pid)
            .await
            .iter()
            .any(|l| !l.3 && l.1 == "edge_versions")
        {
            queued = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(queued, "the commit never waited for edge_versions");
    // Now the test's session asks for what the commit holds: a cycle. The commit has waited longer,
    // so Postgres checks for the deadlock in it first and picks it.
    other.lock("node_text", "SHARE").await;
    other.end().await;
    let done = tokio::time::timeout(Duration::from_secs(60), writer)
        .await
        .expect("commit finished")
        .unwrap();
    assert!(done.is_ok(), "{done:?}");
    // The retried commit is whole.
    let nodes = s
        .nodes_by_type(&c, &ko_store::Ref::main(), &TypeName::new("Doc"))
        .await
        .unwrap();
    assert_eq!(nodes.len(), 2);
    db.cleanup().await;
}
