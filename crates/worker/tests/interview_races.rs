#![allow(clippy::unwrap_used)]
//! Spec 0105: interview work survives lost head races. Spike 0095 found replies lost with
//! four or more concurrent interviewers; every reply the request acknowledged must be
//! ingested, or the job dead-lettered, never dropped with `Ok`.
mod common;

use std::sync::Arc;

use common::*;
use ko_control::Metric;
use ko_kernel::*;
use ko_store::Ref;
use ko_worker::{JobQueue, RuntimeError, WorkState, Worker};

mod capture {
    use std::fmt::Write;
    use std::sync::{Arc, Mutex};
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    #[derive(Clone, Default)]
    pub struct Log(pub Arc<Mutex<Vec<(Level, String)>>>);
    struct Fields(String);
    impl Visit for Fields {
        fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
            let _ = write!(self.0, "{}={:?} ", f.name(), v);
        }
    }
    impl Subscriber for Log {
        fn enabled(&self, m: &Metadata<'_>) -> bool {
            *m.level() <= Level::WARN
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, e: &Event<'_>) {
            let mut fields = Fields(String::new());
            e.record(&mut fields);
            self.0.lock().unwrap().push((*e.metadata().level(), fields.0));
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
}

const INTERVIEWERS: usize = 8;
const REPLIES: usize = 10;

/// What a client does with a request that lost a head race: asks again.
async fn retried<T, F, Fut>(mut call: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, RuntimeError>>,
{
    for _ in 0..200 {
        match call().await {
            Ok(v) => return v,
            Err(e) if e.is_head_moved() => tokio::task::yield_now().await,
            Err(e) => panic!("{e}"),
        }
    }
    panic!("the request lost its race 200 times");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_concurrent_interviews_ingest_every_acknowledged_reply() {
    let log = capture::Log::default();
    tracing::subscriber::set_global_default(log.clone()).unwrap();
    let e = Arc::new(env());
    let t = Arc::new(e.tenant("acme-co").await);
    // Empty extractions: this test counts sources, not claims.
    for _ in 0..(INTERVIEWERS * REPLIES * 4) {
        e.script_ok(empty_extraction());
    }
    let mut people = Vec::new();
    for n in 0..INTERVIEWERS {
        let person = t.add_person(&format!("Person {n}"), &["member"]).await;
        let ctx = t.rt_ctx(person);
        let id =
            t.rt.sessions
                .self_start(&ctx, "Payment terms", InterviewMode::Text, "en", ts())
                .await
                .unwrap()
                .value
                .id;
        t.rt.sessions.start(&ctx, id, false, ts()).await.unwrap();
        people.push((ctx, id));
    }

    let mut tasks = Vec::new();
    for (ctx, id) in people.clone() {
        let (e, t) = (e.clone(), t.clone());
        tasks.push(tokio::spawn(async move {
            let worker = Worker::new(e.rt.clone());
            let mut acknowledged = 0usize;
            for n in 0..REPLIES {
                let text = format!("Reply {n} about payment terms.");
                retried(|| t.rt.queue_interview_reply(&ctx, id, &text, "en", false, ts())).await;
                acknowledged += 1;
                worker.run_until_idle(ts()).await;
            }
            retried(|| t.rt.queue_interview_complete(&ctx, id, ts())).await;
            worker.run_until_idle(ts()).await;
            acknowledged
        }));
    }
    let mut acknowledged = 0;
    for task in tasks {
        acknowledged += task.await.unwrap();
    }
    assert_eq!(acknowledged, INTERVIEWERS * REPLIES);

    // Whatever is still queued (jobs another drain left, or sent back) is worked now.
    let worker = Worker::new(e.rt.clone());
    for _ in 0..50 {
        worker.run_until_idle(ts()).await;
        if e.queue.unfinished().await.is_empty() {
            break;
        }
    }

    for (l, m) in log.0.lock().unwrap().iter() {
        eprintln!("LOG {l} {m}");
    }
    let dead = e.queue.dead().await;
    assert!(dead.is_empty(), "dead-lettered: {dead:?}");
    for (ctx, id) in &people {
        let work = t.rt.interview_work(ctx, *id).await.unwrap();
        assert_eq!(work.state, WorkState::Done, "{work:?}");
        let view = t.graph().view(&t.sys(), &Ref::main()).await.unwrap();
        let node = view.node((*id).into()).await.unwrap().unwrap();
        assert_eq!(node.props["status"], "completed");
        let replies = node.props["transcript"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["speaker"] == "interviewee")
            .count();
        assert_eq!(replies, REPLIES, "every acknowledged reply is stored");
    }
    assert_eq!(
        e.totals(t.id()).await[&Metric::SourcesIngested],
        (INTERVIEWERS * REPLIES) as u64,
        "every acknowledged reply is ingested"
    );
}
