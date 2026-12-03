//! Spec 0047 part B: windowed extraction, truncation splitting, partial progress and the
//! derived-entity rule. The model is a scripted function of the request.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_interview::{Extractor, IngestError};
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store, records_of};
use serde_json::{Value, json};

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn type_def(name: &str) -> TypeDef {
    TypeDef {
        name: name.to_owned(),
        description: format!("{name} description"),
        props: vec![PropDef {
            name: "name".to_owned(),
            kind: PropKind::Text,
            required: true,
            description: String::new(),
        }],
        serves_goals: Vec::new(),
        half_life_days: None,
    }
}

type Handler = dyn Fn(&ChatRequest) -> Result<Value, ModelError> + Send + Sync;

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
        let mut tx = self
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        let id = tx.add_source(Record::new(source)).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    async fn extract(&self, source: SourceId) -> Result<ko_interview::Extracted, IngestError> {
        self.extractor()
            .extract(
                &self.sys(),
                &BranchName::main(),
                &[source],
                Cause::Human,
                ts(),
            )
            .await
    }

    fn extraction_prompts(&self) -> Vec<String> {
        self.model
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Extraction)
            .map(|r| r.messages[0].content.clone())
            .collect()
    }

    async fn names(&self, ty: &str) -> BTreeSet<String> {
        self.store()
            .nodes_by_type(&self.sys(), &Ref::main(), &TypeName::new(ty))
            .await
            .unwrap()
            .iter()
            .filter_map(|n| {
                n.props
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }

    async fn claims(&self) -> Vec<Record<Claim>> {
        records_of::<Claim>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }
}

async fn world(handler: Arc<Handler>) -> World {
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
    let model = Arc::new(MockChat::new().with_handler(move |req| {
        let v = handler(req)?;
        Ok(ChatResponse {
            text: String::new(),
            json: Some(v),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let w = World {
        graph,
        tenant,
        author,
        model,
    };
    let target = Ontology {
        types: vec![type_def("Company"), type_def("Contract")],
        relations: Vec::new(),
    };
    let (ctx, store) = (w.sys(), w.store());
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

/// The text after the "Sources:" heading of an extraction prompt.
fn sources_part(req: &ChatRequest) -> &str {
    let prompt = &req.messages[0].content;
    prompt.split_once("\nSources:\n").map_or("", |(_, s)| s)
}

/// Customer tags "Cust-NN" present in the sources part, in order, without repeats.
fn customers_in(req: &ChatRequest) -> Vec<String> {
    let text = sources_part(req);
    let mut out: Vec<String> = Vec::new();
    for (i, _) in text.match_indices("Cust-") {
        let tag: String = text[i..].chars().take(7).collect();
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

/// A reply with one Company and one claim per customer, plus Acme in every window.
fn customer_reply(req: &ChatRequest) -> Value {
    let customers = customers_in(req);
    let mut entities =
        vec![json!({ "ref": "acme", "type": "Company", "name": "Acme", "props": {} })];
    let mut claims = Vec::new();
    for c in &customers {
        entities.push(json!({ "ref": c, "type": "Company", "name": c, "props": {} }));
        claims.push(json!({
            "subject": c, "predicate": "payment_terms", "object_ref": null,
            "object_value": "net 30", "statement": format!("{c} pays net 30."),
            "kind": "fact", "source": 1
        }));
    }
    json!({ "entities": entities, "claims": claims, "questions": [] })
}

fn fifteen_customers() -> String {
    (1..=15)
        .map(|i| {
            format!(
                "Cust-{i:02} pays within thirty days of the invoice date. {}",
                "Their account is handled by the regional sales team and reviewed every quarter. "
                    .repeat(3)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[tokio::test]
async fn ingest_windows_fifteen_customers_over_several_requests() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(customer_reply(req)),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let text = fifteen_customers();
    assert!(text.chars().count() > 3_600);
    let src = w.source(&text).await;
    let out = w.extract(src).await.unwrap();

    let prompts = w.extraction_prompts();
    assert!(prompts.len() >= 3, "{} requests", prompts.len());
    for req in w
        .model
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Extraction)
    {
        assert!(sources_part(req).chars().count() < 2_100);
        assert_eq!(req.max_tokens, 8_000);
    }
    // One commit per window, in order.
    assert_eq!(out.commits.len(), prompts.len());
    assert_eq!(out.commit.as_ref(), out.commits.last());

    // All fifteen customers and their claims; Acme (named in every window) is one node.
    let names = w.names("Company").await;
    assert_eq!(names.len(), 16, "{names:?}");
    assert_eq!(out.entities_created.len(), 16);
    assert_eq!(out.claims.len(), 15);
    assert_eq!(w.claims().await.len(), 15);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);

    // Later requests tell the model which entities are already known.
    assert!(!prompts[0].contains("Already known"));
    assert!(prompts[1].contains("- Company: Acme"));
    assert!(prompts[1].contains("- Company: Cust-01"));
    assert!(prompts[1].contains("part 2 of"));
}

#[tokio::test]
async fn ingest_windows_short_sources_share_one_request() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({ "entities": [], "claims": [], "questions": [] })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let a = w.source("Cust-01 pays net 30.").await;
    let b = w.source("Cust-02 pays net 45.").await;
    w.extractor()
        .extract(&w.sys(), &BranchName::main(), &[a, b], Cause::Human, ts())
        .await
        .unwrap();
    let prompts = w.extraction_prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("[1] (language: en, author: Ada)"));
    assert!(prompts[0].contains("[2] (language: en, author: Ada)"));
}

#[tokio::test]
async fn ingest_windows_truncated_window_is_split_and_both_halves_land() {
    // Six short customers fit one window; a reply for more than three is "too long".
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction if customers_in(req).len() > 3 => Err(ModelError::Truncated {
            purpose: req.purpose,
            max_tokens: req.max_tokens,
        }),
        Purpose::Extraction => Ok(customer_reply(req)),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let text = (1..=6)
        .map(|i| format!("Cust-{i:02} pays net 30."))
        .collect::<Vec<_>>()
        .join(" ");
    let src = w.source(&text).await;
    let out = w.extract(src).await.unwrap();

    // 1 truncated request, then two halves.
    assert_eq!(w.extraction_prompts().len(), 3);
    assert_eq!(out.claims.len(), 6);
    assert_eq!(w.names("Company").await.len(), 7);
    assert_eq!(out.commits.len(), 2);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
}

#[tokio::test]
async fn ingest_windows_single_sentence_that_still_truncates_is_skipped() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction if sources_part(req).contains("Cust-02") => {
            Err(ModelError::Truncated {
                purpose: req.purpose,
                max_tokens: req.max_tokens,
            })
        }
        Purpose::Extraction => Ok(customer_reply(req)),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let src = w
        .source("Cust-01 pays net 30. Cust-02 pays net 45. Cust-03 pays net 60.")
        .await;
    let out = w.extract(src).await.unwrap();
    let names = w.names("Company").await;
    assert!(
        names.contains("Cust-01") && names.contains("Cust-03"),
        "{names:?}"
    );
    assert!(!names.contains("Cust-02"));
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    assert!(out.skipped[0].contains("too long"), "{:?}", out.skipped);
}

#[tokio::test]
async fn ingest_windows_failure_keeps_earlier_windows_and_retry_converges() {
    let failing = Arc::new(AtomicBool::new(true));
    let flag = failing.clone();
    let w = world(Arc::new(move |req| match req.purpose {
        Purpose::Extraction
            if flag.load(Ordering::SeqCst) && sources_part(req).contains("Cust-12") =>
        {
            Err(ModelError::Scripted("provider down".to_owned()))
        }
        Purpose::Extraction => Ok(customer_reply(req)),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let src = w.source(&fifteen_customers()).await;

    let err = w.extract(src).await.unwrap_err();
    assert!(
        matches!(err, IngestError::Model(ModelError::Scripted(_))),
        "{err:?}"
    );
    let before = w.names("Company").await;
    assert!(
        before.contains("Cust-01") && before.contains("Acme"),
        "{before:?}"
    );
    assert!(!before.contains("Cust-15"), "{before:?}");
    let claims_before = w.claims().await.len();
    assert!(claims_before > 0 && claims_before < 15);

    failing.store(false, Ordering::SeqCst);
    let out = w.extract(src).await.unwrap();
    assert_eq!(w.names("Company").await.len(), 16);
    assert_eq!(w.claims().await.len(), 15, "no duplicate claims");
    // All fifteen claims are reported, the early ones as corroboration of existing ones.
    assert_eq!(out.claims.len(), 15);
    assert_eq!(out.entities_created.len(), 16 - before.len());
}

fn derived_reply() -> Value {
    json!({
        "entities": [
            { "ref": "m", "type": "Company", "name": "Meridian Foods", "props": {} },
            { "ref": "t", "type": "Topic", "name": "Meridian Foods payment terms", "props": {} },
            { "ref": "c", "type": "Company", "name": "Meridian Foods Contract", "props": {} },
            { "ref": "k", "type": "Contract", "name": "Meridian Foods Contract", "props": {} },
            { "ref": "x", "type": "Company", "name": "Meridian Foodstuffs", "props": {} }
        ],
        "claims": [
            { "subject": "t", "predicate": "payment_terms", "object_ref": null,
              "object_value": "net 30", "statement": "Meridian Foods pays net 30.",
              "kind": "fact", "source": 1 },
            { "subject": "c", "predicate": "term", "object_ref": null,
              "object_value": "two years", "statement": "The contract runs two years.",
              "kind": "fact", "source": 1 }
        ],
        "questions": []
    })
}

#[tokio::test]
async fn ingest_windows_derived_entities_become_claims_about_the_base() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(derived_reply()),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let src = w
        .source("Meridian Foods pays net 30 under a two-year contract.")
        .await;
    let out = w.extract(src).await.unwrap();

    // The Topic and the same-type "... Contract" are dropped; a different type with its own
    // ontology type (Contract) is kept, and so is an unrelated near-name.
    assert_eq!(
        w.names("Company").await,
        BTreeSet::from([
            "Meridian Foods".to_owned(),
            "Meridian Foodstuffs".to_owned()
        ])
    );
    assert_eq!(
        w.names("Contract").await,
        BTreeSet::from(["Meridian Foods Contract".to_owned()])
    );
    assert!(w.names("Topic").await.is_empty());

    let base = w
        .store()
        .nodes_by_type(&w.sys(), &Ref::main(), &TypeName::new("Company"))
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.props.get("name") == Some(&json!("Meridian Foods")))
        .unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 2);
    assert!(claims.iter().all(|c| c.value.subject == base.id));
    assert_eq!(
        out.skipped.iter().filter(|s| s.contains("derived")).count(),
        2,
        "{:?}",
        out.skipped
    );
}

#[tokio::test]
async fn ingest_windows_derived_entity_of_an_existing_node_is_repointed() {
    let queue: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![
        json!({
            "entities": [{ "ref": "m", "type": "Company", "name": "Meridian Foods", "props": {} }],
            "claims": [], "questions": []
        }),
        json!({
            "entities": [
                { "ref": "t", "type": "Topic", "name": "meridian foods payment terms", "props": {} }
            ],
            "claims": [
                { "subject": "t", "predicate": "payment_terms", "object_ref": null,
                  "object_value": "net 30", "statement": "Meridian Foods pays net 30.",
                  "kind": "fact", "source": 1 }
            ],
            "questions": []
        }),
    ]));
    let q = queue.clone();
    let w = world(Arc::new(move |_| Ok(q.lock().unwrap().remove(0)))).await;
    let s1 = w.source("Meridian Foods is a customer.").await;
    w.extract(s1).await.unwrap();
    let s2 = w.source("Their payment terms are net 30.").await;
    let out = w.extract(s2).await.unwrap();

    assert!(w.names("Topic").await.is_empty());
    assert_eq!(w.names("Company").await.len(), 1);
    assert_eq!(out.claims.len(), 1);
    let claim = w.claims().await.pop().unwrap();
    let subject = w
        .store()
        .get_node(&w.sys(), &Ref::main(), claim.value.subject)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(subject.props.get("name"), Some(&json!("Meridian Foods")));
}
