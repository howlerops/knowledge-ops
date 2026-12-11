//! Spec 0193: the server's `ScrubbingStore` steps the scrub. A tenant whose scrub fits in the
//! purge job's time finishes in the call; one that does not (budget zero here) gets its rows
//! rewritten, answers "pending" (`Unsupported`), and finishes in a background task of the
//! process, after which the retry of the purge succeeds without copying anything.
//!
//! Needs `KO_TEST_DATABASE_URL` (skipped, saying so, without it); makes its own schema.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code, unreachable_pub)]
#[path = "../src/main.rs"]
mod server_main;

use std::time::Duration;

use ko_kernel::{
    Actor, BranchName, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store, StoreError};
use ko_store_pg::PgStore;
use serde_json::json;
use server_main::ScrubbingStore;
use sqlx::PgPool;

fn meta(i: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: ko_kernel::Cause::Human,
        message: format!("m{i}"),
        derived_from: vec![],
        at: chrono::DateTime::from_timestamp(1_700_000_000 + i, 0).unwrap(),
    }
}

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

async fn put(s: &dyn Store, c: &TenantCtx, i: i64, n: &Node) {
    let mut cs = ChangeSet::new();
    cs.put_node(n.clone());
    s.commit(c, &BranchName::main(), None, cs, meta(i))
        .await
        .unwrap();
}

async fn run(test: &str, budget: Duration) {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
        return;
    };
    let admin = PgPool::connect(&base).await.unwrap();
    let schema = format!("ko_s193_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let mut url = url::Url::parse(&base).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema}"));
    let outcome = tokio::spawn(body(url.to_string(), budget)).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn body(url: String, budget: Duration) {
    let pg = PgStore::connect(&url).await.unwrap();
    pg.migrate().await.unwrap();
    let inspect = pg.clone();
    let wrapper = ScrubbingStore::new(pg).without_waits().with_budget(budget);
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    wrapper.create_graph(&ctx, meta(0)).await.unwrap();
    let target = claim("the zqxscrub marker");
    put(&wrapper, &ctx, 1, &target).await;
    for i in 0..40 {
        put(&wrapper, &ctx, 2 + i, &claim(&format!("filler {i}"))).await;
    }
    let mut erased = target.clone();
    erased
        .props
        .insert("statement".to_owned(), json!("[erased]"));
    put(&wrapper, &ctx, 100, &erased).await;
    let before = wrapper.resolve(&ctx, &Ref::main()).await.unwrap();
    let mut purge = Purge::new(before);
    purge.nodes.insert(
        target.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );

    let first = wrapper.purge_history(&ctx, &purge).await;
    if budget.is_zero() {
        // Rows rewritten, scrub handed to the background: pending, not an error.
        assert!(matches!(first, Err(StoreError::Unsupported)), "{first:?}");
        assert!(inspect.scrub_pending(&ctx).await.unwrap() || !wrapper.scrub_running(ctx.tenant()));
        let mut done = false;
        for _ in 0..2_000 {
            if !inspect.scrub_pending(&ctx).await.unwrap() {
                done = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(done, "the background scrub finished");
        let again = wrapper.purge_history(&ctx, &purge).await.unwrap();
        assert_eq!(again.versions, 0, "the retry rewrites nothing");
    } else {
        assert_eq!(first.unwrap().versions, 1);
        assert!(!inspect.scrub_pending(&ctx).await.unwrap());
    }
    assert!(!inspect.scrub_in_progress(&ctx).await.unwrap());
    let n = wrapper
        .get_node(&ctx, &Ref::main(), target.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.props["statement"], json!("[erased]"));
    // Commits go on after the swap.
    put(&wrapper, &ctx, 200, &claim("after")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scrub_that_fits_in_the_job_finishes_in_the_call() {
    run("fits_in_the_job", Duration::from_secs(30)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scrub_that_does_not_fit_goes_on_in_the_background_and_the_retry_finishes_it() {
    run("goes_on_in_the_background", Duration::ZERO).await;
}
