//! Every transaction that writes graph state pins `synchronous_commit = on`, whatever the
//! session says, so a call that returned is on disk; and `migrate` is idempotent and safe to run
//! from several places at once.
#![allow(clippy::unwrap_used)]

mod common;

use std::str::FromStr;

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Purge, Replacement, Store};
use ko_store_pg::PgStore;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use common::{ctx, meta};

fn node(text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_pin_synchronous_commit_on_whatever_the_session_says() {
    let Some(db) =
        common::test_db("writes_pin_synchronous_commit_on_whatever_the_session_says").await
    else {
        return;
    };
    // A pool whose sessions have synchronous commit off: what a careless deployment could set.
    let opts = PgConnectOptions::from_str(&db.url).unwrap().options([
        ("search_path", db.schema.as_str()),
        ("synchronous_commit", "off"),
    ]);
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect_with(opts)
        .await
        .unwrap();
    let off: String = sqlx::query_scalar("SHOW synchronous_commit")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(off, "off", "fixture: the session default is off");

    PgStore::from_pool(pool.clone()).migrate().await.unwrap();
    // A trigger records the setting in force inside every transaction that writes a commit row.
    sqlx::raw_sql(
        "CREATE TABLE sc_log (setting text NOT NULL, op text NOT NULL); \
         CREATE FUNCTION sc_rec() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           INSERT INTO sc_log VALUES (current_setting('synchronous_commit'), TG_OP); RETURN NEW; END $$; \
         CREATE TRIGGER sc_commits AFTER INSERT OR UPDATE ON commits FOR EACH ROW EXECUTE FUNCTION sc_rec();",
    )
    .execute(&pool)
    .await
    .unwrap();

    for group in [false, true] {
        let store = PgStore::from_pool(pool.clone()).with_group_commit(group);
        let c = ctx(TenantId::new());
        store.create_graph(&c, meta(0)).await.unwrap();
        let n = node("secret zebrafish");
        let mut cs = ChangeSet::new();
        cs.put_node(n.clone());
        let c1 = store
            .commit(&c, &BranchName::main(), None, cs, meta(1))
            .await
            .unwrap();
        store
            .create_branch(&c, &BranchName::new("b").unwrap(), &ko_store::Ref::main())
            .await
            .unwrap();
        let mut cs = ChangeSet::new();
        let mut n2 = n.clone();
        n2.props.insert("t".to_owned(), json!("[erased]"));
        cs.put_node(n2);
        store
            .commit(&c, &BranchName::new("b").unwrap(), None, cs, meta(2))
            .await
            .unwrap();
        let mut cs = ChangeSet::new();
        cs.put_node(node("on main"));
        store
            .commit(&c, &BranchName::main(), None, cs, meta(3))
            .await
            .unwrap();
        store
            .merge(
                &c,
                &BranchName::new("b").unwrap(),
                &BranchName::main(),
                &[],
                meta(4),
            )
            .await
            .unwrap();
        let head = store.resolve(&c, &ko_store::Ref::main()).await.unwrap();
        let mut purge = Purge::new(head);
        purge.nodes.insert(
            n.id,
            Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
        );
        let _ = c1;
        common::purge_history(&store, &c, &purge).await.unwrap();
    }
    let seen: Vec<(String, i64)> =
        sqlx::query_as("SELECT setting, count(*) FROM sc_log GROUP BY setting ORDER BY setting")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(seen.len(), 1, "every write ran with one setting: {seen:?}");
    assert_eq!(seen[0].0, "on", "{seen:?}");
    assert!(
        seen[0].1 >= 10,
        "create, commit, branch commits, merge and purge were all seen: {seen:?}"
    );
    pool.close().await;
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_is_idempotent_and_safe_to_run_at_once() {
    let Some(db) = common::test_db("migrate_is_idempotent_and_safe_to_run_at_once").await else {
        return;
    };
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let s = PgStore::from_pool(db.pool.clone());
        tasks.push(tokio::spawn(async move { s.migrate().await }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    let store = PgStore::from_pool(db.pool.clone());
    store.migrate().await.unwrap();
    let c = ctx(TenantId::new());
    store.create_graph(&c, meta(0)).await.unwrap();
    // Migrating again with data present changes nothing.
    store.migrate().await.unwrap();
    assert!(store.graph_exists(&c).await.unwrap());
    assert!(!store.scrub_pending(&c).await.unwrap());
    db.cleanup().await;
}
