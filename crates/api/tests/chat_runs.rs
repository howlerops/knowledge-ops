#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0229: answers are runs the server owns. Leaving does not stop them, coming back shows
//! them, several run at once, and Stop stops them on the server.

mod common;

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use common::*;
use http_body_util::BodyExt;
use ko_api::{ApiExtras, ApiState, RunClock, RunState, Runs, router_with};
use ko_control::{MemoryMeter, MemoryRegistry};
use ko_kernel::{PersonId, TenantId};
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, ProviderInfo, Purpose, Usage,
};
use ko_policy::PolicySet;
use ko_store::MemoryStore;
use ko_worker::{FixedModels, MemoryQueue, NoConnectors, Runtime, RuntimeParts};
use serde_json::{Value, json};
use tokio::sync::oneshot;

/// The scripted model of [`World`] behind a layer that can hold a call: the next call of a
/// purpose whose prompt holds a key waits (asynchronously, so a stop can race it) until its
/// sender fires or is dropped. A hold is used once.
struct Holding {
    inner: Arc<ko_models::MockChat>,
    holds: Mutex<Vec<(Purpose, String, oneshot::Receiver<()>)>>,
}

fn prompt_of(req: &ChatRequest) -> String {
    let mut p = req.system.clone().unwrap_or_default();
    for m in &req.messages {
        p.push('\n');
        p.push_str(&m.content);
    }
    p
}

#[async_trait::async_trait]
impl ChatModel for Holding {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, req: ChatRequest) -> Result<ChatResponse, ModelError> {
        let p = prompt_of(&req);
        // A statement, so the stored turn is remembered (a Memory call after storing).
        if req.purpose == Purpose::Router && p.contains("zzlate") {
            self.inner.chat(req.clone()).await?;
            return Ok(ChatResponse {
                text: String::new(),
                json: Some(json!({
                    "ack": "Noted.", "plan": "answer", "clarifying_question": null,
                    "search_terms": [], "types": [], "standalone_question": "",
                    "intent": "statement", "noted": "Acme renews in January zzlate."
                })),
                usage: Usage {
                    input_tokens: 10,
                    output_tokens: 5,
                },
                model: "mock".into(),
            });
        }
        let held = {
            let mut list = self.holds.lock().unwrap();
            list.iter()
                .position(|(purpose, key, _)| *purpose == req.purpose && p.contains(key))
                .map(|i| list.remove(i).2)
        };
        if let Some(rx) = held {
            let _ = rx.await;
        }
        self.inner.chat(req).await
    }

    async fn chat_pinned(
        &self,
        req: ChatRequest,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        self.chat(req).await
    }
}

struct T {
    w: World,
    f: Fixture,
    runs: Runs,
    clock: Arc<Mutex<DateTime<Utc>>>,
    model: Arc<Holding>,
    ann: (PersonId, String),
    ben: (PersonId, String),
}

