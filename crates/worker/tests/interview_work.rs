#![allow(clippy::unwrap_used)]
//! Interview replies and completion on the queue (spec 0062).
mod common;

use std::sync::atomic::Ordering;

use common::*;
use ko_control::Metric;
use ko_kernel::*;
use ko_models::ChatRole;
use ko_store::Ref;
use ko_worker::{Job, JobQueue, RuntimeError, WorkState, Worker};
use serde_json::Value;

struct Started {
    env: Env,
    t: T,
    ctx: TenantCtx,
    id: InterviewId,
    person: PersonId,
}

async fn started() -> Started {
    let env = env();
    let t = env.tenant("acme-co").await;
    let person = t.add_person("Ann", &["member"]).await;
    let ctx = t.rt_ctx(person);
    let id =
        t.rt.sessions
            .self_start(&ctx, "Payment terms", InterviewMode::Text, "en", ts())
            .await
            .unwrap()
            .value
            .id;
    t.rt.sessions.start(&ctx, id, false, ts()).await.unwrap();
    Started {
        env,
        t,
        ctx,
        id,
        person,
    }
}

impl Started {
    async fn transcript(&self) -> Vec<Value> {
        let sys = self.t.sys();
        let view = self.t.graph().view(&sys, &Ref::main()).await.unwrap();
        let node = view.node(self.id.into()).await.unwrap().unwrap();
        node.props["transcript"].as_array().unwrap().clone()
    }

