//! Spec 0157: `node_text.ty` and the typed index. A database made before the column is
//! migrated (rows filled in, index built and attached), a store that started before the
//! migration writes without the column and its rows are still found, and a version whose `ty`
//! is NULL is found by a read of its type.
#![allow(clippy::unwrap_used)]

mod common;

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_pg::PgStore;
use serde_json::json;
use sqlx::PgPool;

use common::{ctx, meta};

fn node(ty: &str, who: &str, i: usize) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [
            ("person".to_owned(), json!(who)),
            ("text".to_owned(), json!(format!("t{i}"))),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn null_types(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM node_text WHERE ty IS NULL")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn memories(s: &PgStore, c: &ko_kernel::TenantCtx, who: &str) -> usize {
    s.nodes_by_prop(
        c,
        &Ref::main(),
        &TypeName::new("Memory"),
        "person",
        &json!(who),
    )
    .await
    .unwrap()
    .len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_fills_in_the_type_and_a_null_type_is_still_found() {
    let Some(db) = common::test_db("migrate_fills_in_the_type").await else {
        return;
    };
    sqlx::raw_sql(include_str!("fixtures/schema_0118.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    // A store that started before the migration: no `ty` column yet.
    let old = PgStore::from_pool(db.pool.clone());
    let c = ctx(TenantId::new());
    old.create_graph(&c, meta(0)).await.unwrap();
    let mut t = 0;
    for chunk in 0..3 {
        let mut cs = ChangeSet::new();
        for i in 0..4 {
            cs.put_node(node("Memory", "p1", chunk * 10 + i));
            cs.put_node(node("Turn", "p1", chunk * 10 + i));
        }
        t += 1;
        old.commit(&c, &BranchName::main(), None, cs, meta(t))
            .await
            .unwrap();
    }
    let has_column: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = 'node_text'::regclass AND attname = 'ty')",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(!has_column, "the old schema has no ty column");

    old.migrate().await.unwrap();
    assert_eq!(null_types(&db.pool).await, 0, "every row has its type");
    let typed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_inherits ii JOIN pg_index x ON x.indexrelid = ii.inhrelid \
         WHERE ii.inhparent = 'node_text_typed'::regclass AND x.indisvalid",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(typed, 1);
    assert_eq!(memories(&old, &c, "p1").await, 12);

    // The same store writes the column now.
    let mut cs = ChangeSet::new();
    cs.put_node(node("Memory", "p1", 100));
    old.commit(&c, &BranchName::main(), None, cs, meta(10))
        .await
        .unwrap();
    assert_eq!(null_types(&db.pool).await, 0);
    assert_eq!(memories(&old, &c, "p1").await, 13);

    // A version written without a type (a build from before the column, after the backfill) is
    // found by the read of its type, and not by the read of another.
    sqlx::query("UPDATE node_text SET ty = NULL WHERE node_id = (SELECT node_id FROM node_versions WHERE ty = 'Memory' LIMIT 1)")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(null_types(&db.pool).await, 1);
    assert_eq!(memories(&old, &c, "p1").await, 13);
    let turns = old
        .nodes_by_prop(
            &c,
            &Ref::main(),
            &TypeName::new("Turn"),
            "person",
            &json!("p1"),
        )
        .await
        .unwrap();
    assert_eq!(turns.len(), 12);

    // Migrating again changes nothing and is cheap.
    old.migrate().await.unwrap();
    assert_eq!(memories(&old, &c, "p1").await, 13);
    db.cleanup().await;
}
