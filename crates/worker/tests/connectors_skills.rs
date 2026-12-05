#![allow(clippy::unwrap_used)]
//! Connectors and skills wired into the worker (spec 0026).

mod common;

use common::*;
use ko_control::Metric;
use ko_kernel::*;
use ko_skills::{ActionOutcome, SkillError, SkillIssue, TriggerEvent, brief};
use ko_store::Ref;
use ko_worker::{Job, JobQueue, Worker};
use serde_json::json;

fn connectors(c: &std::sync::Arc<PagedConnector>) -> Setup {
    Setup {
        connectors: vec![c.clone()],
        ..Setup::default()
    }
}

fn claim_skill(roles: Vec<RoleId>, actions: &[&str]) -> Skill {
    Skill {
        id: SkillId::new(),
        name: "New claims".to_owned(),
        instructions: "Tell me about new claims.".to_owned(),
        tools: vec!["recent_changes".to_owned()],
        triggers: vec![Trigger::GraphEvent {
            event: "claim.added".to_owned(),
        }],
        delivery: vec![Delivery::App],
        actions: actions.iter().map(|a| (*a).to_owned()).collect(),
        audience_roles: roles,
        enabled: true,
    }
}

async fn drain(e: &Env) -> Vec<Job> {
    let mut jobs = Vec::new();
    while let Some(j) = e.queue.next().await {
        e.queue.done(j.id).await;
        jobs.push(j.job);
    }
    jobs
}

#[tokio::test]
async fn sync_job_ingests_new_sources_and_requeues_until_done() {
    // 12 pages: one run reads 10, so a second Sync job must finish the backfill.
    let c = PagedConnector::new(chain(12));
    let e = env_with(connectors(&c));
    for _ in 0..4 {
        e.script_ok(empty_extraction());
    }
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());

    e.queue
        .enqueue(Job::Sync {
            tenant: t.id(),
            connector: "scripted".to_owned(),
        })
        .await
        .unwrap();
    assert!(worker.run_once(ts()).await);
    // First run: not done, so a follow-up Sync is queued after the Ingest.
    let jobs = drain(&e).await;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    match &jobs[0] {
        Job::Ingest { sources, cause, .. } => {
            assert_eq!(sources.len(), 10);
            assert_eq!(
                *cause,
                Cause::Connector {
                    name: "scripted".to_owned()
                }
            );
        }
        other => panic!("expected Ingest, got {other:?}"),
    }
    assert!(matches!(&jobs[1], Job::Sync { connector, .. } if connector == "scripted"));
    assert_eq!(c.pull_count(), 10);
    for job in jobs {
        e.queue.enqueue(job).await.unwrap();
    }

    worker.run_until_idle(ts()).await;
    assert_eq!(c.pull_count(), 12);
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(t.all::<Source>().await.len(), 12);
    assert_eq!(e.totals(t.id()).await[&Metric::SourcesIngested], 12);
    // The sync commits carry the connector cause.
    let log = t.store().log(&t.sys(), &Ref::main(), 1000).await.unwrap();
    assert!(log.iter().any(|c| c.meta.cause
        == Cause::Connector {
            name: "scripted".to_owned()
        }));
}

