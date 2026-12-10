#![allow(clippy::unwrap_used)]
//! Spec 0172: an ingest job that does not redo its work when a save lands.
//!
//! A job plans against a head, calls the model and commits pinned to that head. The store here
//! runs another writer just before a chosen commit, so the commit finds the head moved (the
//! racers of spec 0170). A writer that only adds what the job does not read (the API's save of a
//! capture: a new Source and a proposal marked saved) costs the job a second commit and nothing
//! else; any other writer makes the job plan again from the new head.

#[path = "common/racing.rs"]
mod racing;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_graph::{Graph, GraphError};
use ko_interview::{IngestError, IngestReport, Pipeline};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, ModelError, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Ref, Store, StoreError, get_record, records_of};
use racing::{Racer, Racing};
use serde_json::{Value, json};

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn main_branch() -> BranchName {
    BranchName::main()
}

/// The judge agrees with the structural rule: a candidate marked "same subject and attribute,
/// different value" contradicts, everything else is left alone.
fn conflict_verdicts(req: &ko_models::ChatRequest) -> Value {
    let results: Vec<Value> = req
        .messages
        .iter()
        .flat_map(|m| m.content.lines())
        .filter(|l| l.contains(ko_conflict::STRUCTURAL_HINT))
        .filter_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
        .map(|i| json!({ "index": i, "relation": "contradicts", "explanation": "scripted" }))
        .collect();
    json!({ "results": results })
}

fn json_reply(v: Value) -> ChatResponse {
    ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    }
}

struct World {
    graph: Graph,
    racing: Arc<Racing>,
    tenant: TenantId,
    tenant_scope: ScopeId,
    bob: PersonId,
    cleo: PersonId,
    model: Arc<MockChat>,
    script: Arc<Mutex<VecDeque<Value>>>,
}

impl World {
    fn sys(&self) -> TenantCtx {
        TenantCtx::new(self.tenant, Region::new("us-east"), Actor::System)
    }

