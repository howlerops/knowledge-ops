//! Spec 0225 (ADR 0020): extraction in steps. A window's request and model calls are made by
//! `Extractor::plan_window`, which writes nothing; `Extractor::write_window_plan` checks what the
//! request was built from at the head it commits on and writes the reply as `Extractor::extract`
//! does, or reports the plan stale. The model here is a function of the request, so the order of
//! calls does not matter and every interleaving is the test's own.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Graph, LABEL_CONFIDENTIAL};
use ko_interview::{ExtractRun, Extracted, Extractor, MAX_REPLANS, WindowWrite};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, ModelError, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store, get_record, records_of};
use serde_json::{Value, json};

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

/// `(number, text)` of each source quoted in an extraction prompt.
fn quoted(prompt: &str) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    let mut lines = prompt.lines();
    while let Some(line) = lines.next() {
        let Some(n) = line
            .strip_prefix('[')
            .and_then(|r| r.split_once("] (language"))
            .and_then(|(n, _)| n.parse::<i64>().ok())
        else {
            continue;
        };
        let mut text = String::new();
        for l in lines.by_ref() {
            if l == "<<<source" {
                continue;
            }
            if l == "source>>>" {
                break;
            }
            text.push_str(l);
            text.push(' ');
        }
        out.push((n, text));
    }
    out
}

/// Every sentence "Acme <attribute> is <value>." of a quoted source is one claim about Acme.
fn reply_to(prompt: &str) -> Value {
    let mut claims = Vec::new();
    for (n, text) in quoted(prompt) {
        for sentence in text.split('.') {
            let Some(rest) = sentence.trim().strip_prefix("Acme ") else {
                continue;
            };
            let Some((attr, value)) = rest.split_once(" is ") else {
                continue;
            };
            claims.push(json!({
                "subject": "acme", "predicate": attr, "object_ref": null,
                "object_value": value, "statement": format!("Acme {attr} is {value}."),
                "kind": "fact", "source": n
            }));
        }
    }
    json!({
        "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
        "claims": claims,
        "questions": []
    })
}

/// Long enough that two such sources are two windows (a window is about 1,800 characters).
fn long(facts: &str) -> String {
    let mut text = facts.to_owned();
    for i in 0..22 {
        text.push_str(&format!(" This is only filler text, line number {i}."));
    }
    text
}

struct World {
    graph: Graph,
    tenant: TenantId,
    author: PersonId,
    model: Arc<MockChat>,
}

impl World {
    fn sys(&self) -> TenantCtx {
        TenantCtx::new(self.tenant, Region::new("us-east"), Actor::System)
    }