#[tokio::test]
async fn sync_unknown_connector_fails_job() {
    let e = env();
    let t = e.tenant("acme-co").await;
    e.queue
        .enqueue(Job::Sync {
            tenant: t.id(),
            connector: "nope".to_owned(),
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1);
    assert!(
        dead[0].1.contains("unknown connector: nope"),
        "{}",
        dead[0].1
    );
}

#[tokio::test]
async fn sync_error_retries_then_dead_letters() {
    // Page 0 commits, then every pull fails.
    let c = PagedConnector::failing_from(chain(3), 1);
    let e = env_with(connectors(&c));
    e.script_ok(empty_extraction());
    e.script_ok(empty_extraction());
    let t = e.tenant("acme-co").await;
    e.queue
        .enqueue(Job::Sync {
            tenant: t.id(),
            connector: "scripted".to_owned(),
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;

    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert!(matches!(dead[0].0.job, Job::Sync { .. }));
    assert_eq!(dead[0].0.attempts, 3);
    // One good pull, then one failing pull per attempt.
    assert_eq!(c.pull_count(), 1 + 3);
    // The committed page stays, and its source was still handed to ingest.
    assert_eq!(t.all::<Document>().await.len(), 1);
    assert_eq!(t.all::<Source>().await.len(), 1);
    assert_eq!(e.totals(t.id()).await[&Metric::SourcesIngested], 1);
}

#[tokio::test]
async fn tick_enqueues_due_skills_and_syncs() {
    let c = PagedConnector::new(chain(1));
    let e = env_with(connectors(&c));
    let t = e.tenant("acme-co").await;
    let ann = t.add_person("Ann", &["member"]).await;
    let member = t.role("member").await;
    let digest = brief("Morning", "0 9 * * *", vec![member]);
    t.rt.skills
        .save(&t.admin_ctx(), digest.clone(), ts())
        .await
        .unwrap();

    // 09:00:30 UTC on the day after ts(): the 09:00 firing is due, once.
    let now = chrono::DateTime::parse_from_rfc3339("2023-11-15T09:00:30Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    assert!(Worker::new(e.rt.clone()).run_once(now).await);
    let jobs = drain(&e).await;
    assert_eq!(
        jobs,
        vec![
            Job::RunSkill {
                tenant: t.id(),
                skill: digest.id,
                audience: ann,
                trigger: TriggerEvent::Schedule { fired_at: now },
            },
            Job::Sync {
                tenant: t.id(),
                connector: "scripted".to_owned()
            },
        ]
    );

    // Running them delivers the brief; a second tick at the same time finds nothing due.
    e.queue.enqueue(jobs[0].clone()).await.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(now).await;
    assert_eq!(t.inbox(ann).await.len(), 1);
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    Worker::new(e.rt.clone()).run_once(now).await;
    let jobs = drain(&e).await;
    assert!(
        jobs.iter().all(|j| matches!(j, Job::Sync { .. })),
        "{jobs:?}"
    );
}

#[tokio::test]
async fn graph_event_triggers_skill_after_ingest() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let ann = t.add_person("Ann", &["member"]).await;
    let member = t.role("member").await;
    let skill = claim_skill(vec![member], &[]);
    t.rt.skills
        .save(&t.admin_ctx(), skill.clone(), ts())
        .await
        .unwrap();

    let source = t.source("Acme pays net 30", Some(t.admin)).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![source],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let worker = Worker::new(e.rt.clone());
    assert!(worker.run_once(ts()).await);
    let jobs = drain(&e).await;
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    match &jobs[0] {
        Job::RunSkill {
            skill: s,
            audience,
            trigger: TriggerEvent::GraphEvent { event, .. },
            ..
        } => {
            assert_eq!(
                (*s, *audience, event.as_str()),
                (skill.id, ann, "claim.added")
            );
        }
        other => panic!("{other:?}"),
    }
    // And it runs: the person's inbox gets the output.
    e.queue.enqueue(jobs[0].clone()).await.unwrap();
    worker.run_until_idle(ts()).await;
    let inbox = t.inbox(ann).await;
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].output, "Digest");
}

#[tokio::test]
async fn skill_commits_do_not_trigger_skills() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let ann = t.add_person("Ann", &["member"]).await;
    let member = t.role("member").await;
    t.rt.skills
        .save(&t.admin_ctx(), claim_skill(vec![member], &[]), ts())
        .await
        .unwrap();
    let source = t.source("Acme pays net 30", Some(t.admin)).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![source],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    // Ingest, then exactly one triggered run; the run's own commit queues nothing more.
    let n = Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert_eq!(n, 2);
    assert_eq!(t.inbox(ann).await.len(), 1);
    let log = t.store().log(&t.sys(), &Ref::main(), 1000).await.unwrap();
    assert!(matches!(log[0].meta.cause, Cause::Skill(_)), "{:?}", log[0]);
    assert!(e.queue.dead().await.is_empty());
    // Feeding the skill commit to the matcher directly yields nothing either.
    let matched = t.rt.skills.triggered_by(&t.sys(), &log[0]).await.unwrap();
    assert!(matched.is_empty());
}

