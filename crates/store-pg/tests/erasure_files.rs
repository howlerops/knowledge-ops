//! Erasure reaches the files (spec 0118, point 4).
//!
//! What is tested through SQL (always, with a database): after a purge no row, index entry or
//! search result holds the erased text; the text is searchable before it.
//!
//! What is tested through the server's own files (when this process can read the data
//! directory, as it can for the local test server): the marker is in the tenant's heap/TOAST/
//! index files before the purge, is STILL there after a purge without scrub (dead tuples), and is
//! in none of them after `scrub`; another tenant's partition is not rewritten by it; and a
//! session holding an older snapshot keeps the text alive until it ends, which `scrub` reports.
//! The WAL is scanned and reported, not asserted: segments are recycled, not erased, and what
//! happens to them is the operator's (AGENTS.md).
//!
//! These tests share one database with every other test, and a snapshot held by anyone else
//! delays a scrub, so they run one after the other and `scrub` is retried a bounded number of
//! times (no sleeping).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::LazyLock;

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store};
use ko_store_pg::{PgStore, ScrubReport};
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool};

use common::{ctx, meta};

static SERIAL: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

const MARKER: &str = "zebrafish4242marker";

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

/// Node versions of `c` whose stored props contain `needle`, by SQL.
async fn rows_with(pool: &PgPool, c: &TenantCtx, needle: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM node_text WHERE tenant = $1 AND (props::text LIKE '%' || $2 || '%' OR EXISTS (SELECT 1 FROM unnest(tokens) t WHERE t LIKE '%' || $2 || '%'))",
    )
    .bind(c.tenant().as_uuid())
    .bind(needle)
    .fetch_one(pool)
    .await
    .unwrap()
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

/// File path of the partition's index on `props` (the one `nodes_by_prop` reads).
async fn props_index_file(pool: &PgPool, part: &str) -> String {
    sqlx::query_scalar(
        "SELECT pg_relation_filepath(i.indexrelid) FROM pg_index i JOIN pg_class k ON k.oid = i.indexrelid \
         WHERE i.indrelid = $1::regclass AND k.relname LIKE '%props%' AND i.indisvalid",
    )
    .bind(part)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The ids `nodes_by_prop` finds for `statement == text` at `at`.
async fn by_text(s: &PgStore, c: &TenantCtx, at: &Ref, text: &str) -> Vec<NodeId> {
    s.nodes_by_prop(c, at, &TypeName::new("Claim"), "statement", &json!(text))
        .await
        .unwrap()
        .iter()
        .map(|n| n.id)
        .collect()
}

async fn checkpoint(pool: &PgPool) -> bool {
    sqlx::raw_sql("CHECKPOINT").execute(pool).await.is_ok()
}

/// `scrub`, retried (no sleeping) while someone else's old snapshot makes it incomplete.
async fn scrub_until_complete(store: &PgStore, c: &TenantCtx) -> ScrubReport {
    let mut last = None;
    for _ in 0..40 {
        let r = store.scrub(c).await.unwrap();
        if r.complete {
            return r;
        }
        last = Some(r);
        tokio::task::yield_now().await;
    }
    panic!("scrub never completed: {last:?}");
}

struct Fixture {
    db: common::TestDb,
    store: PgStore,
    c: TenantCtx,
    other: TenantCtx,
    target: Node,
}

/// Two tenants that both hold the marker; the first has five versions of a claim holding it
/// (and a later erasure commit), the second only one. Returns after the erasure commit.
async fn fixture(test: &str, pad: usize) -> Option<(Fixture, Purge, ko_kernel::CommitId)> {
    let db = common::test_db(test).await?;
    let store = db.store().await.with_auto_scrub(false);
    let c = ctx(TenantId::new());
    let other = ctx(TenantId::new());
    store.create_graph(&c, meta(0)).await.unwrap();
    store.create_graph(&other, meta(0)).await.unwrap();
    if pad > 0 {
        // Large values go to the TOAST table; keep them uncompressed so the bytes can be seen.
        for t in [&c, &other] {
            let p = partition(&db.pool, t).await;
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {p} ALTER COLUMN props SET STORAGE EXTERNAL"
            )))
            .execute(&db.pool)
            .await
            .unwrap();
        }
    }
    // Fixed filler, no randomness.
    let filler = "lorem ipsum ".repeat(pad / 12);
    let target = claim(&format!("{filler} the {MARKER} is blue"));
    put(&store, &c, 1, std::slice::from_ref(&target)).await;
    for i in 2..=5 {
        put(
            &store,
            &c,
            i,
            &[with(&target, &format!("{filler} the {MARKER} is v{i}"))],
        )
        .await;
    }
    put(
        &store,
        &other,
        1,
        &[claim(&format!("{filler} other tenant {MARKER}"))],
    )
    .await;
    // The erasure commit, then the purge boundary is its commit.
    put(&store, &c, 6, &[with(&target, "[erased]")]).await;
    let before = store.resolve(&c, &Ref::main()).await.unwrap();
    let mut purge = Purge::new(before.clone());
    purge.nodes.insert(
        target.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    Some((
        Fixture {
            db,
            store,
            c,
            other,
            target,
        },
        purge,
        before,
    ))
}

