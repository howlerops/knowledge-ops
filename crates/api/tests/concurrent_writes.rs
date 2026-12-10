#![allow(clippy::unwrap_used)]
//! Spec 0093: an acknowledged write is a stored write, however many people write at once.
//!
//! N people each state a distinct fact in their own thread and are offered a capture; then all
//! N save at the same moment. Every save the server answered `200` must be readable afterwards
//! as a claim, and no job may have been dead-lettered. Model calls are the mock model; nothing
//! sleeps.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::*;
use ko_models::{ChatRequest, Purpose};
use serde_json::{Value, json};

/// The fact person `i` states. The token is one whole word, so a search finds exactly it.
fn fact(i: usize) -> String {
    format!("Acme fact zqf{i:04}z holds")
}

fn token(i: usize) -> String {
    format!("zqf{i:04}z")
}

/// A router that takes every "Acme fact ..." message as a statement to note, and an extractor
/// that makes one claim per source, named after the token in the source's own text (so the
/// reply does not depend on the order jobs run in).
fn model(req: &ChatRequest) -> Option<Result<Value, String>> {
    let text: String = req
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    match req.purpose {
        Purpose::Router => {
            let message = text
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            Some(Ok(json!({
                "ack": "Got it.", "plan": "answer", "clarifying_question": null,
                "search_terms": [], "types": [],
                "standalone_question": "", "intent": "statement", "noted": message
            })))
        }
        Purpose::Extraction => {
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
                claims.push(claim_for(n, word, body));
                before = rest;
            }
            Some(Ok(json!({
                "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
                "claims": claims, "questions": []
            })))
        }
        _ => None,
    }
}

fn claim_for(source: usize, word: &str, statement: &str) -> Value {
    json!({
        "subject": "acme", "predicate": format!("fact_{word}"), "object_ref": null,
        "object_value": word, "statement": statement.trim(), "kind": "fact", "source": source
    })
}

struct Writer {
    token: String,
    capture: String,
}

