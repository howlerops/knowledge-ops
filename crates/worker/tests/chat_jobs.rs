#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_answer::{CollectSteps, Outcome};
use ko_control::Metric;
use ko_kernel::*;
use ko_models::Purpose;
use ko_store::Ref;
use ko_worker::{Job, JobQueue, Worker};
use serde_json::{Value, json};

fn router(terms: &[&str]) -> Value {
    json!({
        "ack": "Looking.", "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": [],
        "standalone_question": "", "intent": "question", "noted": null
    })
}

fn two_entities(acme: &str, beta: &str) -> Value {
    json!({
        "entities": [
            { "ref": "acme", "type": "Company", "name": "Acme", "props": {} },
            { "ref": "beta", "type": "Company", "name": "Beta", "props": {} }
        ],
        "claims": [
            { "subject": "acme", "predicate": "payment_terms", "object_ref": null,
              "object_value": "net30", "statement": acme, "kind": "fact", "source": 1 },
            { "subject": "beta", "predicate": "payment_terms", "object_ref": null,
              "object_value": "net10", "statement": beta, "kind": "fact", "source": 1 }
        ],
        "questions": []
    })
}

async fn ingest(e: &Env, t: &T, extraction: Value) {
    let src = t.source("Acme and Beta payment terms", None).await;
    e.script_ok(extraction);
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
}

#[tokio::test]
async fn chat_ask_meters_and_queues_remember() {
    let e = env();
    let t = e.tenant("acme-co").await;
    ingest(
        &e,
        &t,
        two_entities("Acme pays net 30.", "Beta pays net 10."),
    )
    .await;
    *e.router_reply.lock().unwrap() = router(&["acme"]);
    let ctx = t.admin_ctx();
    let thread = t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();

    let sink = CollectSteps::new();
    let asked =
        t.rt.chat_ask(
            &ctx,
            thread.id,
            "How does Acme pay?",
            &sink,
            &ko_chat::Stop::new(),
            ts(),
        )
        .await
        .unwrap();
    assert!(matches!(asked.turn.outcome, Outcome::Answered(_)));
    assert_eq!(e.totals(t.id()).await[&Metric::Questions], 1);
    let job = e.queue.next().await.unwrap();
    assert_eq!(
        job.job,
        Job::Remember {
            tenant: t.id(),
            turn: asked.turn.id
        }
    );
    e.queue.done(job.id).await;

    // The job runs; with the thread gone before it ran, it is skipped, not retried.
    e.queue
        .enqueue(Job::Remember {
            tenant: t.id(),
            turn: asked.turn.id,
        })
        .await
        .unwrap();
    t.rt.chat
        .delete_thread(&ctx, thread.id, ts())
        .await
        .unwrap();
    let before = e.chat.requests().len();
    let worker = Worker::new(e.rt.clone());
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(e.chat.requests().len(), before);
}

#[tokio::test]
async fn remember_job_stores_memory_via_the_model() {
    let e = env();
    let t = e.tenant("acme-co").await;
    *e.router_reply.lock().unwrap() = json!({
        "ack": "Noted.", "plan": "answer", "clarifying_question": null,
        "search_terms": [], "types": [],
        "standalone_question": "", "intent": "preference", "noted": "keep answers short"
    });
    let ctx = t.admin_ctx();
    let thread = t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();
    t.rt.chat_ask(
        &ctx,
        thread.id,
        "keep answers short",
        &sink,
        &ko_chat::Stop::new(),
        ts(),
    )
    .await
    .unwrap();
    // The default Memory reply adds nothing: the job completes cleanly.
    let worker = Worker::new(e.rt.clone());
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert!(e.queue.dead().await.is_empty());
    assert!(
        e.chat
            .requests()
            .iter()
            .any(|r| r.purpose == Purpose::Memory)
    );
}

