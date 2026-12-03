#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_answer::{CollectSteps, Outcome, Step};
use ko_belief::Reliability;
use ko_control::Metric;
use ko_kernel::*;
use ko_models::Purpose;
use ko_policy::PolicyError;
use ko_store::Ref;
use ko_worker::{Job, JobQueue, RuntimeError, Worker};
use serde_json::json;

/// Ingests one claim per source through the worker and returns the claim id.
async fn ingest_claim(e: &Env, t: &T, author: PersonId, object: &str, statement: &str) -> ClaimId {
    let worker = Worker::new(e.rt.clone());
    let before: Vec<ClaimId> = t.claims().await.iter().map(|c| c.value.id).collect();
    let src = t.source(statement, Some(author)).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        object,
        statement,
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    worker.run_until_idle(ts()).await;
    t.claims()
        .await
        .into_iter()
        .map(|c| c.value.id)
        .find(|id| !before.contains(id))
        .unwrap()
}

#[tokio::test]
async fn resolve_conflict_learns_and_settles() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    let bob = t.add_person("Bob", &["member"]).await;
    let cleo = t.add_person("Cleo", &["member"]).await;

    let net30 = ingest_claim(&e, &t, bob, "net30", "Acme pays net 30.").await;
    let net60 = ingest_claim(&e, &t, cleo, "net60", "Acme pays net 60.").await;
    let conflicts = t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 1);
    let conflict = conflicts[0].value.id;
    assert_eq!(conflicts[0].value.status, ConflictStatus::Open);
    assert_eq!(e.queue.pending().await, 0);

    // A member who is not the owner cannot resolve; nothing is queued or learned.
    let denied =
        t.rt.resolve_conflict(
            &t.rt.ctx(Actor::Person(bob)),
            conflict,
            Some(net30),
            "mine",
            ts(),
        )
        .await;
    assert!(matches!(denied, Err(RuntimeError::Conflict(_))));
    assert_eq!(e.queue.pending().await, 0);

    let belief_of = |claims: &[Record<Claim>], id: ClaimId| {
        claims
            .iter()
            .find(|c| c.value.id == id)
            .unwrap()
            .value
            .belief
            .value()
    };
    let before = t.claims().await;
    let commit =
        t.rt.resolve_conflict(
            &t.admin_ctx(),
            conflict,
            Some(net30),
            "contract says 30",
            ts(),
        )
        .await
        .unwrap();

    // Resolved on main, by the caller.
    let resolved = t.all::<Conflict>().await;
    assert_eq!(resolved[0].value.status, ConflictStatus::Resolved);
    assert_eq!(
        resolved[0].value.resolution.as_ref().unwrap().winner,
        Some(net30)
    );
    assert_eq!(commit.meta.actor, Actor::Person(t.admin));

    // Reliability was learned for the winner and the loser.
    let at = Ref::main();
    let won =
        t.rt.beliefs
            .reliability(&t.sys(), &at, bob, "Company")
            .await
            .unwrap();
    let lost =
        t.rt.beliefs
            .reliability(&t.sys(), &at, cleo, "Company")
            .await
            .unwrap();
    assert!(won.mean() > Reliability::UNKNOWN.mean());
    assert!(lost.mean() < Reliability::UNKNOWN.mean());

    // And a settle job for the resolution commit is queued; running it updates beliefs.
    assert_eq!(e.queue.pending().await, 1);
    let queued = e.queue.next().await.unwrap();
    assert_eq!(
        queued.job,
        Job::Settle {
            tenant: t.id(),
            commit: commit.id.clone()
        }
    );
    e.queue.failed(queued.id, "put back".into()).await;
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert_eq!(e.queue.pending().await, 0);
    assert!(e.queue.dead().await.is_empty());

    let after = t.claims().await;
    assert!(belief_of(&after, net30) > belief_of(&before, net30));
    assert!(belief_of(&after, net30) > belief_of(&after, net60));

    // Learning again changes nothing (idempotent), a second settle is harmless.
    e.queue
        .enqueue(Job::Settle {
            tenant: t.id(),
            commit: commit.id,
        })
        .await
        .unwrap();
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    let again = t.claims().await;
    assert_eq!(belief_of(&again, net30), belief_of(&after, net30));
}