    fn store(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.sys()).unwrap()
    }

    fn extractor(&self) -> Extractor {
        Extractor::new(self.graph.clone(), self.model.clone())
    }

    async fn commit(&self, f: impl FnOnce(&mut ko_graph::Tx)) {
        let mut tx = self
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        f(&mut tx);
        tx.commit_at(Cause::Human, "test write", Vec::new(), ts())
            .await
            .unwrap();
    }

    async fn source(&self, text: &str) -> SourceId {
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: "en".to_owned(),
            },
            author: Some(self.author),
            captured_at: ts(),
        };
        let mut id = None;
        self.commit(|tx| id = Some(tx.add_source(Record::new(source)).unwrap()))
            .await;
        id.unwrap()
    }

    async fn acme(&self) -> NodeId {
        let id = NodeId::new();
        self.commit(|tx| {
            tx.put_node(Node {
                id,
                ty: TypeName::new("Company"),
                props: BTreeMap::from([("name".to_owned(), json!("Acme"))]),
                labels: LabelSet::empty(),
                scopes: BTreeSet::new(),
            })
            .unwrap();
        })
        .await;
        id
    }

    /// A claim about `subject` from a source of its own.
    async fn claim(&self, subject: NodeId, attr: &str, value: &str) -> ClaimId {
        let statement = format!("Acme {attr} is {value}.");
        let sid = self.source(&statement).await;
        let id = ClaimId::new();
        let author = self.author;
        self.commit(|tx| {
            tx.assert_claim(
                Claim {
                    id,
                    subject,
                    predicate: attr.to_owned(),
                    object: ClaimObject::Value(json!(value)),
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
        })
        .await;
        id
    }

    async fn retract(&self, claim: ClaimId) {
        let mut rec = get_record::<Claim>(&*self.store(), &self.sys(), &Ref::main(), claim.into())
            .await
            .unwrap()
            .unwrap();
        rec.value.status = ClaimStatus::Retracted;
        self.commit(|tx| {
            tx.put(rec).unwrap();
        })
        .await;
    }

    async fn relabel(&self, source: SourceId, label: &str) {
        let mut node = self
            .store()
            .get_node(&self.sys(), &Ref::main(), source.into())
            .await
            .unwrap()
            .unwrap();
        node.labels = LabelSet::from_labels([Label::new(label).unwrap()]);
        self.commit(|tx| {
            tx.put_node(node).unwrap();
        })
        .await;
    }

    async fn erase(&self, source: SourceId) {
        self.graph
            .erase_source(&self.sys(), source, ts())
            .await
            .unwrap();
    }

    fn prompts(&self) -> Vec<String> {
        self.model
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Extraction)
            .map(|r| r.messages[0].content.clone())
            .collect()
    }

    async fn claims(&self) -> Vec<Record<Claim>> {
        records_of::<Claim>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    /// What is stored, without ids: entities, claims with status, labels and sources.
    async fn snapshot(&self) -> Vec<String> {
        let store = self.store();
        let sys = self.sys();
        let at = Ref::main();
        let mut out = Vec::new();
        let mut texts: BTreeMap<NodeId, String> = BTreeMap::new();
        for s in records_of::<Source>(&*store, &sys, &at).await.unwrap() {
            let text = match &s.value.content {
                SourceContent::Inline { text, .. } => text.chars().take(30).collect(),
                _ => "(erased)".to_owned(),
            };
            texts.insert(s.value.id.into(), text);
        }
        for n in store
            .nodes_by_type(&sys, &at, &TypeName::new("Company"))
            .await
            .unwrap()
        {
            out.push(format!("entity {} {:?}", n.props["name"], n.labels));
        }
        for c in self.claims().await {
            let mut from: Vec<String> = store
                .edges_from(&sys, &at, c.value.id.into(), Some(DERIVED_FROM))
                .await
                .unwrap()
                .iter()
                .map(|e| texts.get(&e.to).cloned().unwrap_or_default())
                .collect();
            from.sort();
            out.push(format!(
                "claim {} | {:?} | {:?} | confidential {} | from {from:?}",
                c.value.statement, c.value.status, c.labels, c.value.confidential
            ));
        }
        out.sort();
        out
    }

    async fn begin(&self, sources: &[SourceId]) -> ExtractRun {
        self.extractor()
            .begin(
                &self.sys(),
                &BranchName::main(),
                sources,
                Cause::Human,
                ts(),
            )
            .await
            .unwrap()
    }

    /// The run in steps, with nothing in between.
    async fn steps(&self, sources: &[SourceId]) -> Extracted {
        let ex = self.extractor();
        let mut run = self.begin(sources).await;
        while let Some(plan) = ex.plan_window(&self.sys(), &mut run).await.unwrap() {
            let written = ex
                .write_window_plan(&self.sys(), &mut run, plan)
                .await
                .unwrap();
            assert_eq!(written, WindowWrite::Written);
        }
        assert!(run.is_done());
        run.finish()
    }
}

async fn world() -> World {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let ada = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let author = ada.id;
    graph
        .bootstrap(
            &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(author)),
            ada,
        )
        .await
        .unwrap();
    let model = Arc::new(MockChat::new().with_handler(|req| match req.purpose {
        Purpose::Extraction => Ok(ChatResponse {
            text: String::new(),
            json: Some(reply_to(&req.messages[0].content)),
            usage: Usage::default(),
            model: "mock".into(),
        }),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }));
    let w = World {
        graph,
        tenant,
        author,
        model,
    };
    let ctx = w.sys();
    let store = w.store();
    let target = Ontology {
        types: vec![TypeDef {
            name: "Company".to_owned(),
            description: "A company".to_owned(),
            props: vec![PropDef {
                name: "name".to_owned(),
                kind: PropKind::Text,
                required: true,
                description: String::new(),
            }],
            serves_goals: Vec::new(),
            half_life_days: None,
        }],
        relations: Vec::new(),
    };
    let cs = ko_ontology::changes_to(&*store, &ctx, &BranchName::main(), &target)
        .await
        .unwrap();
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    store
        .commit(
            &ctx,
            &BranchName::main(),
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

/// Acme with one claim already stored, and two long sources (two windows): the second window's
/// request lists the claims about Acme, the entity of the first.
async fn fixture(w: &World) -> (ClaimId, Vec<SourceId>) {
    let acme = w.acme().await;
    let old = w.claim(acme, "region", "emea").await;
    let sources = vec![
        w.source(&long("Acme terms is net30. Acme owner is lea."))
            .await,
        w.source(&long("Acme terms is net60. Acme region is apac."))
            .await,
    ];
    (old, sources)
}

#[tokio::test]
async fn planned_and_written_windows_equal_the_one_call_extraction() {
    let old = world().await;
    let (_, sources) = fixture(&old).await;
    let by_extract = old
        .extractor()
        .extract(
            &old.sys(),
            &BranchName::main(),
            &sources,
            Cause::Human,
            ts(),
        )
        .await
        .unwrap();

    let new = world().await;
    let (_, sources) = fixture(&new).await;
    let by_steps = new.steps(&sources).await;

    // Two windows, two requests each way, word for word the same.
    assert_eq!(old.prompts().len(), 2);
    assert_eq!(old.prompts(), new.prompts());
    assert!(
        new.prompts()[1].contains("[C1]"),
        "the second window lists the claims about Acme: {}",
        new.prompts()[1]
    );
    assert_eq!(old.snapshot().await, new.snapshot().await);
    assert_eq!(by_extract.claims.len(), by_steps.claims.len());
    assert_eq!(by_extract.commits.len(), by_steps.commits.len());
    assert_eq!(by_extract.skipped, by_steps.skipped);
}

#[tokio::test]
async fn a_plan_whose_listed_claim_changed_is_stale_and_planned_again() {
    // What the lane writes when the claim is retracted between the two windows.
    let lane = world().await;
    let (old, sources) = fixture(&lane).await;
    let ex = lane.extractor();
    let mut run = lane.begin(&sources).await;
    ex.extract_next_window(&lane.sys(), &mut run).await.unwrap();
    lane.retract(old).await;
    while !run.is_done() {
        ex.extract_next_window(&lane.sys(), &mut run).await.unwrap();
    }
    let expected = lane.snapshot().await;

    // In steps: the second window is planned with the claim listed, then the claim is retracted.
    let w = world().await;
    let (old, sources) = fixture(&w).await;
    let ex = w.extractor();
    let sys = w.sys();
    let mut run = w.begin(&sources).await;
    let first = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, first).await.unwrap(),
        WindowWrite::Written
    );
    let second = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    assert!(w.prompts()[1].contains("Acme region is emea."));
    w.retract(old).await;
    let claims_before = w.claims().await.len();
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, second).await.unwrap(),
        WindowWrite::Stale
    );
    assert_eq!(w.claims().await.len(), claims_before, "nothing written");
    assert_eq!(run.replans(), 1);
    assert_eq!(run.windows_left(), 1);

    // Planned again without the retracted claim, and written.
    let again = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    assert!(!w.prompts()[2].contains("Acme region is emea."));
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, again).await.unwrap(),
        WindowWrite::Written
    );
    assert!(run.is_done());
    assert_eq!(w.prompts().len(), 3);
    assert_eq!(w.prompts()[2], lane.prompts()[1]);
    assert_eq!(w.snapshot().await, expected);
}