impl T {
    async fn new() -> T {
        let mut w = World::new();
        let model = Arc::new(Holding {
            inner: w.chat.clone(),
            holds: Mutex::new(Vec::new()),
        });
        // A runtime of the test's own over the world's scripted model, behind the holding layer.
        w.rt = Runtime::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(MemoryRegistry::new()),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(model.clone()))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ko_skills::ActionRegistry::new(),
            allowed_actions: Default::default(),
            vault: None,
            index: None,
        })
        .with_job_retry(ko_worker::JobRetry {
            base_delay: std::time::Duration::ZERO,
            max_delay: std::time::Duration::ZERO,
            ..ko_worker::JobRetry::default()
        })
        .with_chat_retry(ko_worker::ChatRetry {
            sleeper: Some(Arc::new(|_| Box::pin(async {}))),
            seed: Some(1),
            ..ko_worker::ChatRetry::default()
        });
        let clock = Arc::new(Mutex::new(ts()));
        let c = clock.clone();
        let run_clock: RunClock = Arc::new(move || *c.lock().unwrap());
        let runs = Runs::default().with_clock(run_clock);
        // The test's own router, so it holds the registry and its clock.
        w.router = router_with(
            ApiState {
                runtime: w.rt.clone(),
                auth: Arc::new(w.tokens.clone()),
                worker_inline: true,
            },
            ApiExtras {
                runs: runs.clone(),
                ..ApiExtras::default()
            },
        );
        let f = w.tenant("acme").await;
        let ann = w.member(&f, "Ann", None, &["member"]).await;
        let ben = w.member(&f, "Ben", None, &["member"]).await;
        w.tenant_claim(
            &f,
            f.admin,
            "Acme renews every January.",
            claim("renewal", "January", "Acme renews every January."),
        )
        .await;
        T {
            w,
            f,
            runs,
            clock,
            model,
            ann,
            ben,
        }
    }

    fn tenant(&self) -> TenantId {
        self.f.tenant
    }

    /// Holds the next `purpose` call whose prompt holds `key`; release with the sender.
    fn hold(&self, purpose: Purpose, key: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.model
            .holds
            .lock()
            .unwrap()
            .push((purpose, key.to_owned(), rx));
        tx
    }

    fn advance(&self, by: Duration) {
        *self.clock.lock().unwrap() += by;
    }

    async fn thread(&self, token: &str) -> String {
        let r = self.w.post("/v1/threads", token, json!({})).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["id"].as_str().unwrap().to_owned()
    }

    /// Starts an ask; the response follows the run.
    async fn ask(&self, token: &str, thread: &str, message: &str) -> Sse {
        let response = self
            .w
            .raw(
                Method::POST,
                &format!("/v1/threads/{thread}/ask"),
                Some(token),
                Some(json!({ "message": message })),
                &[],
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        Sse::new(response.into_body())
    }

    /// An ask that is refused: its status and body.
    async fn ask_refused(&self, token: &str, thread: &str, message: &str) -> (StatusCode, Value) {
        let r = self
            .w
            .post(
                &format!("/v1/threads/{thread}/ask"),
                token,
                json!({ "message": message }),
            )
            .await;
        (
            r.status,
            serde_json::from_slice(&r.body).unwrap_or(Value::Null),
        )
    }

    async fn watch(&self, token: &str, thread: &str) -> Result<Sse, StatusCode> {
        let response = self
            .w
            .raw(
                Method::GET,
                &format!("/v1/threads/{thread}/run"),
                Some(token),
                None,
                &[],
            )
            .await;
        if response.status() != StatusCode::OK {
            return Err(response.status());
        }
        Ok(Sse::new(response.into_body()))
    }

    async fn stop(&self, token: &str, thread: &str) -> (StatusCode, Value) {
        let r = self
            .w
            .post(&format!("/v1/threads/{thread}/stop"), token, json!({}))
            .await;
        (
            r.status,
            serde_json::from_slice(&r.body).unwrap_or(Value::Null),
        )
    }

    async fn runs(&self, token: &str) -> Vec<Value> {
        let r = self.w.get("/v1/runs", token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["runs"].as_array().unwrap().clone()
    }

    async fn turns(&self, token: &str, thread: &str) -> Vec<Value> {
        let r = self.w.get(&format!("/v1/threads/{thread}"), token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["turns"].as_array().unwrap().clone()
    }

    async fn row(&self, token: &str, thread: &str) -> Value {
        let r = self.w.get("/v1/threads", token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == thread)
            .cloned()
            .unwrap()
    }

    async fn turn_nodes(&self) -> usize {
        let rt = self.w.rt.tenant(self.tenant()).await.unwrap();
        let view = rt
            .graph
            .view(&rt.system_ctx(), &ko_store::Ref::main())
            .await
            .unwrap();
        view.nodes_of_type(&ko_kernel::TypeName::new("Turn"))
            .await
            .unwrap()
            .len()
    }
}

/// An SSE response read event by event.
struct Sse {
    body: Body,
    buf: String,
}

impl Sse {
    fn new(body: Body) -> Self {
        Self {
            body,
            buf: String::new(),
        }
    }

    /// The next event, or `None` once the stream closed.
    async fn next(&mut self) -> Option<(String, Value)> {
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..end + 2).collect();
                if let Some(e) = parse_sse(&block).into_iter().next() {
                    return Some(e);
                }
                continue;
            }
            let frame = self.body.frame().await?.unwrap();
            if let Ok(data) = frame.into_data() {
                self.buf.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }

    /// Reads until an event of this name; every event read on the way, that one last.
    async fn until(&mut self, name: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        while let Some(e) = self.next().await {
            let hit = e.0 == name;
            out.push(e);
            if hit {
                return out;
            }
        }
        panic!("the stream closed before `{name}`: {out:?}");
    }

    /// Reads to the end of the stream.
    async fn rest(&mut self) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        while let Some(e) = self.next().await {
            out.push(e);
        }
        out
    }
}

