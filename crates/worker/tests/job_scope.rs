#![allow(clippy::unwrap_used)]
//! Spec 0155: a worker job runs in a read scope, so a question it puts to the store twice is
//! asked once. Statements are counted at the wire (a TCP relay in front of Postgres, as in
//! `crates/store-pg/tests/get_nodes.rs`). Needs `KO_TEST_DATABASE_URL`; skipped without it.
//! Only bounds are asserted (the numbers are printed with `--nocapture`).

mod common;

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use ko_answer::CollectSteps;
use ko_kernel::*;
use ko_store::{Ref, Store, job_reads};
use ko_store_pg::PgStore;
use ko_worker::{Job, JobQueue, Worker};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Relays connections to `target`, counting the statements the client runs (`Execute` and
/// simple `Query` messages).
async fn relay(target: (String, u16)) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let Ok(server) = TcpStream::connect((target.0.as_str(), target.1)).await else {
                return;
            };
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let counter = Arc::clone(&counter);
            tokio::spawn(async move {
                let mut head = [0u8; 4];
                if cr.read_exact(&mut head).await.is_err() {
                    return;
                }
                let len = u32::from_be_bytes(head) as usize;
                let mut rest = vec![0u8; len.saturating_sub(4)];
                if cr.read_exact(&mut rest).await.is_err() {
                    return;
                }
                let _ = sw.write_all(&head).await;
                let _ = sw.write_all(&rest).await;
                loop {
                    let mut tag = [0u8; 1];
                    if cr.read_exact(&mut tag).await.is_err() {
                        return;
                    }
                    let mut lenb = [0u8; 4];
                    if cr.read_exact(&mut lenb).await.is_err() {
                        return;
                    }
                    let n = u32::from_be_bytes(lenb) as usize;
                    let mut body = vec![0u8; n.saturating_sub(4)];
                    if cr.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    if tag[0] == b'E' || tag[0] == b'Q' {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    if sw.write_all(&tag).await.is_err()
                        || sw.write_all(&lenb).await.is_err()
                        || sw.write_all(&body).await.is_err()
                    {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut sr, &mut cw).await;
            });
        }
    });
    (port, count)
}

struct Pg {
    store: Arc<PgStore>,
    count: Arc<AtomicUsize>,
    admin: sqlx::PgPool,
    schema: String,
}

impl Pg {
    fn n(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    async fn cleanup(self) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&self.admin)
        .await
        .unwrap();
    }
}

async fn pg(test: &str) -> Option<Pg> {
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
        return None;
    };
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let schema = format!("ko_w_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let opts = PgConnectOptions::from_str(&url)
        .unwrap()
        .options([("search_path", schema.as_str())]);
    let plain = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(opts.clone())
        .await
        .unwrap();
    PgStore::from_pool(plain).migrate().await.unwrap();
    let target = (opts.get_host().to_owned(), opts.get_port());
    let (port, count) = relay(target).await;
    let via = opts
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(PgSslMode::Disable);
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(via)
        .await
        .unwrap();
    Some(Pg {
        store: Arc::new(PgStore::from_pool(pool)),
        count,
        admin,
        schema,
    })
}

fn extraction_of(n: usize) -> serde_json::Value {
    let claims: Vec<_> = (0..n)
        .map(|i| {
            json!({
                "subject": "acme", "predicate": format!("term_{i}"), "object_ref": null,
                "object_value": format!("v{i}"), "statement": format!("Acme term {i}."),
                "kind": "fact", "source": i as i64 + 1
            })
        })
        .collect();
    extraction(claims)
}

/// A tenant on the Postgres store, `sources` saved sources queued for one coalesced ingest, and
/// the statements the worker (read scopes on or off) sends to run them and what they queue.
async fn ingest_statements(pg: &Pg, scopes: bool, slug: &str) -> usize {
    let e = env();
    let rt = e.runtime_over(pg.store.clone(), Setup::default());
    let e = Env { rt, ..e };
    let t = e.tenant_on(slug, false, &*pg.store).await;
    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(t.source(&format!("Acme term {i} is v{i}"), None).await);
    }
    e.script_ok(extraction_of(4));
    for id in &ids {
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![*id],
                cause: Cause::Human,
            })
            .await
            .unwrap();
    }
    let worker = Worker::new(e.rt.clone())
        .with_max_coalesced(20)
        .with_read_scopes(scopes);
    let before = pg.n();
    worker.run_until_idle(ts()).await;
    let used = pg.n() - before;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(
        t.all::<Claim>().await.len(),
        4,
        "the group's claims are written"
    );
    used
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ingest_group_sends_fewer_statements_in_a_scope() {
    let Some(pg) = pg("an_ingest_group_sends_fewer_statements_in_a_scope").await else {
        return;
    };
    let off = ingest_statements(&pg, false, "off-co").await;
    let on = ingest_statements(&pg, true, "on-co").await;
    eprintln!("ingest group (4 sources): {off} statements without a scope, {on} with");
    assert!(on < off, "{on} < {off}");
    assert!(
        on * 10 <= off * 9,
        "at least a tenth fewer statements: {on} of {off}"
    );
    pg.cleanup().await;
}