    fn store(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.sys()).unwrap()
    }

    fn script(&self, reply: Value) {
        self.script.lock().unwrap().push_back(reply);
    }

    fn pipeline(&self) -> Pipeline {
        Pipeline::new(self.graph.clone(), self.model.clone()).without_pack_refresh()
    }

    fn calls(&self, purpose: Purpose) -> usize {
        self.model
            .requests()
            .iter()
            .filter(|r| r.purpose == purpose)
            .count()
    }

    async fn ingest(&self, sources: &[SourceId]) -> Result<IngestReport, IngestError> {
        self.pipeline()
            .ingest(&self.sys(), sources, Cause::Human, ts())
            .await
    }

    async fn source(&self, text: &str, author: PersonId) -> SourceId {
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: "en".to_owned(),
            },
            author: Some(author),
            captured_at: ts(),
        };
        let record = Record::new(source).with_scope(self.tenant_scope);
        let mut tx = self.graph.tx(&self.sys(), &main_branch()).await.unwrap();
        let id = tx.add_source(record).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    async fn domain_node(&self, ty: &str, name: &str) -> NodeId {
        let id = NodeId::new();
        let props: Props = BTreeMap::from([("name".to_owned(), json!(name))]);
        let mut tx = self.graph.tx(&self.sys(), &main_branch()).await.unwrap();
        tx.put_node(Node {
            id,
            ty: TypeName::new(ty),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        })
        .unwrap();
        tx.commit_at(Cause::Human, "node", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    async fn claims(&self) -> Vec<Record<Claim>> {
        records_of::<Claim>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    /// Everything the job wrote, with the random ids replaced by what they stand for, so two
    /// worlds that did the same work give the same text.
    async fn snapshot(&self) -> Vec<String> {
        let store = self.store();
        let sys = self.sys();
        let at = Ref::main();
        let mut names: BTreeMap<NodeId, String> = BTreeMap::new();
        let mut out: Vec<String> = Vec::new();
        for ty in ["Company", "Contract"] {
            for n in store
                .nodes_by_type(&sys, &at, &TypeName::new(ty))
                .await
                .unwrap()
            {
                let name = n.props["name"].as_str().unwrap().to_owned();
                out.push(format!("entity {ty} {name}"));
                names.insert(n.id, name);
            }
        }
        for s in records_of::<Source>(&*store, &sys, &at).await.unwrap() {
            if let SourceContent::Inline { text, .. } = &s.value.content {
                names.insert(s.value.id.into(), text.clone());
            }
        }
        for p in records_of::<Person>(&*store, &sys, &at).await.unwrap() {
            names.insert(p.value.id.into(), p.value.display_name.clone());
        }
        let claims = self.claims().await;
        for c in &claims {
            names.insert(c.value.id.into(), c.value.statement.clone());
        }
        for c in &claims {
            let subject = names
                .get(&c.value.subject)
                .cloned()
                .unwrap_or_else(|| "?".to_owned());
            out.push(format!(
                "claim {subject} | {} | {} | {:?} | {:?} | belief {:.6} | object {:?} | labels {:?} | scopes {}",
                c.value.predicate,
                c.value.statement,
                c.value.status,
                c.value.kind,
                c.value.belief.value(),
                c.value.object,
                c.labels,
                c.scopes.len(),
            ));
            for ty in [DERIVED_FROM, ASSERTED_BY, SUPERSEDES, ABOUT] {
                for e in store
                    .edges_from(&sys, &at, c.value.id.into(), Some(ty))
                    .await
                    .unwrap()
                {
                    out.push(format!(
                        "edge {} -{ty}-> {}",
                        c.value.statement,
                        names.get(&e.to).cloned().unwrap_or_else(|| "?".to_owned())
                    ));
                }
            }
        }
        for c in records_of::<Conflict>(&*store, &sys, &at).await.unwrap() {
            let mut sides: Vec<String> = c
                .value
                .claims
                .iter()
                .map(|id| names.get(&(*id).into()).cloned().unwrap_or_default())
                .collect();
            sides.sort();
            out.push(format!(
                "conflict {:?} {sides:?} {}",
                c.value.status, c.value.summary
            ));
        }
        for q in records_of::<Question>(&*store, &sys, &at).await.unwrap() {
            out.push(format!("question {:?} {}", q.value.status, q.value.text));
        }
        out.sort();
        out
    }

    // ---- racers ----

    /// The API's save of a capture: a new Source and a proposal marked saved, one commit.
    fn save_racer(&self, n: usize) -> Racer {
        let graph = self.graph.clone();
        let sys = self.sys();
        let (scope, author) = (self.tenant_scope, self.cleo);
        Box::new(move || {
            Box::pin(async move {
                let source = Source {
                    id: SourceId::new(),
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: format!("an unrelated capture, number {n}"),
                        language: "en".to_owned(),
                    },
                    author: Some(author),
                    captured_at: ts(),
                };
                let id = source.id;
                let mut tx = graph.tx(&sys, &main_branch()).await.unwrap();
                tx.add_source(Record::new(source).with_scope(scope))
                    .unwrap();
                tx.put_node(Node {
                    id: NodeId::new(),
                    ty: TypeName::new("CaptureProposal"),
                    props: BTreeMap::from([(
                        "status".to_owned(),
                        json!({ "saved": { "source": id.to_string() } }),
                    )]),
                    labels: LabelSet::empty(),
                    scopes: BTreeSet::new(),
                })
                .unwrap();
                tx.commit_at(Cause::Human, "save chat capture", vec![id], ts())
                    .await
                    .unwrap();
            })
        })
    }

    /// A writer that adds a claim about `subject`.
    fn claim_racer(&self, subject: NodeId, statement: &str) -> Racer {
        let graph = self.graph.clone();
        let sys = self.sys();
        let (scope, author) = (self.tenant_scope, self.bob);
        let statement = statement.to_owned();
        Box::new(move || {
            Box::pin(async move {
                let source = Source {
                    id: SourceId::new(),
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: statement.clone(),
                        language: "en".to_owned(),
                    },
                    author: Some(author),
                    captured_at: ts(),
                };
                let sid = source.id;
                let mut tx = graph.tx(&sys, &main_branch()).await.unwrap();
                tx.add_source(Record::new(source).with_scope(scope))
                    .unwrap();
                tx.assert_claim(
                    Claim {
                        id: ClaimId::new(),
                        subject,
                        predicate: "payment_terms".to_owned(),
                        object: ClaimObject::Value(json!("net45")),
                        statement,
                        kind: ClaimKind::Fact,
                        status: ClaimStatus::Active,
                        belief: LogOdds::ZERO,
                        confidential: false,
                        asserted_at: ts(),
                    },
                    &[sid],
                    Some(author),
                    &[],
                )
                .unwrap();
                tx.commit_at(Cause::Human, "racing claim", vec![sid], ts())
                    .await
                    .unwrap();
            })
        })
    }

    /// A writer that retracts a claim.
    fn retract_racer(&self, claim: ClaimId) -> Racer {
        let graph = self.graph.clone();
        let sys = self.sys();
        Box::new(move || {
            Box::pin(async move {
                let store = graph.system_store(&sys).unwrap();
                let mut rec = get_record::<Claim>(&*store, &sys, &Ref::main(), claim.into())
                    .await
                    .unwrap()
                    .unwrap();
                rec.value.status = ClaimStatus::Retracted;
                let mut tx = graph.tx(&sys, &main_branch()).await.unwrap();
                tx.put(rec).unwrap();
                tx.commit_at(Cause::Human, "retract a claim", Vec::new(), ts())
                    .await
                    .unwrap();
            })
        })
    }

    /// A writer that erases a source.
    fn erase_racer(&self, source: SourceId) -> Racer {
        let graph = self.graph.clone();
        let sys = self.sys();
        Box::new(move || {
            Box::pin(async move {
                graph.erase_source(&sys, source, ts()).await.unwrap();
            })
        })
    }
}