/// Provisions `people` members of `slug` and leaves each with one capture offer.
async fn offers(w: &Arc<World>, slug: &str, people: usize, first: usize) -> (Fixture, Vec<Writer>) {
    let f = w.tenant(slug).await;
    let mut writers = Vec::new();
    for i in 0..people {
        let (_, t) = w
            .member(&f, &format!("P{first}x{i}"), None, &["member"])
            .await;
        let r = w.post("/v1/threads", &t, json!({})).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let thread = r.json()["id"].as_str().unwrap().to_owned();
        let r = w
            .post(
                &format!("/v1/threads/{thread}/ask"),
                &t,
                json!({ "message": fact(first + i) }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let events = parse_sse(&r.text());
        let capture = events
            .iter()
            .find(|(e, _)| e == "capture")
            .unwrap_or_else(|| panic!("no capture offered: {:?}", names(&events)))
            .1["id"]
            .as_str()
            .unwrap()
            .to_owned();
        writers.push(Writer { token: t, capture });
    }
    (f, writers)
}

/// Saves every offer at once; returns the indexes the server acknowledged.
async fn save_all(w: &Arc<World>, writers: &[Writer], first: usize) -> Vec<usize> {
    let mut tasks = Vec::new();
    for (i, writer) in writers.iter().enumerate() {
        let w = w.clone();
        let (t, c) = (writer.token.clone(), writer.capture.clone());
        tasks.push(tokio::spawn(async move {
            let r = w
                .post(&format!("/v1/captures/{c}/save"), &t, json!({}))
                .await;
            (first + i, r.status)
        }));
    }
    let mut acknowledged = Vec::new();
    for t in tasks {
        let (i, status) = t.await.unwrap();
        if status == StatusCode::OK {
            acknowledged.push(i);
        }
    }
    acknowledged
}

/// How many of `ids` have no claim a search finds.
async fn lost(w: &World, admin: &str, ids: &[usize]) -> Vec<usize> {
    let mut lost = Vec::new();
    for &i in ids {
        let r = w
            .get(&format!("/v1/search?q={}&limit=50", token(i)), admin)
            .await;
        let found = r.json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["type"] == "Claim" && n.to_string().contains(&token(i)));
        if !found {
            lost.push(i);
        }
    }
    lost
}

async fn world() -> Arc<World> {
    let w = Arc::new(World::new());
    *w.hook.lock().unwrap() = Some(Box::new(model));
    w
}

async fn no_dead_letters(w: &World) {
    let dead = w.rt.queue().dead().await;
    assert!(
        dead.is_empty(),
        "dead-lettered jobs: {:?}",
        dead.iter()
            .map(|(j, e)| (j.job.kind(), j.attempts, e.clone()))
            .collect::<Vec<_>>()
    );
}

async fn concurrent_writers(people: usize) {
    let w = world().await;
    let (f, writers) = offers(&w, "acme", people, 0).await;
    let acknowledged = save_all(&w, &writers, 0).await;
    assert_eq!(acknowledged.len(), people, "every save is acknowledged");
    // Whatever the drains left (a request's own drain may be running yet), run it to idle.
    ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(ts())
        .await;
    assert_eq!(w.rt.queue().unfinished().await.len(), 0);
    let missing = lost(&w, &f.admin_token, &acknowledged).await;
    assert!(
        missing.is_empty(),
        "{} of {} acknowledged writes were not stored",
        missing.len(),
        acknowledged.len()
    );
    no_dead_letters(&w).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_concurrent_writers_lose_nothing() {
    concurrent_writers(8).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixty_four_concurrent_writers_lose_nothing() {
    concurrent_writers(64).await;
}

/// A store that holds one tenant's extraction commit until the test lets it go (an await, not
/// a sleep): that tenant's job is then stuck mid-work, holding its lane.
mod gated {
    use std::sync::Mutex;

    use chrono::{DateTime, Utc};
    use ko_kernel::*;
    use ko_store::{
        BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
        SearchHit, Store, StoreError,
    };
    use tokio::sync::Notify;

    pub struct Gated {
        inner: MemoryStore,
        hold: Mutex<Option<TenantId>>,
        /// Commits whose message starts with the prefix lose the race for the head this many
        /// times (a real writer moved the head first), then go through.
        lose: Mutex<Option<(String, usize)>>,
        pub started: Notify,
        pub release: Notify,
    }

    impl Gated {
        pub fn new() -> Self {
            Self {
                inner: MemoryStore::new(),
                hold: Mutex::new(None),
                lose: Mutex::new(None),
                started: Notify::new(),
                release: Notify::new(),
            }
        }

        /// The next `times` commits whose message starts with `prefix` find the head moved.
        pub fn lose_next(&self, prefix: &str, times: usize) {
            *self.lose.lock().unwrap() = Some((prefix.to_owned(), times));
        }

        /// The next extraction commit of `tenant` waits for `release`.
        pub fn hold_next_extraction_of(&self, tenant: TenantId) {
            *self.hold.lock().unwrap() = Some(tenant);
        }
    }

    #[async_trait::async_trait]
    impl Store for Gated {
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
            let lost = {
                let mut lose = self.lose.lock().unwrap();
                match lose.as_mut() {
                    Some((prefix, n)) if *n > 0 && m.message.starts_with(prefix.as_str()) => {
                        *n -= 1;
                        true
                    }
                    _ => false,
                }
            };
            if lost {
                return Err(StoreError::HeadMoved {
                    expected: "a".into(),
                    actual: "b".into(),
                });
            }
            let held = m.message.starts_with("extract knowledge") && {
                let mut hold = self.hold.lock().unwrap();
                if *hold == Some(c.tenant()) {
                    *hold = None;
                    true
                } else {
                    false
                }
            };
            if held {
                self.started.notify_one();
                self.release.notified().await;
            }
            self.inner.commit(c, b, h, ch, m).await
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

/// Two tenants write at once and one tenant's job is stuck mid-work (holding its lane): the
/// other tenant's write still completes and is readable before the stuck one is let go. Shown
/// by ordering, not by timing: the stuck job is released only after the other tenant is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_tenants_stuck_job_does_not_hold_up_another_tenant() {
    let store = Arc::new(gated::Gated::new());
    let w = Arc::new(World::with_options(WorldOptions {
        store: Some(store.clone()),
        ..WorldOptions::default()
    }));
    *w.hook.lock().unwrap() = Some(Box::new(model));

    let (one, one_writers) = offers(&w, "one", 1, 0).await;
    let (two, two_writers) = offers(&w, "two", 1, 1000).await;
    store.hold_next_extraction_of(one.tenant);

    let stuck = {
        let w = w.clone();
        let writer = Writer {
            token: one_writers[0].token.clone(),
            capture: one_writers[0].capture.clone(),
        };
        tokio::spawn(async move { save_all(&w, &[writer], 0).await })
    };
    // Tenant one's job is now inside its commit and holds its lane.
    store.started.notified().await;

    // Tenant two writes and is fully stored while tenant one's job is still stuck.
    let acknowledged = save_all(&w, &two_writers, 1000).await;
    assert_eq!(acknowledged, vec![1000]);
    assert!(lost(&w, &two.admin_token, &acknowledged).await.is_empty());
    assert!(!stuck.is_finished(), "tenant one's job is still stuck");
    assert_eq!(
        lost(&w, &one.admin_token, &[0]).await,
        vec![0],
        "tenant one's fact is not stored yet"
    );

    // Let it go: it completes too, and nothing was dead-lettered.
    store.release.notify_one();
    assert_eq!(stuck.await.unwrap(), vec![0]);
    ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(ts())
        .await;
    assert!(lost(&w, &one.admin_token, &[0]).await.is_empty());
    no_dead_letters(&w).await;
}

/// Polls (by yielding, never sleeping) until the queue has nothing waiting or leased.
async fn until_unfinished_is_empty(w: &World) -> bool {
    for _ in 0..200_000 {
        if w.rt.queue().unfinished().await.is_empty() {
            return true;
        }
        tokio::task::yield_now().await;
    }
    false
}

/// Spec 0106: a client that goes away does not take its job with it. The request is dropped
/// while its job is running (held inside its commit); the job is then let go and completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_request_does_not_drop_its_job() {
    let store = Arc::new(gated::Gated::new());
    let w = Arc::new(World::with_options(WorldOptions {
        store: Some(store.clone()),
        // The wait below only yields: it cannot wait for the text index's blocking thread.
        without_text_index: true,
        ..WorldOptions::default()
    }));
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let (f, writers) = offers(&w, "acme", 1, 0).await;
    store.hold_next_extraction_of(f.tenant);

    let request = {
        let w = w.clone();
        let (t, c) = (writers[0].token.clone(), writers[0].capture.clone());
        tokio::spawn(async move {
            w.post(&format!("/v1/captures/{c}/save"), &t, json!({}))
                .await
                .status
        })
    };
    store.started.notified().await;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());

    store.release.notify_one();
    assert!(
        until_unfinished_is_empty(&w).await,
        "the job of a dropped request never finished"
    );
    assert!(lost(&w, &f.admin_token, &[0]).await.is_empty());
    no_dead_letters(&w).await;
}

const BOUNDARY: &str = "----ko-test-boundary";

fn multipart_text(name: &str, text: &str) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\ncompany\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n{text}\r\n--{BOUNDARY}--\r\n"
        )
        .as_bytes(),
    );
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

