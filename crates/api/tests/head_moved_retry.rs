#![allow(clippy::unwrap_used)]
//! Spec 0114: interactive writes do not hand `head_moved` to the client.
//!
//! On a store whose commits are slow, a request's commit often finds that another writer moved
//! the head first. The routes that create a thread, create / start / answer / finish an
//! interview, decide on an interview and upload a file run the write again; past their bound
//! they answer `503` with a retryable code, never `409 head_moved`. The store below makes
//! commits lose the race on demand (a count, no clock) and yields before each commit so that
//! concurrent writers really do overtake each other. Nothing sleeps; the model is the mock.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::StatusCode;
use common::*;
use ko_models::{ChatRequest, Purpose};
use serde_json::{Value, json};

mod lossy {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use chrono::{DateTime, Utc};
    use ko_kernel::*;
    use ko_store::{
        BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
        SearchHit, Store, StoreError,
    };

    /// Commits whose message starts with a listed prefix lose the race for the head `losses`
    /// times in a row (counted per prefix, across all writers), then one goes through.
    struct Rule {
        losses: usize,
        streak: HashMap<String, usize>,
    }

    pub struct Lossy {
        inner: MemoryStore,
        rules: Mutex<HashMap<String, Rule>>,
        /// Yield to other tasks before every commit (a commit that takes a while).
        pub slow: AtomicBool,
        /// The messages of the commits that went through, in order.
        pub landed: Mutex<Vec<String>>,
    }

    impl Lossy {
        pub fn new() -> Self {
            Self {
                inner: MemoryStore::new(),
                rules: Mutex::new(HashMap::new()),
                slow: AtomicBool::new(true),
                landed: Mutex::new(Vec::new()),
            }
        }

        /// Every commit whose message starts with `prefix` loses `losses` races before it goes
        /// through. `usize::MAX` loses always.
        pub fn lose(&self, prefix: &str, losses: usize) {
            self.rules.lock().unwrap().insert(
                prefix.to_owned(),
                Rule {
                    losses,
                    streak: HashMap::new(),
                },
            );
        }

        pub fn stop_losing(&self, prefix: &str) {
            self.rules.lock().unwrap().remove(prefix);
        }

        pub fn loses(&self, message: &str) -> bool {
            let mut rules = self.rules.lock().unwrap();
            for (prefix, rule) in rules.iter_mut() {
                if message.starts_with(prefix.as_str()) {
                    let streak = rule.streak.entry(prefix.clone()).or_insert(0);
                    if *streak < rule.losses {
                        *streak += 1;
                        return true;
                    }
                    *streak = 0;
                    return false;
                }
            }
            false
        }

        pub fn count(&self, prefix: &str) -> usize {
            self.landed
                .lock()
                .unwrap()
                .iter()
                .filter(|m| m.starts_with(prefix))
                .count()
        }
    }