fn prop(name: &str, kind: PropKind, required: bool) -> PropDef {
    PropDef {
        name: name.to_owned(),
        kind,
        required,
        description: String::new(),
    }
}

fn company() -> TypeDef {
    TypeDef {
        name: "Company".to_owned(),
        description: "Company description".to_owned(),
        props: vec![
            prop("name", PropKind::Text, true),
            prop("region", PropKind::Text, false),
        ],
        serves_goals: Vec::new(),
        half_life_days: None,
    }
}

async fn world() -> World {
    world_with(vec![company()]).await
}

async fn world_with(types: Vec<TypeDef>) -> World {
    let racing = Arc::new(Racing::default());
    let graph = Graph::new(
        racing.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let boot = graph
        .bootstrap(
            &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id)),
            admin,
        )
        .await
        .unwrap();
    let script: Arc<Mutex<VecDeque<Value>>> = Arc::default();
    let queue = script.clone();
    let model = Arc::new(MockChat::new().with_handler(move |req| {
        match req.purpose {
            Purpose::Extraction => queue
                .lock()
                .unwrap()
                .pop_front()
                .map(json_reply)
                .ok_or_else(|| ModelError::Scripted("no extraction reply queued".to_owned())),
            Purpose::ConflictCheck => Ok(json_reply(conflict_verdicts(req))),
            Purpose::Summary => Ok(json_reply(json!({ "summary": "Summary [1]" }))),
            other => Err(ModelError::Scripted(format!(
                "unexpected purpose {other:?}"
            ))),
        }
    }));
    let mut w = World {
        graph,
        racing,
        tenant,
        tenant_scope: boot.tenant_scope,
        bob: admin_id,
        cleo: admin_id,
        model,
        script,
    };
    for (name, slot) in [("Bob", 0), ("Cleo", 1)] {
        let p = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: Some(admin_id),
            locale: None,
        };
        let id = p.id;
        w.graph
            .add_person(
                &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id)),
                p,
                &["member"],
                &[],
            )
            .await
            .unwrap();
        if slot == 0 {
            w.bob = id;
        } else {
            w.cleo = id;
        }
    }
    // The ontology.
    let ctx = w.sys();
    let store = w.store();
    let cs = ko_ontology::changes_to(
        &*store,
        &ctx,
        &main_branch(),
        &Ontology {
            types,
            relations: Vec::new(),
        },
    )
    .await
    .unwrap();
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    store
        .commit(
            &ctx,
            &main_branch(),
            Some(&head),
            cs,
            CommitMeta {
                actor: Actor::System,
                cause: Cause::Human,
                message: "ontology".to_owned(),
                derived_from: Vec::new(),
                at: ts(),
            },
        )
        .await
        .unwrap();
    w
}

fn acme() -> Value {
    json!({ "ref": "acme", "type": "Company", "name": "Acme", "props": {} })
}

fn claim(object: &str, statement: &str, source: i64) -> Value {
    json!({
        "subject": "acme", "predicate": "payment_terms", "object_ref": null,
        "object_value": object, "statement": statement, "kind": "fact", "source": source
    })
}

/// One window, two sources by two people who disagree: two claims, one conflict.
fn group_reply() -> Value {
    json!({
        "entities": [acme()],
        "claims": [
            claim("net30", "Acme pays net 30.", 1),
            claim("net60", "Acme pays net 60.", 2)
        ],
        "questions": [ { "text": "Who signs Acme invoices?", "about": "acme" } ]
    })
}