fn names_of(events: &[(String, Value)]) -> Vec<&str> {
    events.iter().map(|(e, _)| e.as_str()).collect()
}

fn turn_of(events: &[(String, Value)]) -> Value {
    events
        .iter()
        .find(|(e, _)| e == "turn")
        .map(|(_, d)| d.clone())
        .unwrap_or_else(|| panic!("no turn in {events:?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn closing_the_stream_keeps_the_run_and_stores_the_turn() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    let release = t.hold(Purpose::Answer, "zzclose");
    let mut stream = t
        .ask(&ann, &thread, "When does Acme renew? renews zzclose")
        .await;
    assert_eq!(stream.next().await.unwrap().0, "ack");
    // The browser goes away mid-answer.
    drop(stream);
    let _ = release.send(());
    // The run went on: following it now reaches its end, and the turn is stored.
    let events = t.watch(&ann, &thread).await.unwrap().rest().await;
    let turn = turn_of(&events);
    assert!(names_of(&events).contains(&"answer"), "{events:?}");
    let turns = t.turns(&ann, &thread).await;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["id"], turn["id"]);
    assert_eq!(turns[0]["message"], "When does Acme renew? renews zzclose");
    let runs = t.runs(&ann).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["state"], "done");
    assert_eq!(runs[0]["turn"], turn["id"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn reattach_replays_steps_and_follows_to_the_end() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    let release = t.hold(Purpose::Answer, "zzback");
    let mut first = t
        .ask(&ann, &thread, "When does Acme renew? renews zzback")
        .await;
    let seen = first.until("ack").await;
    drop(first);

    // Coming back: the steps so far first, then the rest as it happens.
    let mut again = t.watch(&ann, &thread).await.unwrap();
    let replayed = again.next().await.unwrap();
    assert_eq!(replayed, seen[0], "the ack is replayed");
    let _ = release.send(());
    let mut events = vec![replayed];
    events.extend(again.rest().await);
    let names = names_of(&events);
    assert_eq!(names.first(), Some(&"ack"));
    assert!(names.contains(&"tool"), "{names:?}");
    assert!(names.contains(&"answer"), "{names:?}");
    assert_eq!(names.last(), Some(&"turn"), "{names:?}");
    // The stored turn's steps are the same frames the stream sent (before the turn itself).
    let turn = turn_of(&events);
    let steps: Vec<(String, Value)> = turn["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["event"].as_str().unwrap().to_owned(), s["data"].clone()))
        .collect();
    assert_eq!(
        names_of(&steps),
        names_of(&events[..events.len() - 1]),
        "{events:?}"
    );

    // A finished run kept: watching it replays the whole of it and closes.
    let later = t.watch(&ann, &thread).await.unwrap().rest().await;
    assert_eq!(later, events);
    // No run in a thread: 404.
    let other = t.thread(&ann).await;
    assert_eq!(
        t.watch(&ann, &other).await.err(),
        Some(StatusCode::NOT_FOUND)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_lists_only_my_runs() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let a1 = t.thread(&ann).await;
    let a2 = t.thread(&ann).await;
    let b1 = t.thread(&ben).await;

    // Ann: one finished, then one working (a minute later).
    let done = t
        .ask(&ann, &a1, "When does Acme renew? renews zzone")
        .await
        .rest()
        .await;
    let turn = turn_of(&done);
    t.advance(Duration::minutes(1));
    let release_a = t.hold(Purpose::Answer, "zztwo");
    let mut working = t.ask(&ann, &a2, "When does Acme renew? renews zztwo").await;
    working.until("ack").await;
    // Ben: one working.
    let release_b = t.hold(Purpose::Answer, "zzben");
    let mut bens = t.ask(&ben, &b1, "When does Acme renew? renews zzben").await;
    bens.until("ack").await;

    let mine = t.runs(&ann).await;
    assert_eq!(mine.len(), 2, "{mine:?}");
    assert_eq!(mine[0]["thread"], a2);
    assert_eq!(mine[0]["state"], "working");
    assert_eq!(mine[0]["turn"], Value::Null);
    assert_eq!(mine[0]["message"], "When does Acme renew? renews zztwo");
    assert_eq!(mine[1]["thread"], a1);
    assert_eq!(mine[1]["state"], "done");
    assert_eq!(mine[1]["turn"], turn["id"]);
    let started: DateTime<Utc> = serde_json::from_value(mine[1]["started_at"].clone()).unwrap();
    assert_eq!(started, ts());
    for r in &mine {
        assert_ne!(r["thread"], b1);
    }
    let his = t.runs(&ben).await;
    assert_eq!(his.len(), 1);
    assert_eq!(his[0]["thread"], b1);
    // The admin, who could erase them both, sees no run of theirs.
    assert!(t.runs(&t.f.admin_token).await.is_empty());
    // Without a token: 401.
    let r = t.w.send(Method::GET, "/v1/runs", None, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let _ = release_a.send(());
    let _ = release_b.send(());
    working.rest().await;
    bens.rest().await;
    // Finished ones newest first.
    let mine = t.runs(&ann).await;
    assert_eq!(mine[0]["thread"], a2);
    assert_eq!(mine[0]["state"], "done");
    assert_eq!(mine[1]["thread"], a1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn stop_stops_and_stores_no_turn() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    // Nothing running: 404; a bad id: 400.
    assert_eq!(t.stop(&ann, &thread).await.0, StatusCode::NOT_FOUND);
    assert_eq!(t.stop(&ann, "nope").await.0, StatusCode::BAD_REQUEST);

    let release = t.hold(Purpose::Answer, "zzstop");
    let mut stream = t
        .ask(&ann, &thread, "When does Acme renew? renews zzstop")
        .await;
    stream.until("ack").await;
    let (status, body) = t.stop(&ann, &thread).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body, json!({ "state": "stopping" }));
    let _ = release.send(());
    let rest = stream.rest().await;
    assert_eq!(
        rest.last(),
        Some(&("stopped".to_owned(), json!({}))),
        "{rest:?}"
    );
    assert!(!names_of(&rest).contains(&"turn"));

    // Nothing was stored, and the run says so.
    assert!(t.turns(&ann, &thread).await.is_empty());
    assert_eq!(t.turn_nodes().await, 0);
    let runs = t.runs(&ann).await;
    assert_eq!(runs[0]["state"], "stopped");
    assert_eq!(runs[0]["turn"], Value::Null);
    assert_eq!(t.stop(&ann, &thread).await.0, StatusCode::NOT_FOUND);
    // Watching the stopped run replays its end.
    let replay = t.watch(&ann, &thread).await.unwrap().rest().await;
    assert_eq!(replay.last().unwrap().0, "stopped");

    // The thread can be asked again.
    let again = t
        .ask(&ann, &thread, "When does Acme renew? renews again")
        .await
        .rest()
        .await;
    turn_of(&again);
    assert_eq!(t.turns(&ann, &thread).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn late_stop_is_finishing() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    // The turn is stored, then remembered (a model call the test holds): the run is still
    // working, past the point of no return.
    let release = t.hold(Purpose::Memory, "zzlate");
    let mut stream = t.ask(&ann, &thread, "Acme renews in January zzlate.").await;
    let seen = stream.until("turn").await;
    let turn = turn_of(&seen);
    assert_eq!(t.runs(&ann).await[0]["state"], "working");
    let (status, body) = t.stop(&ann, &thread).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "finishing");
    let _ = release.send(());
    let rest = stream.rest().await;
    assert!(!names_of(&rest).contains(&"stopped"), "{rest:?}");
    let turns = t.turns(&ann, &thread).await;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["id"], turn["id"]);
    let runs = t.runs(&ann).await;
    assert_eq!(runs[0]["state"], "done");
    assert_eq!(runs[0]["turn"], turn["id"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn same_thread_second_ask_is_409() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    let release = t.hold(Purpose::Answer, "zzfirst");
    let mut first = t
        .ask(&ann, &thread, "When does Acme renew? renews zzfirst")
        .await;
    first.until("ack").await;
    let (status, body) = t
        .ask_refused(&ann, &thread, "When does Acme renew? renews zzsecond")
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "already_asking");
    // The refused ask started nothing.
    assert_eq!(t.runs(&ann).await.len(), 1);
    let _ = release.send(());
    turn_of(&first.rest().await);
    // Once it is done, the same person asks again in the same thread.
    turn_of(
        &t.ask(&ann, &thread, "When does Acme renew? renews zzthird")
            .await
            .rest()
            .await,
    );
    assert_eq!(t.turns(&ann, &thread).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn run_cap_is_429() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    assert_eq!(t.runs.max_working(), 3);
    let mut held = Vec::new();
    for i in 0..3 {
        let thread = t.thread(&ann).await;
        let key = format!("zzcap{i}");
        let release = t.hold(Purpose::Answer, &key);
        let mut s = t
            .ask(
                &ann,
                &thread,
                &format!("When does Acme renew? renews {key}"),
            )
            .await;
        s.until("ack").await;
        held.push((release, s));
    }
    let fourth = t.thread(&ann).await;
    let (status, body) = t
        .ask_refused(&ann, &fourth, "When does Acme renew? renews zzcap3")
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["code"], "too_many_running");
    assert!(body["error"].as_str().unwrap().contains('3'), "{body}");
    // Somebody else is not limited by Ann's runs.
    let ben = t.ben.1.clone();
    let bens = t.thread(&ben).await;
    turn_of(
        &t.ask(&ben, &bens, "When does Acme renew? renews zzbens")
            .await
            .rest()
            .await,
    );

    // One finishes: Ann may ask again.
    let (release, mut s) = held.remove(0);
    let _ = release.send(());
    turn_of(&s.rest().await);
    turn_of(
        &t.ask(&ann, &fourth, "When does Acme renew? renews zzcap4")
            .await
            .rest()
            .await,
    );
    for (release, mut s) in held {
        let _ = release.send(());
        turn_of(&s.rest().await);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn two_threads_run_at_once() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let one = t.thread(&ann).await;
    let two = t.thread(&ann).await;
    let release_one = t.hold(Purpose::Answer, "zzalpha");
    let release_two = t.hold(Purpose::Answer, "zzbeta");
    let mut s1 = t
        .ask(&ann, &one, "When does Acme renew? renews zzalpha")
        .await;
    let mut s2 = t
        .ask(&ann, &two, "When does Acme renew? renews zzbeta")
        .await;
    s1.until("ack").await;
    s2.until("ack").await;
    let runs = t.runs(&ann).await;
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|r| r["state"] == "working"), "{runs:?}");
    assert_eq!(t.row(&ann, &one).await["running"], true);
    assert_eq!(t.row(&ann, &two).await["running"], true);
    // The second finishes first; the first is unaffected.
    let _ = release_two.send(());
    turn_of(&s2.rest().await);
    assert_eq!(t.row(&ann, &one).await["running"], true);
    assert_eq!(t.row(&ann, &two).await["running"], false);
    let _ = release_one.send(());
    turn_of(&s1.rest().await);
    assert_eq!(t.turns(&ann, &one).await.len(), 1);
    assert_eq!(t.turns(&ann, &two).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn shared_thread_other_person_cannot_watch_or_stop_my_run() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let thread = t.thread(&ann).await;
    let r =
        t.w.put(
            &format!("/v1/threads/{thread}/people/{}", t.ben.0),
            &ann,
            json!({ "role": "participant" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let (_, cy) = t.w.member(&t.f, "Cy", None, &["member"]).await;

    let release = t.hold(Purpose::Answer, "zzshared");
    let mut mine = t
        .ask(&ann, &thread, "When does Acme renew? renews zzshared")
        .await;
    mine.until("ack").await;

    // Ben is in the thread, and still cannot see, follow or stop Ann's answer.
    for who in [&ben, &cy] {
        assert_eq!(
            t.watch(who, &thread).await.err(),
            Some(StatusCode::NOT_FOUND)
        );
        assert_eq!(t.stop(who, &thread).await.0, StatusCode::NOT_FOUND);
        assert!(t.runs(who).await.is_empty());
    }
    let r = t.w.get(&format!("/v1/threads/{thread}"), &ben).await;
    assert_eq!(r.json()["running"], false);
    assert_eq!(t.row(&ben, &thread).await["running"], false);
    let r = t.w.get(&format!("/v1/threads/{thread}"), &ann).await;
    assert_eq!(r.json()["running"], true);

    // Ben asks in the same thread: his own run, beside hers.
    let his = t
        .ask(&ben, &thread, "When does Acme renew? renews zzhis")
        .await
        .rest()
        .await;
    turn_of(&his);
    let his_runs = t.runs(&ben).await;
    assert_eq!(his_runs.len(), 1);
    assert_eq!(his_runs[0]["message"], "When does Acme renew? renews zzhis");
    // Following "the run" in that thread gives each their own.
    let replay = t.watch(&ben, &thread).await.unwrap().rest().await;
    assert_eq!(turn_of(&replay)["id"], turn_of(&his)["id"]);
    // Ann's run went on untouched.
    let runs = t.runs(&ann).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["state"], "working");

    let _ = release.send(());
    let rest = mine.rest().await;
    assert_ne!(turn_of(&rest)["id"], turn_of(&his)["id"]);
    assert_eq!(t.turns(&ann, &thread).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thread_rows_show_running_and_last_turn_at() {
    let t = T::new().await;
    let (ann, ben) = (t.ann.1.clone(), t.ben.1.clone());
    let thread = t.thread(&ann).await;
    let row = t.row(&ann, &thread).await;
    assert_eq!(row["running"], false);
    assert_eq!(row["last_turn_at"], Value::Null);
    let r =
        t.w.put(
            &format!("/v1/threads/{thread}/people/{}", t.ben.0),
            &ann,
            json!({ "role": "viewer" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let release = t.hold(Purpose::Answer, "zzrow");
    let mut s = t
        .ask(&ann, &thread, "When does Acme renew? renews zzrow")
        .await;
    s.until("ack").await;
    assert_eq!(t.row(&ann, &thread).await["running"], true);
    let r = t.w.get(&format!("/v1/threads/{thread}"), &ann).await;
    assert_eq!(r.json()["running"], true);
    // Only the asker's own run counts.
    assert_eq!(t.row(&ben, &thread).await["running"], false);
    let _ = release.send(());
    let turn = turn_of(&s.rest().await);

    let row = t.row(&ann, &thread).await;
    assert_eq!(row["running"], false);
    assert_eq!(row["last_turn_at"], turn["at"]);
    let r = t.w.get(&format!("/v1/threads/{thread}"), &ann).await;
    assert_eq!(r.json()["running"], false);
    // The viewer can read the turn, so it is their newest too.
    assert_eq!(t.row(&ben, &thread).await["last_turn_at"], turn["at"]);
    // Another thread of Ann's without turns keeps null.
    let empty = t.thread(&ann).await;
    assert_eq!(t.row(&ann, &empty).await["last_turn_at"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn erasure_stops_runs() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    let finished = t.thread(&ann).await;
    turn_of(
        &t.ask(&ann, &finished, "When does Acme renew? renews zzdone")
            .await
            .rest()
            .await,
    );
    let before = t.turn_nodes().await;
    let release = t.hold(Purpose::Answer, "zzerase");
    let mut stream = t
        .ask(&ann, &thread, "When does Acme renew? renews zzerase")
        .await;
    stream.until("ack").await;
    assert_eq!(t.runs.runs_of(t.tenant(), t.ann.0).len(), 2);

    // Ben's run is not touched by Ann's erasure.
    let ben = t.ben.1.clone();
    let bens = t.thread(&ben).await;
    turn_of(
        &t.ask(&ben, &bens, "When does Acme renew? renews zzbenkeeps")
            .await
            .rest()
            .await,
    );

    // A refused erasure (Ben is no admin) stops nothing.
    let r =
        t.w.post(&format!("/v1/people/{}/erase", t.ann.0), &ben, json!({}))
            .await;
    assert!(!r.status.is_success(), "{}", r.text());
    assert_eq!(t.runs.runs_of(t.tenant(), t.ann.0).len(), 2);

    let r =
        t.w.post(
            &format!("/v1/people/{}/erase", t.ann.0),
            &t.f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // Her entries are gone at once, working and finished.
    assert!(t.runs.runs_of(t.tenant(), t.ann.0).is_empty());
    assert_eq!(t.runs.runs_of(t.tenant(), t.ben.0).len(), 1);

    // The run was stopped: it ends without storing anything.
    let _ = release.send(());
    let rest = stream.rest().await;
    assert_eq!(rest.last().unwrap().0, "stopped", "{rest:?}");
    assert_eq!(
        t.turn_nodes().await,
        before + 1,
        "only Ben's turn was added"
    );
    // And it was not put back in the registry when it ended.
    assert!(t.runs.runs_of(t.tenant(), t.ann.0).is_empty());
    assert_eq!(t.runs.runs_of(t.tenant(), t.ben.0)[0].state, RunState::Done);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn finished_entries_expire() {
    let t = T::new().await;
    let ann = t.ann.1.clone();
    let thread = t.thread(&ann).await;
    turn_of(
        &t.ask(&ann, &thread, "When does Acme renew? renews zzexpire")
            .await
            .rest()
            .await,
    );
    assert_eq!(t.runs(&ann).await.len(), 1);

    // Kept for ten minutes after it finished.
    t.advance(Duration::minutes(10) - Duration::seconds(1));
    assert_eq!(t.runs(&ann).await.len(), 1);
    let replay = t.watch(&ann, &thread).await.unwrap().rest().await;
    assert_eq!(replay.last().unwrap().0, "turn");
    t.advance(Duration::seconds(1));
    assert!(t.runs(&ann).await.is_empty());
    assert_eq!(
        t.watch(&ann, &thread).await.err(),
        Some(StatusCode::NOT_FOUND)
    );

    // A working run never expires, however long it takes; its ten minutes start at its end.
    let release = t.hold(Purpose::Answer, "zzslow");
    let mut s = t
        .ask(&ann, &thread, "When does Acme renew? renews zzslow")
        .await;
    s.until("ack").await;
    t.advance(Duration::hours(2));
    let runs = t.runs(&ann).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["state"], "working");
    let _ = release.send(());
    turn_of(&s.rest().await);
    t.advance(Duration::minutes(9));
    assert_eq!(t.runs(&ann).await[0]["state"], "done");
    t.advance(Duration::minutes(1));
    assert!(t.runs(&ann).await.is_empty());
}