    #[async_trait::async_trait]
    impl Store for Lossy {
        async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
            self.inner.create_graph(c, m).await
        }
        async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
            self.inner.graph_exists(c).await
        }
        async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
            self.inner.branches(c).await
        }
        async fn create_branch(
            &self,
            c: &TenantCtx,
            n: &BranchName,
            f: &Ref,
        ) -> Result<BranchInfo, StoreError> {
            self.inner.create_branch(c, n, f).await
        }
        async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
            self.inner.delete_branch(c, n).await
        }
        async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
            self.inner.resolve(c, at).await
        }
        async fn commit(
            &self,
            c: &TenantCtx,
            b: &BranchName,
            h: Option<&CommitId>,
            ch: ChangeSet,
            m: CommitMeta,
        ) -> Result<Commit, StoreError> {
            if self.slow.load(Ordering::SeqCst) {
                // A commit that takes a while: other writers' tasks run, and move the head.
                tokio::task::yield_now().await;
            }
            if self.loses(&m.message) {
                return Err(StoreError::HeadMoved {
                    expected: "a".into(),
                    actual: "b".into(),
                });
            }
            let message = m.message.clone();
            let commit = self.inner.commit(c, b, h, ch, m).await?;
            self.landed.lock().unwrap().push(message);
            Ok(commit)
        }
        async fn merge(
            &self,
            c: &TenantCtx,
            s: &BranchName,
            t: &BranchName,
            r: &[MergeResolution],
            m: CommitMeta,
        ) -> Result<MergeOutcome, StoreError> {
            self.inner.merge(c, s, t, r, m).await
        }
        async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
            self.inner.get_commit(c, id).await
        }
        async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
            self.inner.log(c, at, l).await
        }
        async fn commit_at(
            &self,
            c: &TenantCtx,
            b: &BranchName,
            at: DateTime<Utc>,
        ) -> Result<Option<CommitId>, StoreError> {
            self.inner.commit_at(c, b, at).await
        }
        async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
            self.inner.diff(c, f, t).await
        }
        async fn get_node(
            &self,
            c: &TenantCtx,
            at: &Ref,
            id: NodeId,
        ) -> Result<Option<Node>, StoreError> {
            self.inner.get_node(c, at, id).await
        }
        async fn get_edge(
            &self,
            c: &TenantCtx,
            at: &Ref,
            id: EdgeId,
        ) -> Result<Option<Edge>, StoreError> {
            self.inner.get_edge(c, at, id).await
        }
        async fn nodes_by_type(
            &self,
            c: &TenantCtx,
            at: &Ref,
            ty: &TypeName,
        ) -> Result<Vec<Node>, StoreError> {
            self.inner.nodes_by_type(c, at, ty).await
        }
        async fn edges_from(
            &self,
            c: &TenantCtx,
            at: &Ref,
            n: NodeId,
            ty: Option<&str>,
        ) -> Result<Vec<Edge>, StoreError> {
            self.inner.edges_from(c, at, n, ty).await
        }
        async fn edges_to(
            &self,
            c: &TenantCtx,
            at: &Ref,
            n: NodeId,
            ty: Option<&str>,
        ) -> Result<Vec<Edge>, StoreError> {
            self.inner.edges_to(c, at, n, ty).await
        }
        async fn search_text(
            &self,
            c: &TenantCtx,
            at: &Ref,
            q: &str,
            t: Option<&[TypeName]>,
            l: usize,
        ) -> Result<Vec<SearchHit>, StoreError> {
            self.inner.search_text(c, at, q, t, l).await
        }
        async fn purge_history(
            &self,
            c: &TenantCtx,
            p: &ko_store::Purge,
        ) -> Result<ko_store::Purged, StoreError> {
            self.inner.purge_history(c, p).await
        }
        async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
            self.inner.redacted_commits(c).await
        }
        async fn purge_blocked(
            &self,
            c: &TenantCtx,
        ) -> Result<Option<ko_store::PurgeBlock>, StoreError> {
            self.inner.purge_blocked(c).await
        }
    }
}

use lossy::Lossy;

/// The commit messages of the writes under test.
const PREFIXES: [&str; 7] = [
    "create chat thread",
    "self-started interview",
    "start interview",
    "questions asked",
    "interview reply",
    "interview work",
    "upload file",
];

fn fact(i: usize) -> String {
    format!("Acme fact zqf{i:04}z holds")
}

fn token(i: usize) -> String {
    format!("zqf{i:04}z")
}

/// An extractor that makes one claim per source, named after the token in the source's text.
fn model(down: &AtomicBool, req: &ChatRequest) -> Option<Result<Value, String>> {
    if req.purpose == Purpose::Interview && down.load(Ordering::SeqCst) {
        return Some(Err("the interviewer is down".to_owned()));
    }
    if req.purpose != Purpose::Extraction {
        return None;
    }
    let text: String = req
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    let mut claims = Vec::new();
    let mut parts = text.split("<<<source\n");
    let mut before = parts.next().unwrap_or_default();
    for part in parts {
        let n: usize = before
            .rsplit_once('[')
            .and_then(|(_, rest)| rest.split_once(']'))
            .and_then(|(n, _)| n.parse().ok())
            .unwrap_or(1);
        let (body, rest) = part.split_once("\nsource>>>").unwrap_or((part, ""));
        let word = body
            .split_whitespace()
            .find(|w| w.starts_with("zqf"))
            .unwrap_or("zqf0000z");
        claims.push(json!({
            "subject": "acme", "predicate": format!("fact_{word}"), "object_ref": null,
            "object_value": word, "statement": body.trim(), "kind": "fact", "source": n
        }));
        before = rest;
    }
    Some(Ok(json!({
        "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
        "claims": claims, "questions": []
    })))
}