async fn the_group(w: &World) -> Vec<SourceId> {
    vec![
        w.source("Acme pays net 30", w.bob).await,
        w.source("Acme pays net 60", w.cleo).await,
    ]
}

fn is_head_moved(e: &IngestError) -> bool {
    matches!(
        e,
        IngestError::Store(StoreError::HeadMoved { .. })
            | IngestError::Graph(GraphError::Store(StoreError::HeadMoved { .. }))
            | IngestError::Conflict(ko_conflict::ConflictError::Store(
                StoreError::HeadMoved { .. }
            ))
    )
}

/// The job with no writer at all: what it writes and what it asked of the model.
async fn quiet() -> (Vec<String>, usize, usize) {
    let w = world().await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.ingest(&sources).await.unwrap();
    let snapshot = w.snapshot().await;
    assert!(
        snapshot.iter().any(|l| l.starts_with("conflict Open")),
        "the group makes a conflict: {snapshot:#?}"
    );
    (
        snapshot,
        w.calls(Purpose::Extraction),
        w.calls(Purpose::ConflictCheck),
    )
}

// ---- saves --------------------------------------------------------------------------------

#[tokio::test]
async fn saves_that_land_before_each_commit_do_not_redo_the_job() {
    let (quiet_snapshot, extractions, checks) = quiet().await;
    assert_eq!(extractions, 1);
    assert!(checks >= 1);

    // The saves land before the extraction commit, before the detection commit, and before
    // the belief commit; 1, 6 and 25 in a row each.
    for step in [
        "extract knowledge",
        "detect conflicts",
        "recompute claim beliefs",
    ] {
        for saves in [1usize, 6, 25] {
            let w = world().await;
            let sources = the_group(&w).await;
            w.script(group_reply());
            for n in 0..saves {
                w.racing.push(step, w.save_racer(n));
            }
            let before = w.racing.attempts_of(step);

            // One run of the job.
            w.ingest(&sources).await.unwrap();

            assert_eq!(w.racing.waiting(), 0, "{step}, {saves} saves: all landed");
            assert_eq!(
                w.racing.attempts_of(step) - before,
                saves + 1,
                "{step}, {saves} saves: one commit again for each save"
            );
            // Nothing was asked of the model again, nothing extracted again.
            assert_eq!(w.calls(Purpose::Extraction), extractions, "{step} {saves}");
            assert_eq!(w.calls(Purpose::ConflictCheck), checks, "{step} {saves}");
            // The whole result is the quiet one's.
            assert_eq!(w.snapshot().await, quiet_snapshot, "{step}, {saves} saves");
        }
    }
}

#[tokio::test]
async fn a_save_between_every_commit_of_the_job_changes_nothing() {
    let (quiet_snapshot, extractions, checks) = quiet().await;
    let w = world().await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    for (n, step) in [
        "extract knowledge",
        "detect conflicts",
        "recompute claim beliefs",
    ]
    .into_iter()
    .enumerate()
    {
        w.racing.push(step, w.save_racer(n));
        w.racing.push(step, w.save_racer(n + 10));
    }
    w.ingest(&sources).await.unwrap();
    assert_eq!(w.racing.waiting(), 0);
    assert_eq!(w.calls(Purpose::Extraction), extractions);
    assert_eq!(w.calls(Purpose::ConflictCheck), checks);
    assert_eq!(w.snapshot().await, quiet_snapshot);
}

#[tokio::test]
async fn the_belief_step_scores_again_when_any_writer_beats_it() {
    // Scoring makes no model call, so it is simply done again on the new head, whoever won.
    let w = world().await;
    let acme_node = w.domain_node("Company", "Acme").await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.racing.push(
        "recompute claim beliefs",
        w.claim_racer(acme_node, "Acme pays net 45."),
    );
    w.racing.push("recompute claim beliefs", w.save_racer(1));
    let report = w.ingest(&sources).await.unwrap();
    assert_eq!(w.racing.waiting(), 0);
    assert!(report.beliefs_updated >= 1);
    assert_eq!(w.calls(Purpose::Extraction), 1);
    for c in w.claims().await {
        if c.value.statement.starts_with("Acme pays net 30")
            || c.value.statement.starts_with("Acme pays net 60")
        {
            assert!(c.value.belief.value().abs() > 1e-9, "{}", c.value.statement);
        }
    }
}

// ---- writers that change what the job read -----------------------------------------------

