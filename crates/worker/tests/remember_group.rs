#![allow(clippy::unwrap_used)]
//! Spec 0162: the waiting `Remember` jobs of a tenant are taken together and their model calls
//! run together. Nothing is timed and nothing sleeps: a model the test holds shut records when
//! each call starts and ends, and the test opens it.
mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use ko_answer::CollectSteps;
use ko_chat::MemoryKind;
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, ProviderInfo, Purpose,
    RetryPolicy, Usage,
};
use ko_store::Ref;
use ko_worker::{ChatRetry, Job, JobQueue, JobRetry, MAX_REMEMBER_GROUP, Worker};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

static NEXT: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct Seen {
    in_flight: usize,
    max_in_flight: usize,
    /// "start:MESSAGE" and "end:MESSAGE", in the order they happened.
    events: Vec<String>,
    /// What each message's request showed the model.
    prompts: BTreeMap<String, String>,
}

/// The memory model of the tests: every `Memory` call waits for a permit the test gives, then
/// adds the memory "Fact: MESSAGE" (a message that is `BOOM` fails). Other purposes go to the
/// env's own mock at once.
struct Gate {
    inner: Arc<MockChat>,
    /// A name of its own: the model limiter is shared by name, and tests run side by side.
    name: String,
    permits: Semaphore,
    seen: Mutex<Seen>,
}

impl Gate {
    fn new(inner: Arc<MockChat>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            name: format!("gate-{}", NEXT.fetch_add(1, Ordering::SeqCst)),
            permits: Semaphore::new(0),
            seen: Mutex::default(),
        })
    }

    fn open(&self) {
        self.permits.add_permits(1_000);
    }

    fn started(&self) -> usize {
        self.seen
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.starts_with("start:"))
            .count()
    }

    fn max_in_flight(&self) -> usize {
        self.seen.lock().unwrap().max_in_flight
    }

    fn events(&self) -> Vec<String> {
        self.seen.lock().unwrap().events.clone()
    }

    fn prompt(&self, message: &str) -> String {
        self.seen.lock().unwrap().prompts[message].clone()
    }
}

#[async_trait]
impl ChatModel for Gate {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.clone(),
            model: "gate".to_owned(),
            self_hosted: true,
            covered_by_agreement: true,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if request.purpose != Purpose::Memory {
            return self.inner.chat(request).await;
        }
        let prompt = request.messages[0].content.clone();
        let message = prompt
            .lines()
            .next()
            .unwrap()
            .trim_start_matches("Message: ")
            .to_owned();
        {
            let mut seen = self.seen.lock().unwrap();
            seen.in_flight += 1;
            seen.max_in_flight = seen.max_in_flight.max(seen.in_flight);
            seen.events.push(format!("start:{message}"));
            seen.prompts.insert(message.clone(), prompt);
        }
        self.permits.acquire().await.unwrap().forget();
        {
            let mut seen = self.seen.lock().unwrap();
            seen.in_flight -= 1;
            seen.events.push(format!("end:{message}"));
        }
        if message == "BOOM" {
            return Err(ModelError::Scripted("memory model refused".into()));
        }
        Ok(ChatResponse {
            text: String::new(),
            json: Some(json!({
                "add": [{ "kind": "about_me", "text": format!("Fact: {message}") }],
                "update": [], "remove": []
            })),
            usage: Usage {
                input_tokens: INPUT,
                output_tokens: OUTPUT,
            },
            model: "gate".into(),
        })
    }
}

/// Lets every other task run, as often as it takes; panics if the condition never holds (a
/// hung test is a failed one).
async fn until(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..100_000 {
        if cond() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("never happened: {what}");
}

/// Long enough for anything that could happen without a permit to have happened.
async fn settle() {
    for _ in 0..500 {
        tokio::task::yield_now().await;
    }
}

fn no_waiting() -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    }
}

