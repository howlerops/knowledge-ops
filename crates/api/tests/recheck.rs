#![allow(clippy::unwrap_used)]
//! Spec 0199: `POST /v1/conflicts/recheck` and `GET /v1/conflicts/recheck`. Offline: the scripted
//! model of the test world, whose conflict judge is switched off while statements are saved (a
//! check that failed at the time) and back on for the pass. Memory queue always; the Postgres
//! queue (`PgJobQueue`) when `KO_TEST_DATABASE_URL` is set (skipped, saying so, without it), in a
//! schema of its own that is dropped.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::*;
use ko_control_pg::PgQueue;
use ko_models::Purpose;
use ko_worker::Worker;
use serde_json::{Value, json};

const URI: &str = "/v1/conflicts/recheck";

/// While set, the judge finds nothing (as if its replies were unusable).
fn judge_off(w: &World) {
    *w.hook.lock().unwrap() = Some(Box::new(|req| {
        (req.purpose == Purpose::ConflictCheck).then(|| Ok(json!({ "results": [] })))
    }));
}

fn judge_on(w: &World) {
    *w.hook.lock().unwrap() = None;
}

/// `pairs` disagreeing statements about Acme saved while the judge is off: 2 * pairs statements,
/// no conflict.
async fn missed(w: &World, f: &Fixture, pairs: usize) {
    judge_off(w);
    for i in 0..pairs {
        for value in ["30", "60"] {
            let statement = format!("Acme term_{i} is {value}.");
            w.tenant_claim(
                f,
                f.admin,
                &statement,
                claim(&format!("term_{i}"), value, &statement),
            )
            .await;
        }
    }
    judge_on(w);
}

