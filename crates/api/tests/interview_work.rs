#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Interview replies and completion on the queue over HTTP (spec 0062, ADR 0013).
mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use common::*;
use ko_kernel::{InterviewId, TenantId};
use ko_worker::{Job, Worker};
use serde_json::{Value, json};

struct Setup {
    w: World,
    ann: String,
    id: String,
    /// Interview-purpose model calls so far.
    calls: Arc<AtomicUsize>,
    /// While true the interview model fails.
    down: Arc<AtomicBool>,
    /// What each interview call was shown, as text.
    prompts: Arc<Mutex<Vec<String>>>,
    tenant: TenantId,
}

async fn setup(manual_worker: bool) -> Setup {
    let w = World::with_options(WorldOptions {
        manual_worker,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;
    let calls: Arc<AtomicUsize> = Arc::default();
    let down: Arc<AtomicBool> = Arc::default();
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    {
        let (calls, down, prompts) = (calls.clone(), down.clone(), prompts.clone());
        *w.hook.lock().unwrap() = Some(Box::new(move |req| {
            if req.purpose != ko_models::Purpose::Interview {
                return None;
            }
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            prompts.lock().unwrap().push(
                req.messages
                    .iter()
                    .map(|m| m.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            if down.load(Ordering::SeqCst) {
                return Some(Err("secret provider detail".to_owned()));
            }
            Some(Ok(
                json!({ "message": format!("Question {n}."), "done": false }),
            ))
        }));
    }
    let r = w
        .post(
            "/v1/interviews",
            &ann,
            json!({ "topic": "Acme payments", "mode": "text", "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(&format!("/v1/interviews/{id}/start"), &ann, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    Setup {
        w,
        ann,
        id,
        calls,
        down,
        prompts,
        tenant: f.tenant,
    }
}

impl Setup {
    async fn reply(&self, path_suffix: &str, text: &str) -> Resp {
        self.w
            .post(
                &format!("/v1/interviews/{}/reply{path_suffix}", self.id),
                &self.ann,
                json!({ "text": text, "language": "en" }),
            )
            .await
    }

    async fn get(&self) -> Value {
        let r = self
            .w
            .get(&format!("/v1/interviews/{}", self.id), &self.ann)
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()
    }

    /// Runs whatever is queued, as an external worker would.
    async fn run_worker(&self) -> usize {
        Worker::new(self.w.rt.clone()).run_until_idle(ts()).await
    }

    /// Texts of the transcript as `speaker: text`.
    fn lines(body: &Value) -> Vec<String> {
        body["transcript"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{}: {}",
                    e["speaker"].as_str().unwrap(),
                    e["text"].as_str().unwrap()
                )
            })
            .collect()
    }

    /// Looks at the interview until its work settles (the inline worker runs on this thread,
    /// so a yield is all it needs; no clock is involved).
    async fn settled(&self) -> Value {
        for _ in 0..2000 {
            let body = self.get().await;
            if matches!(body["work"]["state"].as_str(), Some("done" | "failed")) {
                return body;
            }
            tokio::task::yield_now().await;
        }
        panic!("the work never settled: {}", self.get().await);
    }
}

#[tokio::test]
async fn a_reply_answers_202_with_the_work_then_the_next_question_appears_on_the_interview() {
    let s = setup(false).await;
    let r = s.reply("", "Acme pays net 30.").await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let body = r.json();
    assert_eq!(body["id"], s.id.as_str());
    assert_eq!(body["status"], "active");
    assert_eq!(body["work"]["state"], "queued");
    assert_eq!(body["work"]["pending"], 1);
    assert_eq!(body["work"]["error"], Value::Null);
    // The words are in the answer; the next question is not there yet.
    assert_eq!(body["interviewer"], Value::Null);
    assert_eq!(
        Setup::lines(&body),
        ["interviewer: Question 1.", "interviewee: Acme pays net 30."]
    );

    let body = s.settled().await;
    assert_eq!(body["work"]["state"], "done");
    assert_eq!(body["work"]["pending"], 0);
    assert_eq!(body["interviewer"], "Question 2.");
    assert_eq!(body["done"], false);
    assert_eq!(body["replies"], 1);
    assert_eq!(
        Setup::lines(&body),
        [
            "interviewer: Question 1.",
            "interviewee: Acme pays net 30.",
            "interviewer: Question 2."
        ]
    );
}

#[tokio::test]
async fn wait_holds_the_request_until_the_work_is_done_and_the_answer_is_200() {
    let s = setup(false).await;
    let r = s.reply("?wait=25", "Acme pays net 30.").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["work"]["state"], "done");
    assert_eq!(body["interviewer"], "Question 2.");

    // The same on a read: the request is held while the work is not settled.
    let r =
        s.w.get(&format!("/v1/interviews/{}?wait=5", s.id), &s.ann)
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["work"]["state"], "done");

    for bad in ["abc", "-1", "NaN"] {
        let r = s.reply(&format!("?wait={bad}"), "x").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.text());
    }
}

#[tokio::test(start_paused = true)]
async fn wait_gives_up_when_the_time_passes_and_never_waits_more_than_25_seconds() {
    // Nobody runs the queue: the work cannot finish.
    let s = setup(true).await;
    let t0 = tokio::time::Instant::now();
    let r = s.reply("?wait=2", "Acme pays net 30.").await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    assert_eq!(r.json()["work"]["state"], "queued");
    assert_eq!(t0.elapsed(), std::time::Duration::from_secs(2));

    let t1 = tokio::time::Instant::now();
    let r = s.reply("?wait=1000", "And more.").await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(r.json()["work"]["pending"], 2);
    assert_eq!(t1.elapsed(), std::time::Duration::from_secs(25));

    // Without `wait` the answer is immediate.
    let t2 = tokio::time::Instant::now();
    let r = s.reply("", "Again.").await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(t2.elapsed(), std::time::Duration::ZERO);
}

#[tokio::test]
async fn two_quick_replies_are_answered_in_the_order_they_were_posted() {
    let s = setup(true).await;
    let a = s.reply("", "First answer.").await;
    let b = s.reply("", "Second answer.").await;
    assert_eq!(a.status, StatusCode::ACCEPTED);
    assert_eq!(b.status, StatusCode::ACCEPTED);
    assert_eq!(a.json()["work"]["pending"], 1);
    assert_eq!(b.json()["work"]["pending"], 2);
    // Both are stored before any question is asked.
    assert_eq!(
        Setup::lines(&b.json()),
        [
            "interviewer: Question 1.",
            "interviewee: First answer.",
            "interviewee: Second answer."
        ]
    );
    assert_eq!(s.calls.load(Ordering::SeqCst), 1);

    s.run_worker().await;
    let body = s.get().await;
    assert_eq!(body["work"]["state"], "done");
    assert_eq!(
        Setup::lines(&body),
        [
            "interviewer: Question 1.",
            "interviewee: First answer.",
            "interviewer: Question 2.",
            "interviewee: Second answer.",
            "interviewer: Question 3."
        ]
    );
    let prompts = s.prompts.lock().unwrap().clone();
    assert!(prompts[1].contains("First answer.") && !prompts[1].contains("Second answer."));
    assert!(prompts[2].contains("Second answer.") && prompts[2].contains("Question 2."));
}

#[tokio::test]
async fn a_failing_model_gives_failed_keeps_the_reply_and_retry_succeeds() {
    let s = setup(true).await;
    s.down.store(true, Ordering::SeqCst);
    let r = s.reply("", "Our depot code is TOPSECRET-4711.").await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    s.run_worker().await;

    let body = s.get().await;
    assert_eq!(body["work"]["state"], "failed");
    assert_eq!(body["work"]["pending"], 1);
    let message = body["work"]["error"].as_str().unwrap();
    assert!(!message.contains("TOPSECRET") && !message.contains("secret provider detail"));
    assert!(message.contains("saved"), "{message}");
    // The reply is still there.
    assert_eq!(
        Setup::lines(&body),
        [
            "interviewer: Question 1.",
            "interviewee: Our depot code is TOPSECRET-4711."
        ]
    );

    s.down.store(false, Ordering::SeqCst);
    let r =
        s.w.post(&format!("/v1/interviews/{}/retry", s.id), &s.ann, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    assert_eq!(r.json()["work"]["state"], "queued");
    assert_eq!(r.json()["work"]["error"], Value::Null);
    s.run_worker().await;
    let body = s.get().await;
    assert_eq!(body["work"]["state"], "done");
    assert_eq!(body["transcript"].as_array().unwrap().len(), 3);

    // Nothing owed: retry answers 200 and queues nothing.
    let r =
        s.w.post(
            &format!("/v1/interviews/{}/retry?wait=1", s.id),
            &s.ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.w.rt.queue().pending().await, 0);
}

#[tokio::test]
async fn a_duplicated_job_stores_and_asks_nothing_twice() {
    let s = setup(true).await;
    s.reply("", "Acme pays net 30.").await;
    for _ in 0..2 {
        s.w.rt
            .queue()
            .enqueue(Job::InterviewWork {
                tenant: s.tenant,
                interview: s.id.parse::<InterviewId>().unwrap(),
                person: s.person().await,
            })
            .await
            .unwrap();
    }
    assert_eq!(s.run_worker().await, 3);
    assert_eq!(s.calls.load(Ordering::SeqCst), 2, "start plus one answer");
    let body = s.get().await;
    assert_eq!(body["transcript"].as_array().unwrap().len(), 3);
    assert_eq!(body["work"]["state"], "done");
}

impl Setup {
    async fn person(&self) -> ko_kernel::PersonId {
        let me = self.w.get("/v1/me", &self.ann).await;
        me.json()["person"].as_str().unwrap().parse().unwrap()
    }
}

#[tokio::test]
async fn complete_is_worked_after_the_replies_and_done_means_the_knowledge_is_in() {
    let s = setup(true).await;
    s.reply("", "Acme pays net 30.").await;
    s.reply("", "Acme invoices monthly.").await;
    s.w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    let r =
        s.w.post(
            &format!("/v1/interviews/{}/complete", s.id),
            &s.ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let body = r.json();
    assert_eq!(body["work"]["state"], "queued");
    assert_eq!(body["work"]["pending"], 3);
    assert_eq!(body["status"], "active", "nothing has been worked yet");
    assert_eq!(body["replies"], 2);

    // Once asked, no more replies; asking again queues again and finishes once.
    let late = s.reply("", "Too late.").await;
    assert_eq!(late.status, StatusCode::CONFLICT, "{}", late.text());
    let again =
        s.w.post(
            &format!("/v1/interviews/{}/complete", s.id),
            &s.ann,
            json!({}),
        )
        .await;
    assert_eq!(again.status, StatusCode::ACCEPTED);

    s.run_worker().await;
    let body = s.get().await;
    assert_eq!(body["work"]["state"], "done", "{body}");
    assert_eq!(body["status"], "completed");
    assert_eq!(s.calls.load(Ordering::SeqCst), 3, "start and two answers");
    let found = s.w.get("/v1/search?q=net%2030&limit=5", &s.ann).await;
    assert!(
        found.json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["type"] == "Claim" && n["props"]["statement"] == "Acme pays net 30."),
        "{}",
        found.text()
    );

    // A finished interview cannot be finished or replied to again.
    let r =
        s.w.post(
            &format!("/v1/interviews/{}/complete", s.id),
            &s.ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(s.reply("", "More.").await.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn complete_with_wait_is_200_with_the_interview_completed() {
    let s = setup(false).await;
    s.w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
    )]));
    assert_eq!(
        s.reply("?wait=25", "Acme pays net 30.").await.status,
        StatusCode::OK
    );
    let r =
        s.w.post(
            &format!("/v1/interviews/{}/complete?wait=25", s.id),
            &s.ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["status"], "completed");
    assert_eq!(r.json()["replies"], 1);
    assert_eq!(r.json()["work"]["state"], "done");
}

#[tokio::test]
async fn another_person_and_another_tenant_cannot_read_or_drive_the_work() {
    let s = setup(true).await;
    s.reply("", "Acme pays net 30.").await;
    let f = s.w.tenant("rival").await;
    let (_, rival) = s.w.member(&f, "Rae", None, &["member"]).await;
    for token in [&rival] {
        let r = s.w.get(&format!("/v1/interviews/{}", s.id), token).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
        for action in ["reply", "complete", "retry"] {
            let r =
                s.w.post(
                    &format!("/v1/interviews/{}/{action}", s.id),
                    token,
                    json!({ "text": "hi" }),
                )
                .await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{action}: {}", r.text());
        }
    }
    // Someone in the same tenant, even a lead who manages the interviewee, is not the
    // interviewee either.
    let f2 = s.w.tenant("same").await;
    let (_, a) = s.w.member(&f2, "Ann2", None, &["member"]).await;
    let (_, b) = s.w.member(&f2, "Ben2", None, &["member"]).await;
    let r =
        s.w.post(
            "/v1/interviews",
            &a,
            json!({ "topic": "t", "mode": "text" }),
        )
        .await;
    let theirs = r.json()["id"].as_str().unwrap().to_owned();
    s.w.post(&format!("/v1/interviews/{theirs}/start"), &a, json!({}))
        .await;
    for (method_get, path) in [
        (true, format!("/v1/interviews/{theirs}")),
        (false, format!("/v1/interviews/{theirs}/reply")),
        (false, format!("/v1/interviews/{theirs}/complete")),
        (false, format!("/v1/interviews/{theirs}/retry")),
    ] {
        let r = if method_get {
            s.w.get(&path, &b).await
        } else {
            s.w.post(&path, &b, json!({ "text": "hi" })).await
        };
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
    }
    // Nothing was written by the refused requests.
    let body = s.get().await;
    assert_eq!(body["transcript"].as_array().unwrap().len(), 2);
    assert_eq!(s.w.rt.queue().pending().await, 1);
}

#[tokio::test]
async fn a_queue_that_refuses_gives_503_but_the_reply_is_kept_and_retry_queues_it() {
    let s = setup(true).await;
    s.w.queue_down.store(true, Ordering::SeqCst);
    let r = s.reply("", "Acme pays net 30.").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
    s.w.queue_down.store(false, Ordering::SeqCst);

    let body = s.get().await;
    assert_eq!(
        Setup::lines(&body),
        ["interviewer: Question 1.", "interviewee: Acme pays net 30."]
    );
    assert_eq!(body["work"]["pending"], 1);
    let r =
        s.w.post(&format!("/v1/interviews/{}/retry", s.id), &s.ann, json!({}))
            .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    s.run_worker().await;
    assert_eq!(s.get().await["work"]["state"], "done");
}

#[tokio::test]
async fn nothing_a_job_logs_contains_the_reply_or_the_providers_words() {
    use std::io::Write;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);
    impl Write for Logs {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for Logs {
        type Writer = Logs;
        fn make_writer(&'a self) -> Logs {
            self.clone()
        }
    }
    let logs = Logs::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .finish(),
    );
    let s = setup(true).await;
    s.down.store(true, Ordering::SeqCst);
    s.reply("", "The vault code is TOPSECRET-4711.").await;
    s.run_worker().await;
    assert_eq!(s.get().await["work"]["state"], "failed");
    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        captured.contains("interview work failed"),
        "the failure is logged: {captured}"
    );
    assert!(!captured.contains("TOPSECRET"), "{captured}");
    assert!(!captured.contains("secret provider detail"), "{captured}");
}