#[tokio::test]
async fn save_capture_queues_ingest_and_correct_queues_detect() {
    let e = env();
    let t = e.tenant("acme-co").await;
    ingest(
        &e,
        &t,
        two_entities("Acme pays net 30.", "Beta pays net 10."),
    )
    .await;
    let ctx = t.admin_ctx();
    let thread = t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();

    // A stated fact is offered, then saved: Ingest for the source, caused by a human.
    *e.router_reply.lock().unwrap() = json!({
        "ack": "Noted.", "plan": "answer", "clarifying_question": null,
        "search_terms": [], "types": [],
        "standalone_question": "", "intent": "statement", "noted": "Gamma pays net 45."
    });
    let asked =
        t.rt.chat_ask(
            &ctx,
            thread.id,
            "Gamma pays net 45.",
            &sink,
            &ko_chat::Stop::new(),
            ts(),
        )
        .await
        .unwrap();
    let proposal = asked.capture.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let claims_before = t.claims().await.len();
    let saved =
        t.rt.save_capture(&ctx, proposal.id, false, ts())
            .await
            .unwrap();
    let job = e.queue.next().await.unwrap();
    assert_eq!(
        job.job,
        Job::Ingest {
            tenant: t.id(),
            sources: vec![saved.source],
            cause: Cause::Human
        }
    );
    e.queue.done(job.id).await;

    // A correction of a cited claim queues Detect, which opens a conflict.
    *e.router_reply.lock().unwrap() = router(&["acme"]);
    let asked =
        t.rt.chat_ask(
            &ctx,
            thread.id,
            "How does Acme pay?",
            &sink,
            &ko_chat::Stop::new(),
            ts(),
        )
        .await
        .unwrap();
    let Outcome::Answered(answer) = &asked.turn.outcome else {
        panic!("{:?}", asked.turn.outcome)
    };
    let disputed = answer.citations[0].claim;
    assert!(t.all::<Conflict>().await.is_empty());
    let fixed =
        t.rt.correct(
            &ctx,
            asked.turn.id,
            disputed,
            "Acme pays net 60.",
            false,
            ts(),
        )
        .await
        .unwrap();
    let new_claim = fixed.claim.unwrap();
    // Remember jobs from the asks are ahead of it; find the Detect job.
    let mut detect = None;
    let mut others = Vec::new();
    while let Some(j) = e.queue.next().await {
        match j.job {
            Job::Detect { tenant, claims } => detect = Some((tenant, claims)),
            other => others.push(other),
        }
        e.queue.done(j.id).await;
    }
    assert_eq!(detect, Some((t.id(), vec![new_claim])));
    assert!(others.iter().all(|j| matches!(j, Job::Remember { .. })));

    e.queue
        .enqueue(Job::Detect {
            tenant: t.id(),
            claims: vec![new_claim],
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let conflicts = t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts[0].value.claims.contains(&new_claim));
    assert!(conflicts[0].value.claims.contains(&disputed));
    assert!(t.claims().await.len() > claims_before);
}

/// Drifts every Node pack (its citations no longer match) so a rebuild is not a no-op.
async fn drift_node_packs(t: &T) {
    let mut tx = t.graph().tx(&t.sys(), &BranchName::main()).await.unwrap();
    for mut p in t.all::<Pack>().await {
        if matches!(p.value.target, PackTarget::Node(_)) {
            p.value.citations.clear();
            tx.put(p).unwrap();
        }
    }
    tx.commit_at(Cause::Human, "drift", Vec::new(), ts())
        .await
        .unwrap();
}

fn summary_subjects(e: &Env) -> Vec<&'static str> {
    e.chat
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Summary)
        .filter_map(|r| {
            let p = serde_json::to_string(r).unwrap();
            if p.contains("Beta pays") {
                Some("beta")
            } else if p.contains("Acme pays") {
                Some("acme")
            } else {
                None
            }
        })
        .collect()
}