/// The statements one Remember job sends, with or without a scope.
async fn remember_statements(pg: &Pg, scopes: bool, slug: &str) -> usize {
    let e = env();
    let rt = e.runtime_over(pg.store.clone(), Setup::default());
    let e = Env { rt, ..e };
    let t = e.tenant_on(slug, false, &*pg.store).await;
    *e.router_reply.lock().unwrap() = json!({
        "ack": "Noted.", "plan": "answer", "clarifying_question": null,
        "search_terms": [], "types": [],
        "standalone_question": "", "intent": "preference", "noted": "keep answers short"
    });
    let ctx = t.admin_ctx();
    let thread = t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();
    let asked =
        t.rt.chat_ask(&ctx, thread.id, "keep answers short", &sink, ts())
            .await
            .unwrap();
    let job = e.queue.next().await.unwrap();
    assert_eq!(
        job.job,
        Job::Remember {
            tenant: t.id(),
            turn: asked.turn.id
        }
    );
    e.queue.done(job.id).await;
    e.queue.enqueue(job.job.clone()).await.unwrap();
    let worker = Worker::new(e.rt.clone()).with_read_scopes(scopes);
    let before = pg.n();
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    let used = pg.n() - before;
    assert!(e.queue.dead().await.is_empty());
    used
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remember_job_sends_fewer_statements_in_a_scope() {
    let Some(pg) = pg("a_remember_job_sends_fewer_statements_in_a_scope").await else {
        return;
    };
    let off = remember_statements(&pg, false, "off-co").await;
    let on = remember_statements(&pg, true, "on-co").await;
    eprintln!("remember job: {off} statements without a scope, {on} with");
    assert!(on < off, "{on} < {off}");
    pg.cleanup().await;
}

/// The statements a job that is not scoped sends do not depend on the switch: an erasure
/// follow-up (`Settle` of a commit, `PurgeErased`) runs without a scope either way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settle_and_purge_jobs_run_without_a_scope() {
    assert!(!ko_worker::uses_read_scope(&Job::Settle {
        tenant: TenantId::new(),
        commit: CommitId::new("c"),
    }));
    let Some(pg) = pg("settle_and_purge_jobs_run_without_a_scope").await else {
        return;
    };
    let mut used = Vec::new();
    for (scopes, slug) in [(false, "off-co"), (true, "on-co")] {
        let e = env();
        let rt = e.runtime_over(pg.store.clone(), Setup::default());
        let e = Env { rt, ..e };
        let t = e.tenant_on(slug, false, &*pg.store).await;
        let src = t.source("Acme pays net 30", None).await;
        e.script_ok(extraction_of(1));
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![src],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        let worker = Worker::new(e.rt.clone()).with_read_scopes(scopes);
        worker.run_until_idle(ts()).await;
        let head = pg.store.resolve(&t.sys(), &Ref::main()).await.unwrap();
        for job in [
            Job::Settle {
                tenant: t.id(),
                commit: head.clone(),
            },
            Job::PurgeErased { tenant: t.id() },
        ] {
            e.queue.enqueue(job).await.unwrap();
            let before = pg.n();
            assert_eq!(worker.run_until_idle(ts()).await, 1);
            used.push(pg.n() - before);
        }
        assert!(e.queue.dead().await.is_empty());
    }
    eprintln!("settle, purge: {used:?}");
    assert_eq!(
        used[0..2],
        used[2..4],
        "the switch changes nothing for them"
    );
    pg.cleanup().await;
}

/// A job that fails leaves nothing behind: its memory is gone with its attempt, the next
/// attempt starts empty, and a scope around the worker (the caller's) never receives it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_job_leaves_no_memory() {
    let Some(pg) = pg("a_failed_job_leaves_no_memory").await else {
        return;
    };
    let e = env();
    let rt = e.runtime_over(pg.store.clone(), Setup::default());
    let e = Env { rt, ..e };
    let t = e.tenant_on("fail-co", false, &*pg.store).await;
    let src = t.source("Acme pays net 30", None).await;
    e.script_err("model is down");
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let worker = Worker::new(e.rt.clone());
    let kept = job_reads::scope(async {
        let ran = worker.run_once(ts()).await;
        assert!(ran);
        job_reads::stats()
    })
    .await;
    assert_eq!(
        kept.map(|s| s.entries),
        Some(0),
        "nothing reached the caller's scope"
    );
    assert!(!job_reads::is_active());
    assert_eq!(job_reads::stats(), None);
    // The job failed once and waits for its retry.
    assert_eq!(e.queue.dead().await.len(), 0);

    // The retry succeeds, and reads what the store holds, not what the first attempt saw.
    e.script_ok(extraction_of(1));
    worker.run_until_idle(ts()).await;
    assert_eq!(t.all::<Claim>().await.len(), 1);
    pg.cleanup().await;
}