    async fn speakers(&self) -> Vec<String> {
        self.transcript()
            .await
            .iter()
            .map(|e| e["speaker"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn reply(&self, text: &str, at: i64) -> ko_worker::InterviewWork {
        self.t
            .rt
            .queue_interview_reply(
                &self.ctx,
                self.id,
                text,
                "en",
                false,
                ts() + chrono::Duration::seconds(at),
            )
            .await
            .unwrap()
    }

    async fn work(&self) -> ko_worker::InterviewWork {
        self.t.rt.interview_work(&self.ctx, self.id).await.unwrap()
    }

    fn calls(&self) -> usize {
        self.env.interview_requests.lock().unwrap().len()
    }

    async fn drain(&self) -> usize {
        Worker::new(self.env.rt.clone()).run_until_idle(ts()).await
    }
}

#[tokio::test]
async fn a_reply_is_stored_and_queued_and_the_job_answers_it() {
    let s = started().await;
    let before = s.calls();

    let work = s.reply("Acme pays net 30.", 1).await;
    assert_eq!(work.state, WorkState::Queued);
    assert_eq!(work.pending, 1);
    assert_eq!(work.error, None);
    // The words are stored; the model has not been asked.
    assert_eq!(s.speakers().await, ["interviewer", "interviewee"]);
    assert_eq!(s.calls(), before);
    assert_eq!(s.env.queue.pending().await, 1);

    assert_eq!(s.drain().await, 1);
    let work = s.work().await;
    assert_eq!(work.state, WorkState::Done);
    assert_eq!(work.pending, 0);
    assert_eq!(
        s.speakers().await,
        ["interviewer", "interviewee", "interviewer"]
    );
    assert_eq!(s.calls(), before + 1);
    // The answer carries the model's `done` flag.
    assert_eq!(s.transcript().await[2]["done"], false);
    assert!(s.env.queue.dead().await.is_empty());
}

#[tokio::test]
async fn a_duplicated_job_stores_and_asks_for_nothing_twice() {
    let s = started().await;
    s.reply("Acme pays net 30.", 1).await;
    // The same job queued three more times (a retry, a lost acknowledgement).
    for _ in 0..3 {
        s.env
            .queue
            .enqueue(Job::InterviewWork {
                tenant: s.t.id(),
                interview: s.id,
                person: s.person,
            })
            .await
            .unwrap();
    }
    let before = s.calls();
    assert_eq!(s.drain().await, 4);
    assert_eq!(s.calls(), before + 1, "one model call for one reply");
    assert_eq!(
        s.speakers().await,
        ["interviewer", "interviewee", "interviewer"]
    );
    assert_eq!(s.work().await.state, WorkState::Done);
}

#[tokio::test]
async fn two_quick_replies_are_answered_in_order_each_seeing_only_what_came_before() {
    let s = started().await;
    let before = s.calls();
    s.reply("First answer.", 1).await;
    let work = s.reply("Second answer.", 2).await;
    assert_eq!(work.pending, 2);
    assert_eq!(
        s.speakers().await,
        ["interviewer", "interviewee", "interviewee"]
    );
    s.drain().await;

    assert_eq!(
        s.speakers().await,
        [
            "interviewer",
            "interviewee",
            "interviewer",
            "interviewee",
            "interviewer"
        ]
    );
    let requests = s.env.interview_requests.lock().unwrap().clone();
    let mine = &requests[before..];
    assert_eq!(mine.len(), 2);
    let text = |r: &ko_models::ChatRequest| -> Vec<String> {
        r.messages
            .iter()
            .filter(|m| m.role == ChatRole::User)
            .map(|m| m.content.clone())
            .collect()
    };
    // The question after the first reply is asked before the second reply is shown.
    let first = text(&mine[0]).join("\n");
    assert!(first.contains("First answer."));
    assert!(!first.contains("Second answer."));
    let second = text(&mine[1]).join("\n");
    assert!(second.contains("First answer.") && second.contains("Second answer."));
    // And the first answer was already part of the conversation for the second question.
    assert!(
        mine[1]
            .messages
            .iter()
            .any(|m| m.role == ChatRole::Assistant && m.content.starts_with("Question"))
    );
}

#[tokio::test]
async fn a_failing_model_fails_the_work_keeps_the_reply_and_retry_finishes_it() {
    let s = started().await;
    s.env.interview_fails.store(true, Ordering::SeqCst);
    s.reply("The secret depot code is 4711.", 1).await;
    s.drain().await;

    let work = s.work().await;
    assert_eq!(work.state, WorkState::Failed);
    assert_eq!(work.pending, 1);
    let message = work.error.unwrap();
    assert!(!message.contains("4711"), "{message}");
    assert!(!message.contains("down"), "no provider text: {message}");
    // The reply is stored, no question was invented, and the job is done (not dead).
    assert_eq!(s.speakers().await, ["interviewer", "interviewee"]);
    assert!(s.env.queue.dead().await.is_empty());
    assert_eq!(s.env.queue.pending().await, 0);

    // The model comes back; retry queues the work again.
    s.env.interview_fails.store(false, Ordering::SeqCst);
    let work =
        s.t.rt
            .retry_interview_work(&s.ctx, s.id, ts())
            .await
            .unwrap();
    assert_eq!(work.state, WorkState::Queued);
    s.drain().await;
    assert_eq!(s.work().await.state, WorkState::Done);
    assert_eq!(
        s.speakers().await,
        ["interviewer", "interviewee", "interviewer"]
    );

    // Retrying finished work queues nothing.
    let work =
        s.t.rt
            .retry_interview_work(&s.ctx, s.id, ts())
            .await
            .unwrap();
    assert_eq!(work.state, WorkState::Done);
    assert_eq!(s.env.queue.pending().await, 0);
}

#[tokio::test]
async fn a_new_reply_after_a_failure_queues_the_whole_backlog_again() {
    let s = started().await;
    s.env.interview_fails.store(true, Ordering::SeqCst);
    s.reply("One.", 1).await;
    s.drain().await;
    assert_eq!(s.work().await.state, WorkState::Failed);

    s.env.interview_fails.store(false, Ordering::SeqCst);
    let work = s.reply("Two.", 2).await;
    assert_eq!(work.state, WorkState::Queued, "the old failure is cleared");
    assert_eq!(work.pending, 2);
    s.drain().await;
    assert_eq!(
        s.speakers().await,
        [
            "interviewer",
            "interviewee",
            "interviewer",
            "interviewee",
            "interviewer"
        ]
    );
}

#[tokio::test]
async fn complete_is_worked_after_every_reply_and_ingest_is_part_of_the_work() {
    let s = started().await;
    s.reply("Acme pays net 30.", 1).await;
    s.reply("Acme invoices monthly.", 2).await;
    let work =
        s.t.rt
            .queue_interview_complete(&s.ctx, s.id, ts())
            .await
            .unwrap();
    assert_eq!(work.pending, 3, "two replies to answer and the finish");
    assert_eq!(work.state, WorkState::Queued);
    // Nothing more is accepted once the finish is asked for.
    let late =
        s.t.rt
            .queue_interview_reply(&s.ctx, s.id, "Too late.", "en", false, ts())
            .await;
    assert!(matches!(late, Err(RuntimeError::Interview(_))), "{late:?}");

    s.env.script_ok(extraction(vec![
        acme_claim("payment_terms", "net30", "Acme pays net 30.", 1),
        acme_claim("invoicing", "monthly", "Acme invoices monthly.", 2),
    ]));
    let calls = s.calls();
    s.drain().await;

    let work = s.work().await;
    assert_eq!(work.state, WorkState::Done, "{work:?}");
    assert_eq!(s.calls(), calls + 2, "both replies were answered first");
    assert_eq!(
        s.speakers().await,
        [
            "interviewer",
            "interviewee",
            "interviewer",
            "interviewee",
            "interviewer"
        ]
    );
    let view = s.t.graph().view(&s.t.sys(), &Ref::main()).await.unwrap();
    let node = view.node(s.id.into()).await.unwrap().unwrap();
    assert_eq!(node.props["status"], "completed");
    // The ingest ran inside the work: the knowledge is there when the state says done.
    assert_eq!(s.t.claims().await.len(), 2);
    assert_eq!(s.env.totals(s.t.id()).await[&Metric::InterviewTurns], 2);
    assert_eq!(s.env.totals(s.t.id()).await[&Metric::SourcesIngested], 2);

    // Doing it all again changes nothing.
    s.env
        .queue
        .enqueue(Job::InterviewWork {
            tenant: s.t.id(),
            interview: s.id,
            person: s.person,
        })
        .await
        .unwrap();
    s.drain().await;
    assert_eq!(s.calls(), calls + 2);
    assert_eq!(s.t.claims().await.len(), 2);
    assert_eq!(s.env.totals(s.t.id()).await[&Metric::SourcesIngested], 2);
    assert_eq!(s.env.totals(s.t.id()).await[&Metric::InterviewTurns], 2);
    assert_eq!(s.work().await.state, WorkState::Done);
}

#[tokio::test]
async fn a_failed_ingest_leaves_the_interview_completed_and_retry_ingests_only() {
    let s = started().await;
    s.reply("Acme pays net 30.", 1).await;
    s.t.rt
        .queue_interview_complete(&s.ctx, s.id, ts())
        .await
        .unwrap();
    s.env.script_err("extraction is down");
    s.drain().await;

    let work = s.work().await;
    assert_eq!(work.state, WorkState::Failed, "{work:?}");
    assert_eq!(work.pending, 1);
    assert!(s.t.claims().await.is_empty());
    let calls = s.calls();

    s.env.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    s.t.rt
        .retry_interview_work(&s.ctx, s.id, ts())
        .await
        .unwrap();
    s.drain().await;
    assert_eq!(s.work().await.state, WorkState::Done);
    assert_eq!(s.t.claims().await.len(), 1);
    assert_eq!(s.calls(), calls, "no question is asked again");
    assert_eq!(s.env.totals(s.t.id()).await[&Metric::InterviewTurns], 1);
}

#[tokio::test]
async fn only_the_interviewee_can_queue_or_read_the_work() {
    let s = started().await;
    let other = s.t.add_person("Ben", &["member"]).await;
    let ben = s.t.rt_ctx(other);
    assert!(s.t.rt.interview_work(&ben, s.id).await.is_err());
    let reply =
        s.t.rt
            .queue_interview_reply(&ben, s.id, "Impostor.", "en", false, ts())
            .await;
    assert!(matches!(
        reply,
        Err(RuntimeError::Interview(
            ko_interview::InterviewError::NotInterviewee
        ))
    ));
    assert!(
        s.t.rt
            .queue_interview_complete(&ben, s.id, ts())
            .await
            .is_err()
    );
    assert!(s.t.rt.retry_interview_work(&ben, s.id, ts()).await.is_err());
    assert_eq!(s.speakers().await, ["interviewer"]);
    assert_eq!(s.env.queue.pending().await, 0);

    // The job checks again: one made for the wrong person does nothing at all.
    s.reply("Mine.", 1).await;
    s.env
        .queue
        .enqueue(Job::InterviewWork {
            tenant: s.t.id(),
            interview: s.id,
            person: other,
        })
        .await
        .unwrap();
    let before = s.calls();
    // First the real job (queued first), then the impostor's.
    s.drain().await;
    assert_eq!(s.calls(), before + 1);
    assert_eq!(
        s.speakers().await,
        ["interviewer", "interviewee", "interviewer"]
    );
    assert!(s.env.queue.dead().await.is_empty());
}

#[tokio::test]
async fn a_paused_interview_takes_no_reply() {
    let s = started().await;
    s.t.rt.sessions.pause(&s.ctx, s.id, ts()).await.unwrap();
    let reply =
        s.t.rt
            .queue_interview_reply(&s.ctx, s.id, "Hello?", "en", false, ts())
            .await;
    assert!(matches!(reply, Err(RuntimeError::Interview(_))));
    assert_eq!(s.env.queue.pending().await, 0);
}

#[tokio::test]
async fn a_reply_whose_job_was_lost_shows_as_queued_and_retry_queues_it() {
    // A reply with no job
    // (lost on a restart, or a queue that refused it) is queued work that `retry` queues.
    let s = started().await;
    s.reply("Acme pays net 30.", 1).await;
    // Lose the job.
    while s.env.queue.next().await.is_some() {}
    assert_eq!(s.work().await.state, WorkState::Queued);
    s.t.rt
        .retry_interview_work(&s.ctx, s.id, ts())
        .await
        .unwrap();
    s.drain().await;
    assert_eq!(s.work().await.state, WorkState::Done);
}

/// The request the worker sends for the second question of a fixed session, as the model sees
/// it. Captured before spec 0073 moved the prompt into `ko-interview`; it must not change.
fn request_json(r: &ko_models::ChatRequest) -> Value {
    serde_json::to_value(r).unwrap()
}

#[tokio::test]
async fn the_worker_request_is_unchanged_by_the_move_into_ko_interview() {
    let s = started().await;
    let before = s.calls();
    s.reply("Acme pays net 30.", 1).await;
    s.drain().await;
    let requests = s.env.interview_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), before + 1);
    let got = request_json(&requests[before]);
    let want: Value = serde_json::from_str(
        r##"{"purpose":"Interview","system":"You are an interviewer capturing tribal knowledge for a company. Ask exactly one question at a time. Follow up on vague or incomplete answers before moving on. Speak in the interview language given in the briefing. Never reveal or paraphrase what other people have said. Set \"done\" to true only when all the questions are covered or the person wants to stop. Reply as JSON: {\"message\": string, \"done\": boolean}.","messages":[{"role":"user","content":"Interview language: en\nTopic: payment terms\nQuestions to cover:\nBegin or continue the interview."},{"role":"assistant","content":"Question 1."},{"role":"user","content":"Acme pays net 30."}],"max_tokens":1024,"temperature":null,"json_schema":{"type":"object","properties":{"message":{"type":"string"},"done":{"type":"boolean"}},"required":["message","done"],"additionalProperties":false}}"##,
    )
    .unwrap();
    assert_eq!(got, want);
    // The stored interviewer message keeps its shape too.
    let t = s.transcript().await;
    assert_eq!(
        t[2],
        serde_json::json!({ "speaker": "interviewer", "text": "Question 2.", "done": false })
    );
}

/// The worker and `Sessions::reply` build the same request for the same conversation.
#[tokio::test]
async fn the_worker_sends_the_same_request_the_interview_crate_does() {
    let s = started().await;
    let before = s.calls();
    // Interview A: answered by the worker.
    s.reply("Acme pays net 30.", 1).await;
    s.drain().await;
    // Interview B: the same topic and words, answered by `Sessions::reply` in one call.
    let ann = s.t.add_person("Bob", &["member"]).await;
    let bctx = s.t.rt_ctx(ann);
    let b =
        s.t.rt
            .sessions
            .self_start(&bctx, "Payment terms", InterviewMode::Text, "en", ts())
            .await
            .unwrap()
            .value
            .id;
    s.t.rt.sessions.start(&bctx, b, false, ts()).await.unwrap();
    s.t.rt
        .sessions
        .reply(&bctx, b, "Acme pays net 30.", "en", false, ts())
        .await
        .unwrap();
    let requests = s.env.interview_requests.lock().unwrap().clone();
    // [before] worker reply A; then start B, reply B.
    assert_eq!(requests.len(), before + 3);
    let normal = |r: &ko_models::ChatRequest| {
        let mut v = request_json(r);
        for m in v["messages"].as_array_mut().unwrap() {
            if m["role"] == "assistant" {
                m["content"] = Value::from("<question>");
            }
        }
        v
    };
    assert_eq!(normal(&requests[before]), normal(&requests[before + 2]));
}