#[tokio::test]
async fn run_skill_job_not_in_audience_completes_without_retry() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let _ann = t.add_person("Ann", &["member"]).await;
    let outsider = t.add_person("Olga", &["lead"]).await;
    let member = t.role("member").await;
    let skill = claim_skill(vec![member], &[]);
    t.rt.skills
        .save(&t.admin_ctx(), skill.clone(), ts())
        .await
        .unwrap();
    let mut disabled = claim_skill(vec![member], &[]);
    disabled.enabled = false;
    t.rt.skills
        .save(&t.admin_ctx(), disabled.clone(), ts())
        .await
        .unwrap();

    for (skill, audience) in [(skill.id, outsider), (disabled.id, _ann)] {
        e.queue
            .enqueue(Job::RunSkill {
                tenant: t.id(),
                skill,
                audience,
                trigger: TriggerEvent::OnDemand,
            })
            .await
            .unwrap();
    }
    let n = Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert_eq!(n, 2, "each job ran exactly once");
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert!(t.inbox(outsider).await.is_empty());
}

#[tokio::test]
async fn regulated_tenant_runs_no_unlisted_actions() {
    let rec = Recorder::new();
    let setup = |regulated: &[&'static str]| Setup {
        actions: ko_skills::ActionRegistry::new().with(rec.clone()),
        allowed: vec!["notify"],
        regulated_actions: regulated.to_vec(),
        ..Setup::default()
    };
    let e = env_with(setup(&[]));
    *e.skill_reply.lock().unwrap() =
        json!({ "output": "Sent.", "actions": [{ "name": "notify", "args": { "x": 1 } }] });
    let t = e.tenant_with("regco", true).await;
    let ann = t.add_person("Ann", &["member"]).await;
    let member = t.role("member").await;
    let skill = claim_skill(vec![member], &["notify"]);

    // Allowed but not listed for regulated tenants: the definition is refused.
    let err = t.rt.skills.save(&t.admin_ctx(), skill.clone(), ts()).await;
    match err {
        Err(SkillError::Invalid(issues)) => {
            assert_eq!(
                issues,
                vec![SkillIssue::ActionNotAllowed("notify".to_owned())]
            );
        }
        other => panic!("{:?}", other.map(|_| ())),
    }

    // A runtime that lists it can save the skill; a later runtime without the listing
    // refuses the action when the skill runs.
    let listed = e.runtime(setup(&["notify"]));
    let rt = listed.tenant(t.id()).await.unwrap();
    rt.skills
        .save(&rt.ctx(Actor::Person(t.admin)), skill.clone(), ts())
        .await
        .unwrap();
    let run = rt
        .skills
        .run(
            &rt.system_ctx(),
            skill.id,
            ann,
            TriggerEvent::OnDemand,
            ts(),
        )
        .await
        .unwrap();
    assert!(matches!(run.actions[0].outcome, ActionOutcome::Executed(_)));
    assert_eq!(rec.calls.lock().unwrap().len(), 1);

    e.queue
        .enqueue(Job::RunSkill {
            tenant: t.id(),
            skill: skill.id,
            audience: ann,
            trigger: TriggerEvent::OnDemand,
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert_eq!(
        rec.calls.lock().unwrap().len(),
        1,
        "the unlisted action ran"
    );
    let inbox = t.inbox(ann).await;
    assert!(
        inbox
            .iter()
            .any(|r| matches!(r.actions[0].outcome, ActionOutcome::Refused(_))),
        "{inbox:?}"
    );
}