/// An env whose model is the gate (shut), with a tenant.
async fn gated(max_calls: Option<u32>) -> (Env, T, Arc<Gate>) {
    let mut e = env();
    let gate = Gate::new(e.chat.clone());
    e.models = ModelSet::offline(gate.clone());
    e.rt = e.runtime(Setup::default()).with_job_retry(no_waiting());
    if let Some(n) = max_calls {
        e.rt = e.rt.clone().with_chat_retry(ChatRetry {
            policy: RetryPolicy::default().with_max_concurrency(n),
            ..instant_retries()
        });
    }
    let t = e.tenant("acme-co").await;
    (e, t, gate)
}

/// The asks, in order, as `(person, message)`: each person gets a thread of their own, each
/// ask stores a turn and queues a `Remember` job.
async fn ask_all(e: &Env, t: &T, asks: &[(&str, &str)]) -> BTreeMap<String, PersonId> {
    let mut people: BTreeMap<String, PersonId> = BTreeMap::new();
    let mut threads = BTreeMap::new();
    for (who, _) in asks {
        if !people.contains_key(*who) {
            let p = t.add_person(who, &["member"]).await;
            let thread =
                t.rt.chat
                    .create_thread(&t.rt_ctx(p), None, ts())
                    .await
                    .unwrap();
            people.insert((*who).to_owned(), p);
            threads.insert((*who).to_owned(), thread.id);
        }
    }
    for (who, message) in asks {
        *e.router_reply.lock().unwrap() = json!({
            "ack": "Noted.", "plan": "answer", "clarifying_question": null,
            "search_terms": [], "types": [],
            "standalone_question": "", "intent": "preference", "noted": Value::Null
        });
        let sink = CollectSteps::new();
        t.rt.chat_ask(
            &t.rt_ctx(people[*who]),
            threads[*who],
            message,
            &sink,
            &ko_chat::Stop::new(),
            ts(),
        )
        .await
        .unwrap();
    }
    people
}

async fn memories_of(t: &T, p: PersonId) -> Vec<String> {
    let mut m = t.rt.chat.memories(&t.rt_ctx(p)).await.unwrap();
    m.sort_by_key(|m| (m.created_at, m.id));
    m.into_iter().map(|m| m.text).collect()
}

async fn remember_commits(t: &T) -> usize {
    t.store()
        .log(&t.sys(), &Ref::main(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|c| c.meta.message == "remember")
        .count()
}

fn memory_calls(e: &Env) -> usize {
    e.chat
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Memory)
        .count()
}

#[tokio::test]
async fn the_group_size_is_eight_the_limiters_places() {
    assert_eq!(MAX_REMEMBER_GROUP, 8);
}

#[tokio::test]
async fn jobs_of_different_people_have_their_calls_in_flight_together() {
    let (e, t, gate) = gated(None).await;
    let asks = [
        ("ann", "m1"),
        ("ben", "m2"),
        ("cy", "m3"),
        ("di", "m4"),
        ("ed", "m5"),
    ];
    let people = ask_all(&e, &t, &asks).await;
    assert_eq!(e.queue.pending().await, 5);
    let worker = Worker::new(e.rt.clone());

    let (ran, ()) = tokio::join!(worker.run_once(ts()), async {
        until("five calls in flight", || gate.started() == 5).await;
        // All five at once, all five jobs leased by the one run, nothing written yet.
        assert_eq!(gate.max_in_flight(), 5);
        assert_eq!(e.queue.pending().await, 0);
        assert_eq!(e.queue.unfinished().await.len(), 5);
        for p in people.values() {
            assert!(memories_of(&t, *p).await.is_empty());
        }
        gate.open();
    });
    assert!(ran);
    assert!(e.queue.unfinished().await.is_empty());
    assert!(e.queue.dead().await.is_empty());
    for (who, message) in asks {
        assert_eq!(
            memories_of(&t, people[who]).await,
            [format!("Fact: {message}")]
        );
    }
    // One commit for each person, as one job at a time would make.
    assert_eq!(remember_commits(&t).await, 5);
    assert!(!worker.run_once(ts()).await, "the one run took all five");
}