#[tokio::test]
async fn ask_meters_questions_and_tokens() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let empty = e.tenant("empty-co").await;
    ingest_claim(&e, &t, t.admin, "net30", "Acme pays net 30.").await;

    let tokens = |m: &std::collections::BTreeMap<Metric, u64>| {
        (
            m.get(&Metric::InputTokens).copied().unwrap_or(0),
            m.get(&Metric::OutputTokens).copied().unwrap_or(0),
        )
    };
    let calls = || e.chat.requests().len() as u64;

    let before_totals = e.totals(t.id()).await;
    let before_calls = calls();
    let sink = CollectSteps::new();
    let outcome =
        t.rt.ask(&t.admin_ctx(), "How does Acme pay?", &sink, ts())
            .await
            .unwrap();
    let Outcome::Answered(answered) = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(answered.citations.len(), 1);
    assert_eq!(sink.steps().last(), Some(&Step::Answer(answered.clone())));

    let totals = e.totals(t.id()).await;
    assert_eq!(totals[&Metric::Questions], 1);
    let n = calls() - before_calls;
    assert!(n >= 2, "router and answer calls expected, got {n}");
    let (i0, o0) = tokens(&before_totals);
    let (i1, o1) = tokens(&totals);
    assert_eq!(i1 - i0, n * INPUT);
    assert_eq!(o1 - o0, n * OUTPUT);

    // An unanswered question is still a question; it only costs the router call.
    let before_calls = calls();
    let outcome = empty
        .rt
        .ask(
            &empty.admin_ctx(),
            "How does Acme pay?",
            &CollectSteps::new(),
            ts(),
        )
        .await
        .unwrap();
    assert!(matches!(outcome, Outcome::Unanswered { .. }), "{outcome:?}");
    let totals = e.totals(empty.id()).await;
    assert_eq!(totals[&Metric::Questions], 1);
    let (i, _) = tokens(&totals);
    assert_eq!(i, (calls() - before_calls) * INPUT);
    assert!(
        e.chat
            .requests()
            .iter()
            .rev()
            .take((calls() - before_calls) as usize)
            .all(|r| r.purpose != Purpose::Answer)
    );

    // Questions are metered per tenant: the first tenant is unchanged.
    assert_eq!(e.totals(t.id()).await[&Metric::Questions], 1);

    // An invalid question is an error and is not metered.
    let err =
        t.rt.ask(&t.admin_ctx(), "  ", &CollectSteps::new(), ts())
            .await;
    assert!(matches!(err, Err(RuntimeError::Answer(_))));
    assert_eq!(e.totals(t.id()).await[&Metric::Questions], 1);
}

#[tokio::test]
async fn propose_ontology_admin_only() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let member = t.add_person("Bob", &["member"]).await;
    *e.ontology_reply.lock().unwrap() = Some(json!({
        "types": [
            {"name": "Deal", "description": "A sale", "serves_goals": [],
             "props": [{"name": "stage", "kind": "text", "required": true, "description": ""}]}
        ],
        "relations": [],
        "rationale": "because"
    }));

    // A goal on main must reach the model.
    let goal = Goal {
        id: GoalId::new(),
        kind: GoalKind::Goal,
        title: "Grow EMEA sales".to_owned(),
        description: String::new(),
        parent: None,
    };
    let mut tx = t.graph().tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.put(Record::new(goal)).unwrap();
    tx.commit_at(Cause::Human, "goal", Vec::new(), ts())
        .await
        .unwrap();

    let denied =
        t.rt.propose_ontology(&t.rt.ctx(Actor::Person(member)), "we sell", "v1", ts())
            .await;
    assert!(matches!(
        denied,
        Err(RuntimeError::Policy(PolicyError::Denied(_)))
    ));
    assert!(
        e.chat
            .requests()
            .iter()
            .all(|r| r.purpose != Purpose::Ontology),
        "the model must not be called for a denied caller"
    );
    let branches = t.store().branches(&t.sys()).await.unwrap();
    assert_eq!(branches.len(), 1);

    let p =
        t.rt.propose_ontology(&t.admin_ctx(), "we sell in EMEA", "v1", ts())
            .await
            .unwrap();
    assert_eq!(p.branch.as_str(), "ontology/v1");
    assert!(p.ontology.type_def("Deal").is_some());
    let reqs = e.chat.requests();
    let ont: Vec<_> = reqs
        .iter()
        .filter(|r| r.purpose == Purpose::Ontology)
        .collect();
    assert_eq!(ont.len(), 1);
    let prompt = &ont[0].messages[0].content;
    assert!(prompt.contains("Grow EMEA sales"), "{prompt}");
    assert!(prompt.contains("we sell in EMEA"));
    assert_eq!(t.store().branches(&t.sys()).await.unwrap().len(), 2);
}

async fn ask(t: &T) -> Outcome {
    t.rt.ask(
        &t.admin_ctx(),
        "How does Acme pay?",
        &CollectSteps::new(),
        ts(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn two_tenants_do_not_mix() {
    let e = env();
    let a = e.tenant("alpha-co").await;
    let b = e.tenant("beta-co").await;
    ingest_claim(&e, &a, a.admin, "net30", "Acme pays net 30.").await;
    ingest_claim(&e, &b, b.admin, "net90", "Acme pays net 90.").await;

    assert_eq!(a.claims().await.len(), 1);
    assert_eq!(b.claims().await.len(), 1);

    let (Outcome::Answered(ans_a), Outcome::Answered(ans_b)) = (ask(&a).await, ask(&b).await)
    else {
        panic!("both questions should be answered");
    };
    let statements = |a: &ko_answer::Answered| {
        a.citations
            .iter()
            .map(|c| c.statement.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(statements(&ans_a), vec!["Acme pays net 30.".to_owned()]);
    assert_eq!(statements(&ans_b), vec!["Acme pays net 90.".to_owned()]);

    // Usage is attributed per tenant.
    assert_eq!(e.totals(a.id()).await[&Metric::Questions], 1);
    assert_eq!(e.totals(b.id()).await[&Metric::Questions], 1);
    assert_eq!(e.totals(a.id()).await[&Metric::SourcesIngested], 1);

    // One tenant's ctx cannot read the other's graph through its own engines.
    let foreign = a.rt.ctx(Actor::Person(b.admin));
    assert!(a.graph().view(&foreign, &Ref::main()).await.is_err());
}