async fn conflicts(w: &World, f: &Fixture) -> usize {
    let r = w.get("/v1/conflicts", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    v.as_array()
        .or_else(|| v["conflicts"].as_array())
        .map_or(0, Vec::len)
}

async fn status(w: &World, f: &Fixture) -> Value {
    let r = w.get(URI, &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// Commits on the tenant's `main`: anything a request writes, the audit entry included, is one.
async fn commits(w: &World, f: &Fixture) -> usize {
    use ko_store::Ref;
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    store.log(&sys, &Ref::main(), 100_000).await.unwrap().len()
}

async fn drain(w: &World) {
    Worker::new(w.rt.clone())
        .run_until_idle(chrono::Utc::now())
        .await;
}

#[tokio::test]
async fn a_pass_finds_what_the_save_path_missed_and_the_status_says_so() {
    let w = World::new();
    let f = w.tenant("acme-co").await;
    missed(&w, &f, 2).await;
    assert_eq!(conflicts(&w, &f).await, 0);
    let idle = status(&w, &f).await;
    assert_eq!(idle["status"], "idle");
    assert_eq!(idle["pass"], Value::Null);

    let r = w.post(URI, &f.admin_token, json!({})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let started = r.json();
    assert_eq!(started["status"], "running");
    assert_eq!(started["statements_total"], 4);
    assert!(started["pass"].is_string());
    assert!(started["max_model_calls"].as_u64().unwrap() >= 1);

    // The route answers at once; the queue works the pass.
    drain(&w).await;
    let s = status(&w, &f).await;
    assert_eq!(s["status"], "done", "{s}");
    assert_eq!(s["pass"], started["pass"]);
    assert_eq!(s["statements_checked"], 4);
    assert_eq!(s["statements_total"], 4);
    assert_eq!(s["conflicts_found"], 2);
    assert_eq!(s["contradictions_found"], 2);
    assert_eq!(s["model_calls"], 3);
    assert!(s["started_at"].is_string() && s["finished_at"].is_string());
    assert_eq!(conflicts(&w, &f).await, 2);

    // Starting a pass is in the audit ledger; reading it is not (a page polls it).
    let audit = w.get("/v1/audit", &f.admin_token).await;
    let log = audit.text();
    assert!(log.contains("audit: conflict_recheck_start"), "{log}");
    assert!(!log.contains("conflict_recheck_status"), "{log}");
    assert!(!log.contains("Acme term_"), "no statement in the ledger");

    // Asked again, nothing is new: the pass has nothing to cover and asks the model nothing.
    let again = w.post(URI, &f.admin_token, json!({})).await;
    assert_eq!(again.status, StatusCode::ACCEPTED);
    assert_eq!(again.json()["full"], false);
    drain(&w).await;
    let s2 = status(&w, &f).await;
    assert_eq!(s2["status"], "done");
    assert_ne!(s2["pass"], s["pass"]);
    assert_eq!(s2["statements_total"], 0);
    assert_eq!(s2["model_calls"], 0);
    assert_eq!(s2["conflicts_found"], 0);
    assert_eq!(conflicts(&w, &f).await, 2);

    // `full` asks about everything again, and still records nothing twice.
    let full = w.post(URI, &f.admin_token, json!({ "full": true })).await;
    assert_eq!(full.status, StatusCode::ACCEPTED, "{}", full.text());
    assert_eq!(full.json()["full"], true);
    drain(&w).await;
    let s3 = status(&w, &f).await;
    assert_eq!(s3["status"], "done");
    assert_eq!(s3["full"], true);
    assert_eq!(s3["statements_total"], 4);
    assert_eq!(s3["model_calls"], 3);
    assert_eq!(s3["conflicts_found"], 0);
    assert_eq!(conflicts(&w, &f).await, 2);
}

#[tokio::test]
async fn reading_the_status_writes_nothing() {
    let w = World::new();
    let f = w.tenant("acme-co").await;
    missed(&w, &f, 1).await;
    assert_eq!(status(&w, &f).await["status"], "idle");
    let before = commits(&w, &f).await;
    for _ in 0..5 {
        assert_eq!(status(&w, &f).await["status"], "idle");
    }
    assert_eq!(commits(&w, &f).await, before, "idle reads leave no commit");

    let r = w.post(URI, &f.admin_token, json!({})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    drain(&w).await;
    assert_eq!(status(&w, &f).await["status"], "done");
    let before = commits(&w, &f).await;
    for _ in 0..5 {
        assert_eq!(status(&w, &f).await["status"], "done");
    }
    assert_eq!(
        commits(&w, &f).await,
        before,
        "reads of a pass leave no commit"
    );
    let audit = w.get("/v1/audit", &f.admin_token).await;
    assert!(!audit.text().contains("conflict_recheck_status"));
}

#[tokio::test]
async fn only_an_admin_may_ask_and_a_bad_ceiling_is_refused() {
    let w = World::new();
    let f = w.tenant("acme-co").await;
    let (_, member) = w.member(&f, "Bo", None, &[]).await;
    assert_eq!(
        w.post(URI, &member, json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(w.get(URI, &member).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(Method::POST, URI, None, Some(json!({})),)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    for bad in [
        json!({ "max_model_calls": 0 }),
        json!({ "max_model_calls": 1_000_000_000u64 }),
        json!({ "max_model_calls": "many" }),
        json!({ "cap": 3 }),
    ] {
        let r = w.post(URI, &f.admin_token, bad.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.text());
    }
    // Nothing was started by any of them.
    assert_eq!(status(&w, &f).await["status"], "idle");
}

#[tokio::test]
async fn it_stops_at_the_ceiling_and_says_so() {
    let w = World::new();
    let f = w.tenant("acme-co").await;
    missed(&w, &f, 5).await; // 10 statements
    let r = w
        .post(URI, &f.admin_token, json!({ "max_model_calls": 4 }))
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    assert_eq!(r.json()["max_model_calls"], 4);
    drain(&w).await;
    let s = status(&w, &f).await;
    assert_eq!(s["status"], "stopped_at_cap", "{s}");
    assert_eq!(s["model_calls"], 4);
    assert_eq!(s["max_model_calls"], 4);
    assert_eq!(
        s["statements_checked"], 5,
        "the first statement of the pass makes no call"
    );
    assert_eq!(s["statements_total"], 10);
    assert!(s["finished_at"].is_string());
    // A stopped pass is not running: another may be started, with room to finish. It covers
    // only what the first did not reach.
    let r = w
        .post(URI, &f.admin_token, json!({ "max_model_calls": 100 }))
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    drain(&w).await;
    let s = status(&w, &f).await;
    assert_eq!(s["status"], "done");
    assert_eq!(s["statements_total"], 5);
    assert_eq!(conflicts(&w, &f).await, 5);
}

#[tokio::test]
async fn another_tenant_sees_nothing_of_it() {
    let w = World::new();
    let a = w.tenant("acme-co").await;
    let b = w.tenant("beta-co").await;
    missed(&w, &a, 1).await;
    missed(&w, &b, 1).await;
    assert_eq!(
        w.post(URI, &a.admin_token, json!({})).await.status,
        StatusCode::ACCEPTED
    );
    drain(&w).await;
    assert_eq!(status(&w, &a).await["status"], "done");
    assert_eq!(conflicts(&w, &a).await, 1);
    assert_eq!(status(&w, &b).await["status"], "idle");
    assert_eq!(conflicts(&w, &b).await, 0);
}

/// The flow with nobody running the queue, so that a pass can be seen while it runs.
async fn running_is_409_and_the_worker_finishes_it(w: World) {
    let f = w.tenant("acme-co").await;
    missed(&w, &f, 3).await;
    let r = w.post(URI, &f.admin_token, json!({})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let pass = r.json()["pass"].clone();
    let s = status(&w, &f).await;
    assert_eq!(s["status"], "running");
    assert_eq!(s["statements_checked"], 0);
    assert_eq!(s["statements_total"], 6);

    let second = w.post(URI, &f.admin_token, json!({})).await;
    assert_eq!(second.status, StatusCode::CONFLICT, "{}", second.text());
    assert_eq!(second.json()["code"], "recheck_running");
    assert_eq!(second.json()["details"]["pass"], pass);
    assert_eq!(status(&w, &f).await["pass"], pass, "still the first pass");

    drain(&w).await;
    let s = status(&w, &f).await;
    assert_eq!(s["status"], "done", "{s}");
    assert_eq!(s["pass"], pass);
    assert_eq!(s["conflicts_found"], 3);
    assert_eq!(conflicts(&w, &f).await, 3);
    // Over, so it may be asked for again.
    assert_eq!(
        w.post(URI, &f.admin_token, json!({})).await.status,
        StatusCode::ACCEPTED
    );
    drain(&w).await;
    assert_eq!(status(&w, &f).await["conflicts_found"], 0);
}

fn manual() -> WorldOptions {
    WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    }
}

#[tokio::test]
async fn a_running_pass_is_409_and_the_worker_finishes_it_on_the_memory_queue() {
    running_is_409_and_the_worker_finishes_it(World::with_options(manual())).await;
}

#[tokio::test]
async fn a_running_pass_is_409_and_the_worker_finishes_it_on_the_postgres_queue() {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!(
            "SKIPPED a_running_pass_is_409_and_the_worker_finishes_it_on_the_postgres_queue: \
             KO_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let schema = format!("ko_w199_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let mut url = url::Url::parse(&base).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema}"));
    let pool = ko_control_pg::connect(url.as_str()).await.unwrap();
    ko_control_pg::migrate(&pool).await.unwrap();
    let queue = Arc::new(ko_api::PgJobQueue::new(Arc::new(PgQueue::new(
        pool.clone(),
    ))));
    let world = World::with_options(WorldOptions {
        queue: Some(queue),
        ..manual()
    });
    let outcome = tokio::spawn(running_is_409_and_the_worker_finishes_it(world)).await;
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    outcome.unwrap();
}