#[tokio::test]
async fn never_more_in_flight_than_the_limiter_allows() {
    let (e, t, gate) = gated(Some(3)).await;
    let asks: Vec<(String, String)> = (0..8).map(|k| (format!("p{k}"), format!("m{k}"))).collect();
    let refs: Vec<(&str, &str)> = asks.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let people = ask_all(&e, &t, &refs).await;
    let worker = Worker::new(e.rt.clone());

    let (ran, ()) = tokio::join!(worker.run_once(ts()), async {
        until("three calls in flight", || gate.started() == 3).await;
        settle().await;
        // The limiter decides: the other five wait in it, the group has no cap of its own.
        assert_eq!(gate.started(), 3);
        gate.open();
    });
    assert!(ran);
    assert_eq!(gate.max_in_flight(), 3);
    assert_eq!(gate.started(), 8);
    for (who, message) in &asks {
        assert_eq!(
            memories_of(&t, people[who.as_str()]).await,
            [format!("Fact: {message}")]
        );
    }
    assert!(e.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn two_turns_of_one_person_are_not_in_flight_together() {
    let (e, t, gate) = gated(None).await;
    let people = ask_all(&e, &t, &[("ann", "A1"), ("ben", "B1"), ("ann", "A2")]).await;
    let worker = Worker::new(e.rt.clone());

    let (ran, ()) = tokio::join!(worker.run_once(ts()), async {
        until("two calls in flight", || gate.started() == 2).await;
        settle().await;
        // Ann's second turn waits for her first: it is shown what the first left.
        assert_eq!(gate.events(), ["start:A1", "start:B1"]);
        gate.open();
    });
    assert!(ran);
    let events = gate.events();
    let pos = |what: &str| events.iter().position(|e| e == what).unwrap();
    assert!(pos("end:A1") < pos("start:A2"), "{events:?}");
    assert!(gate.prompt("A2").contains("[0] Fact: A1"));
    assert!(!gate.prompt("A1").contains("Fact"));
    assert_eq!(gate.max_in_flight(), 2);
    assert_eq!(
        memories_of(&t, people["ann"]).await,
        ["Fact: A1", "Fact: A2"]
    );
    assert_eq!(memories_of(&t, people["ben"]).await, ["Fact: B1"]);
    // Ann's two turns touch different memories: one commit for her, one for Ben.
    assert_eq!(remember_commits(&t).await, 2);
}

#[tokio::test]
async fn a_failing_call_fails_only_its_job_and_it_is_queued_once() {
    let (e, t, gate) = gated(None).await;
    gate.open();
    let people = ask_all(
        &e,
        &t,
        &[
            ("ann", "ok1"),
            ("ben", "BOOM"),
            ("cy", "ok2"),
            ("ben", "ok3"),
        ],
    )
    .await;
    let worker = Worker::new(e.rt.clone());
    assert!(worker.run_once(ts()).await);

    // The others are written, Ben's later turn too; no call was made twice.
    assert_eq!(memories_of(&t, people["ann"]).await, ["Fact: ok1"]);
    assert_eq!(memories_of(&t, people["cy"]).await, ["Fact: ok2"]);
    assert_eq!(memories_of(&t, people["ben"]).await, ["Fact: ok3"]);
    assert_eq!(gate.started(), 4);
    // The failed job is back, once, with one failure; nothing is dead.
    assert!(e.queue.dead().await.is_empty());
    let left = e.queue.unfinished().await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].attempts, 1);
    assert!(matches!(left[0].job, Job::Remember { .. }));
    assert_eq!(e.queue.pending().await, 1);

    // It runs again on its own, and fails again under the queue's rules (third failure
    // dead-letters), not earlier.
    assert!(worker.run_once(ts()).await);
    assert_eq!(e.queue.unfinished().await[0].attempts, 2);
    assert!(e.queue.dead().await.is_empty());
    assert!(worker.run_once(ts()).await);
    assert_eq!(e.queue.dead().await.len(), 1);
    assert_eq!(gate.started(), 6);
}