async fn scenario(test: &str, pad: usize) {
    let _serial = SERIAL.lock().await;
    let Some((f, purge, _before)) = fixture(test, pad).await else {
        return;
    };
    let (pool, store, c, other) = (&f.db.pool, &f.store, &f.c, &f.other);

    // SQL level: the text is there, and searchable.
    assert_eq!(rows_with(pool, c, MARKER).await, 5);
    let old = Ref::Commit(store.log(c, &Ref::main(), 10).await.unwrap()[5].id.clone());
    assert_eq!(
        store
            .search_text(c, &old, MARKER, None, 10)
            .await
            .unwrap()
            .len(),
        1,
        "searchable before the purge"
    );

    // The index on props answers by the old text, at every old version, before the purge.
    let filler = "lorem ipsum ".repeat(pad / 12);
    let v1 = format!("{filler} the {MARKER} is blue");
    let v3 = format!("{filler} the {MARKER} is v3");
    assert_eq!(by_text(store, c, &old, &v1).await, vec![f.target.id]);
    assert_eq!(by_text(store, c, &old, &v3).await, Vec::<NodeId>::new());
    let mid = Ref::Commit(store.log(c, &Ref::main(), 10).await.unwrap()[3].id.clone());
    assert_eq!(by_text(store, c, &mid, &v3).await, vec![f.target.id]);
    let other_text = format!("{filler} other tenant {MARKER}");
    assert!(
        by_text(store, c, &Ref::main(), &other_text)
            .await
            .is_empty()
    );
    assert_eq!(
        by_text(store, other, &Ref::main(), &other_text).await.len(),
        1
    );

    // Files, before: only meaningful if this process can read them and the pages were flushed.
    let files = common::Files::open(pool).await;
    let part = partition(pool, c).await;
    let other_part = partition(pool, other).await;
    let physical = match &files {
        Ok(fl) => {
            let flushed = checkpoint(pool).await;
            let paths = fl.of_table(pool, &part).await;
            let hit = common::scan(&paths, MARKER);
            if flushed && !hit.is_empty() {
                println!("before the purge, files with the marker: {hit:?}");
                true
            } else {
                println!(
                    "SKIPPED the file checks of {test}: checkpoint={flushed}, marker in files before the purge: {hit:?}"
                );
                false
            }
        }
        Err(e) => {
            println!("SKIPPED the file checks of {test}: {e}");
            false
        }
    };
    let index_before = props_index_file(pool, &part).await;
    let other_index_before = props_index_file(pool, &other_part).await;
    let other_path_before: String = sqlx::query_scalar("SELECT pg_relation_filepath($1::regclass)")
        .bind(&other_part)
        .fetch_one(pool)
        .await
        .unwrap();

    // The purge alone (auto scrub is off): the rows are clean, a scrub is due.
    let done = store.purge_history(c, &purge).await.unwrap();
    assert_eq!(done.versions, 5, "{done:?}");
    assert_eq!(rows_with(pool, c, MARKER).await, 0, "no row holds the text");
    assert!(
        store
            .search_text(c, &old, MARKER, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_text(c, &Ref::main(), MARKER, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        rows_with(pool, other, MARKER).await,
        1,
        "the other tenant keeps its text"
    );
    // The index on props no longer finds any erased text, at any ref.
    for text in [&v1, &v3] {
        for at in [&old, &mid, &Ref::main()] {
            assert!(
                by_text(store, c, at, text).await.is_empty(),
                "the purged text is still found by property"
            );
        }
    }
    for at in [&old, &mid, &Ref::main()] {
        assert_eq!(by_text(store, c, at, "[erased]").await, vec![f.target.id]);
    }
    assert_eq!(
        by_text(store, other, &Ref::main(), &other_text).await.len(),
        1,
        "the other tenant is found by its text"
    );
    assert!(store.scrub_pending(c).await.unwrap());
    if physical {
        let fl = files.as_ref().unwrap();
        checkpoint(pool).await;
        let hit = common::scan(&fl.of_table(pool, &part).await, MARKER);
        assert!(
            !hit.is_empty(),
            "the dead tuples are still in the files after a purge alone: that is why scrub exists"
        );
    }

    // Scrub.
    let report = scrub_until_complete(store, c).await;
    println!("scrub: {report:?}");
    assert!(!store.scrub_pending(c).await.unwrap());
    assert_eq!(rows_with(pool, c, MARKER).await, 0);
    // The scrub rewrote the props index into a new file (the old one, with the dead entries of
    // the old versions, is gone) and left the other tenant's index where it was.
    assert_ne!(index_before, props_index_file(pool, &part).await);
    assert_eq!(
        other_index_before,
        props_index_file(pool, &other_part).await
    );
    for text in [&v1, &v3] {
        assert!(by_text(store, c, &Ref::main(), text).await.is_empty());
    }
    if physical {
        let fl = files.as_ref().unwrap();
        checkpoint(pool).await;
        let paths = fl.of_table(pool, &part).await;
        assert!(
            paths.len() >= 3,
            "heap, primary key, tokens index at least: {paths:?}"
        );
        let hit = common::scan(&paths, MARKER);
        assert!(hit.is_empty(), "the marker is still in {hit:?} after scrub");
        // Only this tenant's partition was rewritten; the other one still has its text.
        let other_path_after: String =
            sqlx::query_scalar("SELECT pg_relation_filepath($1::regclass)")
                .bind(&other_part)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(
            other_path_before, other_path_after,
            "another tenant's partition was rewritten"
        );
        assert!(!common::scan(&fl.of_table(pool, &other_part).await, MARKER).is_empty());
        // The WAL is the operator's: report what is there.
        println!(
            "after scrub, WAL files holding the marker: {} (recycled, not erased; see AGENTS.md)",
            common::scan_dir(&fl.data.join("pg_wal"), MARKER)
        );
    }
    // Reads still work after the rewrite.
    let n = store
        .get_node(c, &Ref::main(), f.target.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.props["statement"], json!("[erased]"));
    f.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_then_scrub_removes_the_text_from_the_files() {
    scenario("purge_then_scrub_removes_the_text_from_the_files", 0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scrub_reaches_toasted_values() {
    scenario("scrub_reaches_toasted_values", 9_000).await;
}

/// A session with a snapshot older than the purge keeps the old tuples through any rewrite. The
/// crate cannot end that session; it says so (`complete = false`, `purge_history` fails while
/// auto scrub is on) and removes the text on the first scrub after the session is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_snapshot_keeps_the_text_until_it_ends_and_scrub_says_so() {
    let _serial = SERIAL.lock().await;
    let Some((f, purge, _)) = fixture(
        "an_older_snapshot_keeps_the_text_until_it_ends_and_scrub_says_so",
        0,
    )
    .await
    else {
        return;
    };
    let (pool, store, c) = (&f.db.pool, &f.store, &f.c);
    // The session takes its snapshot now (it reads a table unrelated to the tenant's text, so it
    // holds no lock that the rewrite waits for) and stays in its transaction.
    let mut holder = PgConnection::connect(&f.db.url).await.unwrap();
    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut holder)
        .await
        .unwrap();
    let _: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_class")
        .fetch_one(&mut holder)
        .await
        .unwrap();

    store.purge_history(c, &purge).await.unwrap();
    let report = store.scrub(c).await.unwrap();
    println!("scrub with a snapshot held: {report:?}");
    assert!(!report.complete);
    assert!(report.sessions_holding_old_snapshots >= 1, "{report:?}");
    assert!(store.scrub_pending(c).await.unwrap(), "still due");
    assert_eq!(
        rows_with(pool, c, MARKER).await,
        0,
        "SQL is clean either way"
    );
    // With auto scrub on, the purge reports that it is not finished (the job retries).
    let auto = PgStore::from_pool(pool.clone());
    let err = auto.purge_history(c, &purge).await.unwrap_err();
    assert!(err.to_string().contains("may remain"), "{err}");

    let files = common::Files::open(pool).await;
    let part = partition(pool, c).await;
    if let Ok(fl) = &files {
        checkpoint(pool).await;
        let hit = common::scan(&fl.of_table(pool, &part).await, MARKER);
        println!("with the snapshot held, files with the marker: {hit:?}");
        assert!(
            !hit.is_empty(),
            "the old tuples are kept for the old snapshot"
        );
    }
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    holder.close().await.unwrap();

    let report = scrub_until_complete(store, c).await;
    assert!(!store.scrub_pending(c).await.unwrap());
    println!("scrub after the snapshot ended: {report:?}");
    if let Ok(fl) = &files {
        checkpoint(pool).await;
        let hit = common::scan(&fl.of_table(pool, &part).await, MARKER);
        assert!(hit.is_empty(), "text left in {hit:?}");
    }
    f.db.cleanup().await;
}

/// With auto scrub on (the default) `purge_history` alone does the whole job and a second call
/// is a no-op that still finishes a scrub that is due.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_history_scrubs_by_default_and_a_retry_finishes_a_pending_scrub() {
    let _serial = SERIAL.lock().await;
    let Some((f, purge, _)) = fixture(
        "purge_history_scrubs_by_default_and_a_retry_finishes_a_pending_scrub",
        0,
    )
    .await
    else {
        return;
    };
    let (pool, c) = (&f.db.pool, &f.c);
    let auto = PgStore::from_pool(pool.clone());
    let mut done = None;
    for _ in 0..40 {
        match auto.purge_history(c, &purge).await {
            Ok(d) => {
                done = Some(d);
                break;
            }
            Err(e) => println!("retry: {e}"),
        }
        tokio::task::yield_now().await;
    }
    assert!(done.is_some(), "never finished");
    assert!(!auto.scrub_pending(c).await.unwrap());
    assert_eq!(rows_with(pool, c, MARKER).await, 0);
    // Nothing left to rewrite, nothing pending.
    let again = auto.purge_history(c, &purge).await.unwrap();
    assert_eq!(again.versions, 0);
    f.db.cleanup().await;
}