#[tokio::test]
async fn a_claim_added_on_a_subject_the_group_writes_plans_the_job_again() {
    // The run that started after the writer.
    let after = world().await;
    let acme_after = after.domain_node("Company", "Acme").await;
    let sources = the_group(&after).await;
    (after.claim_racer(acme_after, "Acme pays net 45."))().await;
    after.script(group_reply());
    after.ingest(&sources).await.unwrap();
    let expected = after.snapshot().await;

    let w = world().await;
    let acme_node = w.domain_node("Company", "Acme").await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.script(group_reply());
    w.racing.push(
        "extract knowledge",
        w.claim_racer(acme_node, "Acme pays net 45."),
    );

    // The first run lost: nothing of the group was written, the head error is the caller's.
    let err = w.ingest(&sources).await.unwrap_err();
    assert!(is_head_moved(&err), "{err:?}");
    assert_eq!(w.claims().await.len(), 1, "only the writer's claim");
    assert_eq!(w.calls(Purpose::Extraction), 1);

    // Planned again from the new head: the result is the one of the run that began after it.
    w.ingest(&sources).await.unwrap();
    assert_eq!(w.calls(Purpose::Extraction), 2);
    assert_eq!(w.snapshot().await, expected);
}

/// Two windows: the first names Acme, the second corrects an older claim about it.
fn correcting_replies(second_supersedes: bool) -> (Value, Value) {
    let first = json!({
        "entities": [acme()],
        "claims": [claim("emea", "Acme is based in EMEA.", 1)],
        "questions": []
    });
    let mut fix = claim("net30", "Acme pays net 30.", 2);
    if second_supersedes {
        fix["supersedes"] = json!(1);
    }
    let second = json!({ "entities": [acme()], "claims": [fix], "questions": [] });
    (first, second)
}

fn long(text: &str) -> String {
    // Each source fills a window of its own (1,800 characters).
    format!(
        "{text}. {}",
        "More about the account follows here. ".repeat(24)
    )
}

#[tokio::test]
async fn a_retracted_claim_the_job_supersedes_is_never_cited_or_superseded() {
    let (first, with_fix) = correcting_replies(true);
    let (_, without_fix) = correcting_replies(false);

    // The older claim, ingested earlier by the same person.
    async fn earlier(w: &World) -> ClaimId {
        let s = w.source("Acme pays net 20", w.bob).await;
        w.script(json!({
            "entities": [acme()],
            "claims": [claim("net20", "Acme pays net 20.", 1)],
            "questions": []
        }));
        w.ingest(&[s]).await.unwrap().extracted.claims[0]
    }

    // The run that started after the writer: the claim is gone, so it is not listed.
    let after = world().await;
    let old = earlier(&after).await;
    (after.retract_racer(old))().await;
    let group = vec![
        after
            .source(&long("Acme is based in EMEA"), after.bob)
            .await,
        after.source(&long("Acme pays net 30"), after.bob).await,
    ];
    after.script(first.clone());
    after.script(without_fix.clone());
    after.ingest(&group).await.unwrap();
    let expected = after.snapshot().await;

    // The writer lands between the plan of the second window (which lists the older claim
    // and supersedes it) and its commit.
    let w = world().await;
    let old = earlier(&w).await;
    let group = vec![
        w.source(&long("Acme is based in EMEA"), w.bob).await,
        w.source(&long("Acme pays net 30"), w.bob).await,
    ];
    w.script(first.clone());
    w.script(with_fix);
    // The first window commits as it is; the writer lands before the second window's commit.
    w.racing
        .push("extract knowledge", Box::new(|| Box::pin(async {})));
    w.racing.push("extract knowledge", w.retract_racer(old));
    let err = w.ingest(&group).await.unwrap_err();
    assert!(is_head_moved(&err), "{err:?}");
    // The stale supersession was not written.
    let stale = w
        .store()
        .edges_to(&w.sys(), &Ref::main(), old.into(), Some(SUPERSEDES))
        .await
        .unwrap();
    assert!(stale.is_empty(), "{stale:?}");

    // Planned again: the retracted claim is not listed, so nothing supersedes or cites it.
    w.script(first);
    w.script(without_fix);
    w.ingest(&group).await.unwrap();
    let old_node = w
        .store()
        .get_node(&w.sys(), &Ref::main(), old.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old_node.props["status"], json!("retracted"));
    let to_old = w
        .store()
        .edges_to(&w.sys(), &Ref::main(), old.into(), None)
        .await
        .unwrap();
    assert!(
        to_old.is_empty(),
        "nothing supersedes or cites it: {to_old:?}"
    );
    let after_state = w.snapshot().await;
    assert_eq!(after_state, expected);
}