/// The world, and a switch that makes the interviewer's model call fail while it is true.
fn world_with_switch(store: &Arc<Lossy>) -> (Arc<World>, Arc<AtomicBool>) {
    let down = Arc::new(AtomicBool::new(false));
    let w = Arc::new(World::with_options(WorldOptions {
        vault: true,
        store: Some(store.clone()),
        ..WorldOptions::default()
    }));
    let switch = down.clone();
    *w.hook.lock().unwrap() = Some(Box::new(move |req| model(&switch, req)));
    (w, down)
}

fn world(store: &Arc<Lossy>) -> Arc<World> {
    world_with_switch(store).0
}

const BOUNDARY: &str = "----ko-test-boundary";

async fn upload_text(w: &World, token: &str, name: &str) -> Resp {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\ncompany\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\nText of {name}.\n\r\n--{BOUNDARY}--\r\n"
        )
        .as_bytes(),
    );
    w.post_bytes(
        "/v1/files",
        token,
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    )
    .await
}

fn audit_count(ledger: &str, entry: &str) -> usize {
    ledger.lines().filter(|l| l.contains(entry)).count()
}

async fn create_interview(w: &World, t: &str) -> Resp {
    w.post(
        "/v1/interviews",
        t,
        json!({ "topic": "Acme", "mode": "text", "language": "en" }),
    )
    .await
}

/// The interview's own view: its transcript lines `(speaker, text)` and its work state.
async fn interview_state(w: &World, t: &str, id: &str) -> (Vec<(String, Option<String>)>, String) {
    let r = w.get(&format!("/v1/interviews/{id}?wait=25"), t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    let lines = v["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["speaker"].as_str().unwrap().to_owned(),
                e["text"].as_str().map(str::to_owned),
            )
        })
        .collect();
    (lines, v["work"]["state"].as_str().unwrap().to_owned())
}