async fn upload_text(w: &World, token: &str, name: &str) -> Resp {
    let (ct, body) = multipart_text(name, &format!("Text of {name}.\n"));
    w.post_bytes("/v1/files", token, &ct, body).await
}

fn audit_count(ledger: &str, entry: &str) -> usize {
    ledger.lines().filter(|l| l.contains(entry)).count()
}

/// Spec 0106: an upload whose audit commit loses the race for the head more than five times is
/// still answered as stored, and the audit entry is written.
#[tokio::test]
async fn an_audit_entry_survives_lost_head_races() {
    let store = Arc::new(gated::Gated::new());
    let w = World::with_options(WorldOptions {
        vault: true,
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    store.lose_next("audit:", 40);
    let r = upload_text(&w, &f.admin_token, "terms.txt").await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text());
    let ledger = w.get("/v1/audit", &f.admin_token).await.text();
    assert_eq!(audit_count(&ledger, "audit: upload_file"), 1, "{ledger}");
}

/// Spec 0106: when the bound is hit the answer says what happened: the change is stored, only
/// its ledger entry is not. Never a bare 500.
#[tokio::test]
async fn a_ledger_that_cannot_be_written_is_reported_truthfully() {
    let store = Arc::new(gated::Gated::new());
    let w = World::with_options(WorldOptions {
        vault: true,
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    store.lose_next("audit:", 100_000);
    let r = upload_text(&w, &f.admin_token, "terms.txt").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
    let body = r.json();
    assert_eq!(body["code"], "ledger_busy", "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("was stored"),
        "{body}"
    );
}

/// Spec 0106: the model-settings ledger entry also survives lost head races.
#[tokio::test]
async fn a_model_settings_change_survives_lost_head_races() {
    let store = Arc::new(gated::Gated::new());
    let w = World::with_options(WorldOptions {
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    store.lose_next("model settings:", 40);
    let r = w
        .put(
            "/v1/settings/models",
            &f.admin_token,
            json!({ "preset": "zai", "model": "glm-5.4", "api_key": "sk-test-0123456789" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let ledger = w.get("/v1/audit", &f.admin_token).await.text();
    assert_eq!(audit_count(&ledger, "model settings:"), 1, "{ledger}");
}

/// Spec 0106: eight uploads at once: none is answered 500 and every file has its audit entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_concurrent_uploads_all_get_their_audit_entry() {
    let w = Arc::new(World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    }));
    let f = w.tenant("acme").await;
    let mut tasks = Vec::new();
    for i in 0..8 {
        let (w, t) = (w.clone(), f.admin_token.clone());
        tasks.push(tokio::spawn(async move {
            upload_text(&w, &t, &format!("file{i}.txt")).await.status
        }));
    }
    for t in tasks {
        let status = t.await.unwrap();
        assert!(status.is_success(), "{status}");
    }
    let ledger = w.get("/v1/audit?limit=1000", &f.admin_token).await.text();
    assert_eq!(audit_count(&ledger, "audit: upload_file"), 8, "{ledger}");
}

/// The events of an ask: the names, and the first `error` event if any.
async fn ask_events(w: &World, token: &str, thread: &str, text: &str) -> Vec<(String, Value)> {
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            token,
            json!({ "message": text }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    parse_sse(&r.text())
}

/// Spec 0106: an ask that loses the race for the head more than five times still stores its
/// turn: the client sees no `head_moved`.
#[tokio::test]
async fn an_ask_retries_a_lost_head_race_until_it_wins() {
    let store = Arc::new(gated::Gated::new());
    let w = World::with_options(WorldOptions {
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let f = w.tenant("acme").await;
    let (_, t) = w.member(&f, "Ann", None, &["member"]).await;
    let r = w.post("/v1/threads", &t, json!({})).await;
    let thread = r.json()["id"].as_str().unwrap().to_owned();
    store.lose_next("chat turn", 40);
    let events = ask_events(&w, &t, &thread, &fact(1)).await;
    assert!(events.iter().all(|(e, _)| e != "error"), "{:?}", events);
    assert!(
        events.iter().any(|(e, _)| e == "turn"),
        "{:?}",
        names(&events)
    );
}

/// Spec 0106: eight people ask and save at once: no `head_moved` reaches any of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_writers_asking_and_saving_see_no_head_moved() {
    let w = world().await;
    let f = w.tenant("acme").await;
    let mut tokens = Vec::new();
    for i in 0..8 {
        let (_, t) = w.member(&f, &format!("Q{i}"), None, &["member"]).await;
        tokens.push(t);
    }
    let mut tasks = Vec::new();
    for (i, t) in tokens.into_iter().enumerate() {
        let w = w.clone();
        tasks.push(tokio::spawn(async move {
            let r = w.post("/v1/threads", &t, json!({})).await;
            let thread = r.json()["id"].as_str().unwrap().to_owned();
            let mut statuses = Vec::new();
            for round in 0..3 {
                let events = ask_events(&w, &t, &thread, &fact(i * 10 + round)).await;
                assert!(events.iter().all(|(e, _)| e != "error"), "{:?}", events);
                let capture = events
                    .iter()
                    .find(|(e, _)| e == "capture")
                    .map(|(_, v)| v["id"].as_str().unwrap().to_owned());
                if let Some(c) = capture {
                    let r = w
                        .post(&format!("/v1/captures/{c}/save"), &t, json!({}))
                        .await;
                    statuses.push(r.status);
                }
            }
            statuses
        }));
    }
    for t in tasks {
        for status in t.await.unwrap() {
            assert_eq!(status, StatusCode::OK);
        }
    }
}

/// Spec 0106: a save says whether its work is stored or only accepted.
#[tokio::test]
async fn a_save_says_whether_its_work_is_stored_or_only_accepted() {
    // Inline worker: the job ran before the answer.
    let w = Arc::new(World::new());
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let (_, writers) = offers(&w, "acme", 1, 0).await;
    let r = w
        .post(
            &format!("/v1/captures/{}/save", writers[0].capture),
            &writers[0].token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["work"], "stored", "{}", r.text());
    assert_eq!(r.json()["status"], "saved", "existing fields stay");

    // No inline worker: the job waits for a worker.
    let w = Arc::new(World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    }));
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let (_, writers) = offers(&w, "acme", 1, 0).await;
    let r = w
        .post(
            &format!("/v1/captures/{}/save", writers[0].capture),
            &writers[0].token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["work"], "accepted", "{}", r.text());
}

/// Spec 0106: admins see how much work waits and which kinds of job were dead-lettered, never
/// content, and only their own tenant's.
#[tokio::test]
async fn admins_see_the_queue_and_the_dead_letters_by_kind() {
    let w = Arc::new(World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    }));
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let (f, writers) = offers(&w, "acme", 1, 0).await;
    let other = w.tenant("other").await;
    let r = w.get("/v1/admin/queue", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["dead"], 0);
    assert!(r.json()["dead_kinds"].as_object().unwrap().is_empty());

    let r = w
        .post(
            &format!("/v1/captures/{}/save", writers[0].capture),
            &writers[0].token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let queue = w.rt.queue().clone();
    // A job of this tenant that fails for good, and one of another tenant that waits.
    queue
        .enqueue(ko_worker::Job::FindGaps { tenant: f.tenant })
        .await
        .unwrap();
    queue
        .enqueue(ko_worker::Job::FindGaps {
            tenant: other.tenant,
        })
        .await
        .unwrap();
    // Lease and fail only this tenant's FindGaps until it is dead.
    for _ in 0..10 {
        let Some(job) = queue.next().await else { break };
        if job.job.tenant() == f.tenant && job.job.kind() == "find_gaps" {
            queue.failed(job.id, "secret detail".into()).await;
        } else {
            queue.failed(job.id, "x".into()).await;
            queue.failed(job.id, "x".into()).await;
        }
        if !queue.dead().await.is_empty() {
            break;
        }
    }
    let r = w.get("/v1/admin/queue", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    assert!(v["unfinished"].as_u64().unwrap() >= 1, "{v}");
    assert!(
        v["unfinished_kinds"]["ingest"].as_u64().unwrap() >= 1,
        "{v}"
    );
    assert!(v["dead"].as_u64().unwrap() >= 1, "{v}");
    assert!(!r.text().contains("secret detail"), "{v}");
    let (_, member) = w.member(&f, "Mia", None, &["member"]).await;
    assert_eq!(
        w.get("/v1/admin/queue", &member).await.status,
        StatusCode::FORBIDDEN
    );
}

/// Spec 0111 (with 0110): forty people save at once while nobody runs the queue; the waiting
/// jobs then move to `queue` (what the server's queue is) under a runtime with coalescing on
/// (the server's default: 20 sources) and run in two ingests. Every save is readable; the model
/// was asked to extract twice, not forty times; nothing is dead-lettered. (The questions are
/// `Remember` jobs, run in the same drain.)
async fn forty_saves(queue: Arc<dyn ko_worker::JobQueue>) {
    let w = Arc::new(World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    }));
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let people = 40;
    let (f, writers) = offers(&w, "acme", people, 0).await;
    let acknowledged = save_all(&w, &writers, 0).await;
    assert_eq!(acknowledged.len(), people);

    let queued = w.rt.queue().unfinished().await;
    let ingests = queued
        .iter()
        .filter(|j| matches!(j.job, ko_worker::Job::Ingest { .. }))
        .count();
    assert_eq!(ingests, people, "one Ingest per save is waiting");
    let extraction = |w: &World| {
        w.chat
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Extraction)
            .count()
    };
    let before = extraction(&w);

    // The world's queue wrapper (`FlakyQueue`, in `tests/common`) does not hand out waiting jobs
    // to a group, so the waiting jobs move to the queue under test, under the same runtime.
    for waiting in queued {
        queue.enqueue(waiting.job).await.unwrap();
    }
    let rt =
        w.rt.clone()
            .with_queue(queue.clone())
            .with_ingest_coalescing(ko_worker::MAX_COALESCED_SOURCES);
    ko_worker::Worker::new(rt).run_until_idle(ts()).await;

    assert_eq!(queue.unfinished().await.len(), 0);
    assert_eq!(
        extraction(&w) - before,
        people / ko_worker::MAX_COALESCED_SOURCES,
        "20 sources per extraction request"
    );
    assert!(lost(&w, &f.admin_token, &acknowledged).await.is_empty());
    assert!(queue.dead().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forty_saves_with_coalescing_on_are_two_ingests_and_all_readable() {
    forty_saves(Arc::new(ko_worker::MemoryQueue::new())).await;
}

/// The same through the Postgres queue the servers use (`PgJobQueue` over `PgQueue`): the group
/// is leased with `take_waiting`, in one schema of its own that the test drops. Skipped, saying
/// so, without `KO_TEST_DATABASE_URL`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forty_saves_through_the_postgres_queue_are_two_ingests_and_all_readable() {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!(
            "SKIPPED forty_saves_through_the_postgres_queue_are_two_ingests_and_all_readable: \
             KO_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let schema = format!("ko_w111_{}", uuid::Uuid::new_v4().simple());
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
    let queue = Arc::new(ko_api::PgJobQueue::new(Arc::new(
        ko_control_pg::PgQueue::new(pool.clone()),
    )));
    let outcome = tokio::spawn(forty_saves(queue)).await;
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}