#[tokio::test]
async fn an_erased_source_of_the_group_plans_the_job_again_and_none_of_it_is_written() {
    // The run that started after the erasure.
    let after = world().await;
    let sources = the_group(&after).await;
    (after.erase_racer(sources[1]))().await;
    after.script(json!({
        "entities": [acme()],
        "claims": [claim("net30", "Acme pays net 30.", 1)],
        "questions": []
    }));
    after.ingest(&sources).await.unwrap();
    let expected = after.snapshot().await;

    let w = world().await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.script(json!({
        "entities": [acme()],
        "claims": [claim("net30", "Acme pays net 30.", 1)],
        "questions": []
    }));
    // A save lands first (a re-pin), then the erasure.
    w.racing.push("extract knowledge", w.save_racer(0));
    w.racing
        .push("extract knowledge", w.erase_racer(sources[1]));

    let err = w.ingest(&sources).await.unwrap_err();
    assert!(is_head_moved(&err), "{err:?}");
    assert!(
        w.claims().await.is_empty(),
        "nothing of the group was written"
    );

    w.ingest(&sources).await.unwrap();
    let requests = w.model.requests();
    let extraction: Vec<_> = requests
        .iter()
        .filter(|r| r.purpose == Purpose::Extraction)
        .collect();
    assert_eq!(extraction.len(), 2);
    assert!(
        extraction[0]
            .messages
            .iter()
            .any(|m| m.content.contains("Acme pays net 60"))
    );
    assert!(
        extraction[1]
            .messages
            .iter()
            .all(|m| !m.content.contains("Acme pays net 60")),
        "the erased text is not sent again"
    );
    assert_eq!(w.snapshot().await, expected);
    assert!(
        w.snapshot()
            .await
            .iter()
            .all(|l| !l.contains("net 60") && !l.contains("conflict")),
        "nothing of the erased source was written"
    );
}

// ---- bounds -------------------------------------------------------------------------------

#[tokio::test]
async fn saves_that_never_stop_end_the_commit_after_its_bound_and_write_nothing() {
    let max = ko_conflict::repin::MAX_REPINS;
    let w = world().await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.script(group_reply());
    for n in 0..max + 8 {
        w.racing.push("extract knowledge", w.save_racer(n));
    }

    let err = w.ingest(&sources).await.unwrap_err();
    assert!(is_head_moved(&err), "{err:?}");
    // The commit was written again `max` times and then gave up; the model was asked once.
    assert_eq!(w.racing.attempts_of("extract knowledge"), max + 1);
    assert_eq!(w.calls(Purpose::Extraction), 1);
    assert!(w.claims().await.is_empty(), "nothing partial");

    // The rest of the writers (8 of them) are within the bound of the next run.
    w.ingest(&sources).await.unwrap();
    assert_eq!(w.racing.waiting(), 0);
    assert_eq!(w.calls(Purpose::Extraction), 2);
    assert_eq!(w.claims().await.len(), 2);
}

#[tokio::test]
async fn writers_that_keep_touching_the_inputs_end_every_run_and_write_nothing() {
    let w = world().await;
    let acme_node = w.domain_node("Company", "Acme").await;
    let sources = the_group(&w).await;
    for n in 0..5 {
        w.script(group_reply());
        w.racing.push(
            "extract knowledge",
            w.claim_racer(acme_node, &format!("Acme pays net {}.", 45 + n)),
        );
    }
    w.script(group_reply());
    for run in 1..=5 {
        let err = w.ingest(&sources).await.unwrap_err();
        assert!(is_head_moved(&err), "run {run}: {err:?}");
        assert_eq!(w.calls(Purpose::Extraction), run);
        // Only the writers' claims.
        assert_eq!(w.claims().await.len(), run, "run {run}");
    }
    w.ingest(&sources).await.unwrap();
    assert_eq!(w.claims().await.len(), 5 + 2);
}

// ---- the rule -----------------------------------------------------------------------------