#[tokio::test]
async fn a_head_moved_by_another_writer_repeats_no_call_and_loses_nothing() {
    let (e, t, gate) = gated(None).await;
    let people = ask_all(&e, &t, &[("ann", "m1"), ("ben", "m2"), ("cy", "m3")]).await;
    let worker = Worker::new(e.rt.clone());
    let ann = people["ann"];

    let (ran, ()) = tokio::join!(worker.run_once(ts()), async {
        until("three calls in flight", || gate.started() == 3).await;
        // Another writer commits while the model is thinking: Ann writes by hand the very
        // memory the model is about to add.
        t.rt.chat
            .add_memory(&t.rt_ctx(ann), MemoryKind::AboutMe, "Fact: m1", ts())
            .await
            .unwrap();
        gate.open();
    });
    assert!(ran);
    // Ann's list was read before the hand-written memory; the write starts from a fresh list,
    // sees the duplicate and adds nothing, as a single job's write does. No call was made again.
    assert_eq!(memories_of(&t, ann).await, ["Fact: m1"]);
    assert_eq!(memories_of(&t, people["ben"]).await, ["Fact: m2"]);
    assert_eq!(memories_of(&t, people["cy"]).await, ["Fact: m3"]);
    assert_eq!(gate.started(), 3);
    assert!(e.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn an_ingest_waits_for_the_group_of_its_tenant() {
    let (e, t, gate) = gated(None).await;
    let people = ask_all(&e, &t, &[("ann", "m1"), ("ben", "m2"), ("cy", "m3")]).await;
    let source = t.source("Fact 0: Acme attr_0 is value_0.", None).await;
    e.script_ok(empty_extraction());
    let worker = Worker::new(e.rt.clone());
    let extraction_calls = || {
        e.chat
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Extraction)
            .count()
    };

    let (ran, ()) = tokio::join!(worker.run_once(ts()), async {
        until("three calls in flight", || gate.started() == 3).await;
        // The ingest arrives while the group runs.
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![source],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        // Another drain finds the tenant's lane taken and starts nothing.
        assert!(!worker.run_once(ts()).await);
        settle().await;
        assert_eq!(extraction_calls(), 0);
        assert_eq!(e.queue.pending().await, 1);
        gate.open();
    });
    assert!(ran);
    assert_eq!(extraction_calls(), 0, "the group did not run the ingest");
    for (who, message) in [("ann", "m1"), ("ben", "m2"), ("cy", "m3")] {
        assert_eq!(
            memories_of(&t, people[who]).await,
            [format!("Fact: {message}")]
        );
    }
    // Now it is the ingest's turn.
    assert!(worker.run_once(ts()).await);
    assert_eq!(extraction_calls(), 1);
    assert!(e.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn a_group_leaves_the_memories_one_job_at_a_time_leaves() {
    let asks = [
        ("ann", "m1"),
        ("ben", "m2"),
        ("ann", "m3"),
        ("cy", "m4"),
        ("ben", "m5"),
        ("ann", "m6"),
    ];
    let mut outcomes = Vec::new();
    for group in [1usize, MAX_REMEMBER_GROUP] {
        let (e, t, gate) = gated(None).await;
        gate.open();
        let people = ask_all(&e, &t, &asks).await;
        let worker = Worker::new(e.rt.clone()).with_max_remember_group(group);
        assert_eq!(
            worker.run_until_idle(ts()).await,
            if group == 1 { 6 } else { 1 }
        );
        let mut per: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (who, p) in &people {
            let mut m = memories_of(&t, *p).await;
            m.sort();
            per.insert(who.clone(), m);
        }
        // What each message was shown: the memories its person had before it.
        // (Memories made at the same instant are listed in the order of their random ids, so
        // the list is compared without its numbers or its order.)
        let shown: Vec<Vec<String>> = asks
            .iter()
            .map(|(_, m)| {
                let mut lines: Vec<String> = gate
                    .prompt(m)
                    .lines()
                    .filter(|l| l.starts_with('['))
                    .map(|l| l.split_once("] ").unwrap().1.to_owned())
                    .collect();
                lines.sort();
                lines
            })
            .collect();
        assert!(e.queue.unfinished().await.is_empty());
        assert_eq!(memory_calls(&e), 0, "the gate answers, not the mock");
        outcomes.push((per, shown));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[1].0["ann"], ["Fact: m1", "Fact: m3", "Fact: m6"]);
}