/// A question in a thread of its own (no focus carried over from earlier ones).
async fn ask_about(e: &Env, t: &T, term: &str, q: &str) {
    *e.router_reply.lock().unwrap() = router(&[term]);
    *e.cite.lock().unwrap() = format!("{} pays", term[..1].to_uppercase() + &term[1..]);
    let ctx = t.admin_ctx();
    let thread = t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();
    let asked =
        t.rt.chat_ask(&ctx, thread.id, q, &sink, &ko_chat::Stop::new(), ts())
            .await;
    assert!(matches!(asked.unwrap().turn.outcome, Outcome::Answered(_)));
}

#[tokio::test]
async fn settle_builds_packs_of_popular_subjects_first() {
    let e = env();
    let t = e.tenant("acme-co").await;
    ingest(
        &e,
        &t,
        two_entities("Acme pays net 30.", "Beta pays net 10."),
    )
    .await;
    // Beta is asked about twice as often as Acme.
    ask_about(&e, &t, "beta", "How does Beta pay?").await;
    ask_about(&e, &t, "beta", "And Beta again?").await;
    ask_about(&e, &t, "acme", "How does Acme pay?").await;
    let popular =
        t.rt.chat
            .popular_subjects(&t.sys(), 10)
            .await
            .unwrap()
            .into_iter()
            .map(|(_, n)| n)
            .collect::<Vec<_>>();
    assert_eq!(popular, vec![2, 1]);

    // The commit that created the claims, settled again: both Node packs are stale and
    // rebuilt, most asked first.
    drift_node_packs(&t).await;
    let store = t.store();
    let log = store.log(&t.sys(), &Ref::main(), 50).await.unwrap();
    let extraction_commit = log
        .iter()
        .rev()
        .find(|c| {
            c.meta.cause == Cause::Human
                && c.meta.message != "drift"
                && !c.changed_nodes.is_empty()
                && c.changed_nodes.len() > 3
        })
        .unwrap()
        .clone();
    let mark = summary_subjects(&e).len();
    e.queue
        .enqueue(Job::Settle {
            tenant: t.id(),
            commit: extraction_commit.id.clone(),
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let order = summary_subjects(&e)[mark..].to_vec();
    assert!(order.len() >= 2, "{order:?}");
    let first_beta = order.iter().position(|s| *s == "beta").unwrap();
    let first_acme = order.iter().position(|s| *s == "acme").unwrap();
    assert!(first_beta < first_acme, "{order:?}");
}

#[tokio::test]
async fn tick_rebuilds_stale_packs_of_popular_subjects_only() {
    let e = env();
    let t = e.tenant("acme-co").await;
    ingest(
        &e,
        &t,
        two_entities("Acme pays net 30.", "Beta pays net 10."),
    )
    .await;
    // Only Acme has been asked about.
    ask_about(&e, &t, "acme", "How does Acme pay?").await;
    drift_node_packs(&t).await;

    let day = chrono::Duration::hours(24);
    // Under 24 hours old: left alone.
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    let later = ts() + day - chrono::Duration::minutes(1);
    Worker::new(e.rt.clone()).run_until_idle(later).await;
    assert!(
        t.all::<Pack>()
            .await
            .iter()
            .all(|p| p.value.built_at <= ts())
    );

    // Over 24 hours old: the popular subject's pack is rebuilt, the unpopular one is not.
    let now = ts() + day + chrono::Duration::minutes(1);
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(now).await;
    let rebuilt: Vec<_> = t
        .all::<Pack>()
        .await
        .into_iter()
        .filter(|p| matches!(p.value.target, PackTarget::Node(_)) && p.value.built_at == now)
        .collect();
    assert!(!rebuilt.is_empty());
    let all_nodes = t
        .all::<Pack>()
        .await
        .into_iter()
        .filter(|p| matches!(p.value.target, PackTarget::Node(_)))
        .count();
    assert!(
        rebuilt.len() < all_nodes,
        "the unpopular subject was left alone"
    );
    assert!(
        rebuilt
            .iter()
            .all(|p| p.value.target == rebuilt[0].value.target),
        "only the asked-about subject"
    );
    assert!(rebuilt.iter().all(|p| p.value.citations.len() == 1));
}