#[tokio::test]
async fn a_claim_added_in_between_does_not_make_the_plan_stale() {
    // A window whose request lists nothing about Acme does not depend on Acme's claims: one
    // added while the model answers is later than the plan, as a save is.
    let lane = world().await;
    let acme = lane.acme().await;
    let s = lane.source("Acme terms is net30.").await;
    lane.claim(acme, "owner", "lea").await;
    lane.extractor()
        .extract(&lane.sys(), &BranchName::main(), &[s], Cause::Human, ts())
        .await
        .unwrap();
    let expected = lane.snapshot().await;

    let w = world().await;
    let acme = w.acme().await;
    let s = w.source("Acme terms is net30.").await;
    let ex = w.extractor();
    let mut run = w.begin(&[s]).await;
    let plan = ex.plan_window(&w.sys(), &mut run).await.unwrap().unwrap();
    w.claim(acme, "owner", "lea").await;
    assert_eq!(
        ex.write_window_plan(&w.sys(), &mut run, plan)
            .await
            .unwrap(),
        WindowWrite::Written
    );
    assert_eq!(w.prompts().len(), 1, "no model call again");
    assert_eq!(w.snapshot().await, expected);
}

#[tokio::test]
async fn a_source_erased_while_its_window_is_planned_writes_nothing_from_it() {
    let w = world().await;
    let kept = w.source("Acme terms is net30.").await;
    let gone = w.source("Acme secret is pelican.").await;
    let ex = w.extractor();
    let sys = w.sys();
    let mut run = w.begin(&[kept, gone]).await;
    let plan = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    assert!(
        w.prompts()[0].contains("pelican"),
        "one window, both sources"
    );
    w.erase(gone).await;
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, plan).await.unwrap(),
        WindowWrite::Stale
    );
    assert!(w.claims().await.is_empty(), "nothing written");

    // Planned again without it: its text is never sent again, nothing of it is written.
    let plan = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    assert!(!w.prompts()[1].contains("pelican"));
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, plan).await.unwrap(),
        WindowWrite::Written
    );
    assert!(run.is_done());
    let statements: Vec<String> = w
        .claims()
        .await
        .iter()
        .map(|c| c.value.statement.clone())
        .collect();
    assert_eq!(statements, vec!["Acme terms is net30.".to_owned()]);

    // A run whose only source is erased while it is planned ends with nothing written.
    let w = world().await;
    let only = w.source("Acme secret is pelican.").await;
    let ex = w.extractor();
    let sys = w.sys();
    let mut run = w.begin(&[only]).await;
    let plan = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    w.erase(only).await;
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, plan).await.unwrap(),
        WindowWrite::Stale
    );
    assert!(run.is_done());
    assert!(w.claims().await.is_empty());
    assert!(ex.plan_window(&sys, &mut run).await.unwrap().is_none());
    assert_eq!(w.prompts().len(), 1);
}