/// Every write of the family loses a few races (fewer than the bound) and still succeeds, with
/// one effect each.
#[tokio::test]
async fn each_write_survives_lost_races_with_one_effect() {
    let store = Arc::new(Lossy::new());
    let w = world(&store);
    let f = w.tenant("acme").await;
    let (_, t) = w.member(&f, "Ann", None, &["member"]).await;
    for p in PREFIXES {
        store.lose(p, 3);
    }

    // A thread.
    let r = w.post("/v1/threads", &t, json!({ "title": "one" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let threads = w.get("/v1/threads", &t).await.json();
    assert_eq!(threads["threads"].as_array().unwrap().len(), 1, "{threads}");

    // An interview: create, start, reply, complete.
    let r = create_interview(&w, &t).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let list = w.get("/v1/interviews", &t).await.json();
    assert_eq!(list["interviews"].as_array().unwrap().len(), 1, "{list}");
    let r = w
        .post(&format!("/v1/interviews/{id}/start"), &t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["interviewer"], "Tell me more.");
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &t,
            json!({ "text": fact(1), "language": "en" }),
        )
        .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text());
    let (lines, work) = interview_state(&w, &t, &id).await;
    let said: Vec<_> = lines.iter().filter(|(s, _)| s == "interviewee").collect();
    assert_eq!(said.len(), 1, "one reply stored: {lines:?}");
    assert_eq!(said[0].1.as_deref(), Some(fact(1).as_str()));
    assert_eq!(work, "done");
    let r = w
        .post(
            &format!("/v1/interviews/{id}/complete?wait=25"),
            &t,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // A file, and its audit entry.
    let r = upload_text(&w, &f.admin_token, "terms.txt").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let files = w.get("/v1/files", &f.admin_token).await.json();
    assert_eq!(files["items"].as_array().unwrap().len(), 1, "{files}");
    let ledger = w.get("/v1/audit", &f.admin_token).await.text();
    assert_eq!(audit_count(&ledger, "audit: upload_file"), 1, "{ledger}");

    // Each write was stored exactly once.
    assert_eq!(store.count("create chat thread"), 1);
    assert_eq!(store.count("self-started interview"), 1);
    assert_eq!(store.count("start interview"), 1);
    assert_eq!(store.count("interview reply"), 1);
    assert_eq!(store.count("upload file"), 1);
}

/// A start that loses a few races (and asks the model again each time) is started once.
#[tokio::test]
async fn a_start_that_loses_races_is_started_once() {
    let store = Arc::new(Lossy::new());
    let w = world(&store);
    let f = w.tenant("acme").await;
    let (_, t) = w.member(&f, "Ann", None, &["member"]).await;
    let id = create_interview(&w, &t).await.json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    store.lose("start interview", 2);
    let r = w
        .post(&format!("/v1/interviews/{id}/start"), &t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(store.count("start interview"), 1);
    let (lines, _) = interview_state(&w, &t, &id).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// Sixteen people each run a whole interview at once, on a store that makes every write lose
/// races and yields before each commit: all complete, every reply is stored and ingested, and
/// no client sees a `409`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixteen_concurrent_interviews_all_complete() {
    const PEOPLE: usize = 16;
    let store = Arc::new(Lossy::new());
    let w = world(&store);
    let f = w.tenant("acme").await;
    let mut tokens = Vec::new();
    for i in 0..PEOPLE {
        let (_, t) = w.member(&f, &format!("P{i}"), None, &["member"]).await;
        tokens.push(t);
    }
    for p in PREFIXES {
        store.lose(p, 2);
    }
    let seen_409 = Arc::new(AtomicBool::new(false));
    let statuses: Arc<Mutex<Vec<(String, StatusCode, String)>>> = Arc::default();
    let mut tasks = Vec::new();
    for (i, t) in tokens.iter().cloned().enumerate() {
        let (w, seen_409, statuses) = (w.clone(), seen_409.clone(), statuses.clone());
        tasks.push(tokio::spawn(async move {
            let note = |step: &str, r: &Resp| {
                if r.status == StatusCode::CONFLICT {
                    seen_409.store(true, Ordering::SeqCst);
                }
                if !r.status.is_success() {
                    statuses
                        .lock()
                        .unwrap()
                        .push((step.to_owned(), r.status, r.text()));
                }
            };
            let r = create_interview(&w, &t).await;
            note("create", &r);
            let Some(id) = r.json()["id"].as_str().map(str::to_owned) else {
                return;
            };
            let r = w
                .post(&format!("/v1/interviews/{id}/start"), &t, json!({}))
                .await;
            note("start", &r);
            let r = w
                .post(
                    &format!("/v1/interviews/{id}/reply?wait=25"),
                    &t,
                    json!({ "text": fact(i), "language": "en" }),
                )
                .await;
            note("reply", &r);
            let r = w
                .post(
                    &format!("/v1/interviews/{id}/complete?wait=25"),
                    &t,
                    json!({}),
                )
                .await;
            note("complete", &r);
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert!(
        statuses.lock().unwrap().is_empty(),
        "unsuccessful answers: {:?}",
        statuses.lock().unwrap()
    );
    assert!(!seen_409.load(Ordering::SeqCst), "a client saw a 409");
    ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(ts())
        .await;
    assert_eq!(store.count("self-started interview"), PEOPLE);
    assert_eq!(store.count("start interview"), PEOPLE);
    assert_eq!(store.count("interview reply"), PEOPLE);
    for (i, t) in tokens.iter().enumerate() {
        let list = w.get("/v1/interviews", t).await.json();
        let rows = list["interviews"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{list}");
        assert_eq!(rows[0]["status"], "completed", "{list}");
        assert_eq!(rows[0]["replies"], 1, "{list}");
        let r = w
            .get(
                &format!("/v1/search?q={}&limit=50", token(i)),
                &f.admin_token,
            )
            .await;
        let found = r.json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["type"] == "Claim" && n.to_string().contains(&token(i)));
        assert!(found, "the reply of person {i} was not ingested");
    }
    let dead = w.rt.queue().dead().await;
    assert!(dead.is_empty(), "dead-lettered jobs: {}", dead.len());
}

/// Concurrent writers that really overtake each other (a commit yields), with no forced losses.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writers_that_overtake_each_other_see_no_409() {
    let store = Arc::new(Lossy::new());
    let w = world(&store);
    let f = w.tenant("acme").await;
    let mut people = Vec::new();
    for i in 0..16 {
        let (_, t) = w.member(&f, &format!("Q{i}"), None, &["member"]).await;
        people.push(t);
    }
    let mut tasks = Vec::new();
    for t in people {
        let w = w.clone();
        tasks.push(tokio::spawn(async move {
            let a = w.post("/v1/threads", &t, json!({})).await.status;
            let b = create_interview(&w, &t).await.status;
            (a, b)
        }));
    }
    for t in tasks {
        let (a, b) = t.await.unwrap();
        assert_eq!(a, StatusCode::CREATED);
        assert_eq!(b, StatusCode::CREATED);
    }
}

/// Past the bound the answer is `503 write_busy`, and nothing was stored that a retry by the
/// client would duplicate; once the store lets the write through, the same request succeeds.
#[tokio::test]
async fn past_the_bound_the_answer_is_503_and_nothing_is_half_written() {
    let store = Arc::new(Lossy::new());
    let (w, down) = world_with_switch(&store);
    let f = w.tenant("acme").await;
    let (_, t) = w.member(&f, "Ann", None, &["member"]).await;
    let busy = |r: &Resp| {
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
        assert_eq!(r.json()["code"], "write_busy", "{}", r.text());
    };

    // Thread.
    store.lose("create chat thread", usize::MAX);
    busy(&w.post("/v1/threads", &t, json!({})).await);
    store.stop_losing("create chat thread");
    assert_eq!(
        w.get("/v1/threads", &t).await.json()["threads"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        w.post("/v1/threads", &t, json!({})).await.status,
        StatusCode::CREATED
    );

    // Interview create.
    store.lose("self-started interview", usize::MAX);
    busy(&create_interview(&w, &t).await);
    store.stop_losing("self-started interview");
    let list = w.get("/v1/interviews", &t).await.json();
    assert_eq!(list["interviews"].as_array().unwrap().len(), 0, "{list}");
    let id = create_interview(&w, &t).await.json()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Start: still scheduled afterwards, and the same request then works.
    store.lose("start interview", usize::MAX);
    busy(
        &w.post(&format!("/v1/interviews/{id}/start"), &t, json!({}))
            .await,
    );
    store.stop_losing("start interview");
    let list = w.get("/v1/interviews", &t).await.json();
    assert_eq!(list["interviews"][0]["status"], "scheduled", "{list}");
    let r = w
        .post(&format!("/v1/interviews/{id}/start"), &t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Reply that cannot be stored: no reply exists, the same request works.
    store.lose("interview reply", usize::MAX);
    busy(
        &w.post(
            &format!("/v1/interviews/{id}/reply"),
            &t,
            json!({ "text": fact(7), "language": "en" }),
        )
        .await,
    );
    store.stop_losing("interview reply");
    let (lines, _) = interview_state(&w, &t, &id).await;
    assert!(lines.iter().all(|(s, _)| s != "interviewee"), "{lines:?}");

    // Reply stored, but the work cannot be queued: only an interview whose earlier work
    // failed writes a flag when queueing, so make the interviewer fail once. The answer says
    // the reply is stored and does not ask the client to send it again; `retry` queues what
    // is owed, and each reply stays one.
    down.store(true, Ordering::SeqCst);
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &t,
            json!({ "text": fact(7), "language": "en" }),
        )
        .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text());
    let (_, work) = interview_state(&w, &t, &id).await;
    assert_eq!(work, "failed");
    down.store(false, Ordering::SeqCst);
    store.lose("interview work", usize::MAX);
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply"),
            &t,
            json!({ "text": fact(8), "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
    assert_eq!(r.json()["code"], "queue_busy", "{}", r.text());
    store.stop_losing("interview work");
    let (lines, _) = interview_state(&w, &t, &id).await;
    let said: Vec<_> = lines
        .iter()
        .filter(|(s, _)| s == "interviewee")
        .map(|(_, t)| t.clone().unwrap_or_default())
        .collect();
    assert_eq!(said, vec![fact(7), fact(8)], "{lines:?}");
    let r = w
        .post(&format!("/v1/interviews/{id}/retry?wait=25"), &t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let (lines, work) = interview_state(&w, &t, &id).await;
    assert_eq!(work, "done");
    assert_eq!(lines.iter().filter(|(s, _)| s == "interviewee").count(), 2);
    // Finishing that loses every race stores nothing and says so; the same request then works.
    store.lose("interview work", usize::MAX);
    busy(
        &w.post(&format!("/v1/interviews/{id}/complete"), &t, json!({}))
            .await,
    );
    store.stop_losing("interview work");
    let r = w
        .post(
            &format!("/v1/interviews/{id}/complete?wait=25"),
            &t,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Upload.
    store.lose("upload file", usize::MAX);
    busy(&upload_text(&w, &f.admin_token, "a.txt").await);
    store.stop_losing("upload file");
    let files = w.get("/v1/files", &f.admin_token).await.json();
    assert_eq!(files["items"].as_array().unwrap().len(), 0, "{files}");
    let r = upload_text(&w, &f.admin_token, "a.txt").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let ledger = w.get("/v1/audit", &f.admin_token).await.text();
    assert_eq!(audit_count(&ledger, "audit: upload_file"), 1, "{ledger}");
}