#[tokio::test]
async fn the_rule_accepts_a_save_and_nothing_that_the_job_reads() {
    use ko_conflict::repin::only_adds_unread;
    let w = world().await;
    let store = w.store();
    let sys = w.sys();
    let acme_node = w.domain_node("Company", "Acme").await;
    let base = store.resolve(&sys, &Ref::main()).await.unwrap();
    let none = BTreeSet::new();

    // Nothing in between: the head did not move, so there is nothing to write again onto.
    assert!(
        !only_adds_unread(&*store, &sys, &base, &base, &none)
            .await
            .unwrap()
    );

    // Saves.
    (w.save_racer(1))().await;
    (w.save_racer(2))().await;
    let after_saves = store.resolve(&sys, &Ref::main()).await.unwrap();
    assert!(
        only_adds_unread(&*store, &sys, &base, &after_saves, &none)
            .await
            .unwrap()
    );
    // ... unless a source of the job is among what changed.
    let one = store
        .log(&sys, &Ref::main(), 1)
        .await
        .unwrap()
        .remove(0)
        .changed_nodes[0];
    assert!(
        !only_adds_unread(&*store, &sys, &base, &after_saves, &BTreeSet::from([one]))
            .await
            .unwrap()
    );

    // Each of these, after saves, is not harmless.
    let mut seen;
    for (what, racer) in [
        ("a claim", w.claim_racer(acme_node, "Acme pays net 45.")),
        ("an erased source", {
            let s = w.source("to erase", w.bob).await;
            seen = store.resolve(&sys, &Ref::main()).await.unwrap();
            w.erase_racer(s)
        }),
    ] {
        racer().await;
        let head = store.resolve(&sys, &Ref::main()).await.unwrap();
        assert!(
            !only_adds_unread(&*store, &sys, &seen, &head, &none)
                .await
                .unwrap(),
            "{what}"
        );
        // And it stays so when saves follow it.
        (w.save_racer(3))().await;
        let later = store.resolve(&sys, &Ref::main()).await.unwrap();
        assert!(
            !only_adds_unread(&*store, &sys, &seen, &later, &none)
                .await
                .unwrap(),
            "{what} and a save"
        );
        seen = later;
    }

    // A head the log cannot connect.
    let stranger = CommitId::new("not-a-commit");
    assert!(
        !only_adds_unread(&*store, &sys, &stranger, &seen, &none)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_domain_type_that_shares_a_name_with_a_chat_type_is_read_by_the_job() {
    // `Turn` is the chat's node type, which the job never reads; a tenant may still define a
    // domain type of that name, whose entities the job lists and matches.
    use ko_conflict::repin::only_adds_unread;
    let turn_type = TypeDef {
        name: "Turn".to_owned(),
        description: "A domain type".to_owned(),
        props: vec![prop("name", PropKind::Text, true)],
        serves_goals: Vec::new(),
        half_life_days: None,
    };
    let w = world_with(vec![company(), turn_type]).await;
    let store = w.store();
    let sys = w.sys();
    let base = store.resolve(&sys, &Ref::main()).await.unwrap();
    w.domain_node("Turn", "Quarterly review").await;
    let head = store.resolve(&sys, &Ref::main()).await.unwrap();
    assert!(
        !only_adds_unread(&*store, &sys, &base, &head, &BTreeSet::new())
            .await
            .unwrap()
    );
    // Without that definition the same node is the chat's, and harmless.
    let w = world().await;
    let store = w.store();
    let base = store.resolve(&sys_of(&w), &Ref::main()).await.unwrap();
    w.domain_node("Turn", "A chat turn").await;
    let head = store.resolve(&sys_of(&w), &Ref::main()).await.unwrap();
    assert!(
        only_adds_unread(&*store, &sys_of(&w), &base, &head, &BTreeSet::new())
            .await
            .unwrap()
    );
}

fn sys_of(w: &World) -> TenantCtx {
    w.sys()
}

// ---- chat commits (spec 0176) -------------------------------------------------------------

impl World {
    /// The commits of a chat exchange, with the shape `ko-chat` gives them (what each writes is
    /// in `crates/conflict/AGENTS.md`; the worker's tests use the real thing): a thread with a
    /// scope of its own, a turn, a thread summary written and then rewritten. `n` picks one.
    fn chat_racer(&self, n: usize) -> Racer {
        let graph = self.graph.clone();
        let sys = self.sys();
        let person = self.bob;
        Box::new(move || {
            Box::pin(async move {
                let node = |ty: &str, id: NodeId, scope: ScopeId| Node {
                    id,
                    ty: TypeName::new(ty),
                    props: BTreeMap::from([("n".to_owned(), json!(n))]),
                    labels: LabelSet::empty(),
                    scopes: BTreeSet::from([scope]),
                };
                let mut tx = graph.tx(&sys, &main_branch()).await.unwrap();
                let (scope, thread) = (ScopeId::new(), NodeId::new());
                let message = match n % 3 {
                    0 => {
                        tx.put(
                            Record::new(Scope {
                                id: scope,
                                kind: ScopeKind::People(BTreeSet::from([person])),
                                name: format!("thread:{n}"),
                            })
                            .with_scope(scope),
                        )
                        .unwrap();
                        tx.put_node(node("Thread", thread, scope)).unwrap();
                        "create chat thread"
                    }
                    1 => {
                        let turn = NodeId::new();
                        tx.put_node(node("Turn", turn, scope)).unwrap();
                        tx.link("turn_of", turn, thread);
                        tx.put_node(node("Thread", thread, scope)).unwrap();
                        "chat turn"
                    }
                    _ => {
                        let summary = NodeId::from_uuid(uuid::Uuid::from_u128(8));
                        tx.put_node(node("ThreadSummary", summary, scope)).unwrap();
                        tx.put_node(node("Thread", thread, scope)).unwrap();
                        "summarise chat thread"
                    }
                };
                tx.commit_at(Cause::Human, message, Vec::new(), ts())
                    .await
                    .unwrap();
            })
        })
    }

    /// A writer that creates a scope of `kind`, and (with `rewrite`) one that changes the
    /// scope `id` to that kind.
    fn scope_racer(&self, id: ScopeId, kind: ScopeKind) -> Racer {
        let graph = self.graph.clone();
        let sys = self.sys();
        Box::new(move || {
            Box::pin(async move {
                let mut tx = graph.tx(&sys, &main_branch()).await.unwrap();
                tx.put(
                    Record::new(Scope {
                        id,
                        kind,
                        name: "a scope".to_owned(),
                    })
                    .with_scope(id),
                )
                .unwrap();
                tx.commit_at(Cause::Human, "a scope", Vec::new(), ts())
                    .await
                    .unwrap();
            })
        })
    }
}

#[tokio::test]
async fn chat_commits_that_land_before_each_commit_do_not_redo_the_job() {
    let (quiet_snapshot, extractions, checks) = quiet().await;
    for step in [
        "extract knowledge",
        "detect conflicts",
        "recompute claim beliefs",
    ] {
        for racers in [1usize, 6, 25] {
            let w = world().await;
            let sources = the_group(&w).await;
            w.script(group_reply());
            for n in 0..racers {
                w.racing.push(step, w.chat_racer(n));
            }
            let before = w.racing.attempts_of(step);
            w.ingest(&sources).await.unwrap();
            assert_eq!(w.racing.waiting(), 0, "{step}, {racers}: all landed");
            assert_eq!(
                w.racing.attempts_of(step) - before,
                racers + 1,
                "{step}, {racers} chat commits: one commit again for each"
            );
            assert_eq!(w.calls(Purpose::Extraction), extractions, "{step} {racers}");
            assert_eq!(w.calls(Purpose::ConflictCheck), checks, "{step} {racers}");
            assert_eq!(w.snapshot().await, quiet_snapshot, "{step}, {racers}");
        }
    }
}

#[tokio::test]
async fn a_changed_scope_or_a_new_scope_of_another_kind_plans_the_job_again() {
    // A thread's scope that exists before the job, then changed by a writer (`share chat
    // thread` adds a person to it) during the job.
    let w = world().await;
    let existing = ScopeId::new();
    (w.scope_racer(existing, ScopeKind::People(BTreeSet::from([w.bob]))))().await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.racing.push(
        "extract knowledge",
        w.scope_racer(existing, ScopeKind::People(BTreeSet::from([w.bob, w.cleo]))),
    );
    let err = w.ingest(&sources).await.unwrap_err();
    assert!(is_head_moved(&err), "a changed scope: {err:?}");

    // A new scope that is not a chat thread's: it is found by kind (`scope_for`).
    for kind in [
        ScopeKind::Tenant,
        ScopeKind::Team(TeamId::new()),
        ScopeKind::PersonPrivate(w.bob),
    ] {
        let w = world().await;
        let sources = the_group(&w).await;
        w.script(group_reply());
        w.racing.push(
            "extract knowledge",
            w.scope_racer(ScopeId::new(), kind.clone()),
        );
        let err = w.ingest(&sources).await.unwrap_err();
        assert!(is_head_moved(&err), "{kind:?}: {err:?}");
    }

    // A new scope of a chat thread's kind that no source of the group is in is harmless.
    let w = world().await;
    let sources = the_group(&w).await;
    w.script(group_reply());
    w.racing.push(
        "extract knowledge",
        w.scope_racer(ScopeId::new(), ScopeKind::People(BTreeSet::from([w.bob]))),
    );
    w.ingest(&sources).await.unwrap();
    assert_eq!(w.calls(Purpose::Extraction), 1);
}
