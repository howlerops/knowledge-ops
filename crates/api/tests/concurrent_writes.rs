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
        pub started: Notify,
        pub release: Notify,
    }

    impl Gated {
        pub fn new() -> Self {
            Self {
                inner: MemoryStore::new(),
                hold: Mutex::new(None),
                started: Notify::new(),
                release: Notify::new(),
            }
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