#[tokio::test]
async fn a_relabelled_source_makes_the_plan_stale_and_the_new_labels_are_written() {
    let w = world().await;
    let s = w.source("Acme terms is net30.").await;
    let ex = w.extractor();
    let sys = w.sys();
    let mut run = w.begin(&[s]).await;
    let plan = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    w.relabel(s, LABEL_CONFIDENTIAL).await;
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, plan).await.unwrap(),
        WindowWrite::Stale
    );
    assert!(w.claims().await.is_empty());
    let plan = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
    assert_eq!(
        ex.write_window_plan(&sys, &mut run, plan).await.unwrap(),
        WindowWrite::Written
    );
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1);
    assert!(claims[0].value.confidential, "written with the new label");
    assert!(
        claims[0]
            .labels
            .contains(&Label::new(LABEL_CONFIDENTIAL).unwrap())
    );
}

#[tokio::test]
async fn a_window_stale_too_often_is_extracted_on_the_lane() {
    let w = world().await;
    let s = w.source("Acme terms is net30.").await;
    let ex = w.extractor();
    let sys = w.sys();
    let mut run = w.begin(&[s]).await;
    for (n, label) in ["finance", "legal"].into_iter().enumerate() {
        let plan = ex.plan_window(&sys, &mut run).await.unwrap().unwrap();
        w.relabel(s, label).await;
        assert_eq!(
            ex.write_window_plan(&sys, &mut run, plan).await.unwrap(),
            WindowWrite::Stale
        );
        assert_eq!(run.replans(), u32::try_from(n).unwrap() + 1);
    }
    assert_eq!(run.replans(), MAX_REPLANS);
    // The caller's rule: past `MAX_REPLANS`, the request and the write in one call on the lane.
    ex.extract_next_window(&sys, &mut run).await.unwrap();
    assert!(run.is_done());
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1);
    assert!(claims[0].labels.contains(&Label::new("legal").unwrap()));
    assert_eq!(run.extracted().claims.len(), 1);
    assert_eq!(w.prompts().len(), 3);
}
