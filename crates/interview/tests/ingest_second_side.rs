//! Spec 0055: what a real model returned for two people disagreeing about one attribute, as
//! scripted replies. A second side must never be lost at ingest: not to the derived-entity
//! rule plus duplicate corroboration, and not to a correction by another voice.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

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

    async fn person(&self, name: &str) -> PersonId {
        let p = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: None,
            locale: None,
        };
        let id = p.id;
        let admin = TenantCtx::new(
            self.tenant,
            Region::new("us-east"),
            Actor::Person(self.author),
        );
        self.graph
            .add_person(&admin, p, &["member"], &[])
            .await
            .unwrap();
        id
    }

    async fn source(&self, text: &str) -> SourceId {
        self.source_by(self.author, text).await
    }

    async fn source_by(&self, author: PersonId, text: &str) -> SourceId {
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

fn filler() -> String {
    "The account is reviewed every quarter by the regional team. ".repeat(32)
}

fn initech_claim(source_no: i64, statement: &str) -> Value {
    // Shape captured from gpt-5.4-mini (diag 2026-12-03): a derived "Initech payment terms"
    // entity (e2) used as the object of a relation claim next to the plain value claim.
    json!({ "subject": "e1", "predicate": "has_contract_term", "object_ref": "e2",
            "object_value": null, "statement": statement,
            "kind": "fact", "source": source_no })
}

/// What the real model returned for "Tom from sales says Initech's payment terms are net 60".
fn derived_term_reply(value: &str, statement: &str) -> Value {
    json!({
        "entities": [
            { "ref": "e1", "type": "Company", "name": "Initech", "props": {} },
            { "ref": "e2", "type": "Contract", "name": "Initech payment terms",
              "props": { "term_kind": "payment terms", "value": value } }
        ],
        "claims": [initech_claim(1, statement)],
        "questions": []
    })
}

#[tokio::test]
async fn ingest_second_side_through_a_derived_entity_is_its_own_claim() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => {
            let prompt = &req.messages[0].content;
            if prompt.contains("net 30") {
                Ok(derived_term_reply(
                    "net 30",
                    "Initech has a payment terms contract term of net 30, according to Maria.",
                ))
            } else {
                Ok(derived_term_reply(
                    "net 60",
                    "Initech has a payment terms contract term of net 60, according to Tom.",
                ))
            }
        }
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w
        .source("Maria says Initech's payment terms are net 30.")
        .await;
    let s2 = w
        .source("Tom says Initech's payment terms are net 60.")
        .await;
    w.extract(s1).await.unwrap();
    let out = w.extract(s2).await.unwrap();

    let claims = w.claims().await;
    let statements: Vec<&str> = claims.iter().map(|c| c.value.statement.as_str()).collect();
    assert_eq!(claims.len(), 2, "both sides are stored: {statements:?}");
    for c in &claims {
        assert!(
            matches!(&c.value.object, ClaimObject::Value(_)),
            "an object that is the subject itself is kept as a value: {:?}",
            c.value
        );
    }
    let values: BTreeSet<String> = claims
        .iter()
        .filter_map(|c| match &c.value.object {
            ClaimObject::Value(v) => v.as_str().map(str::to_owned),
            ClaimObject::Node(_) => None,
        })
        .collect();
    assert_eq!(
        values,
        BTreeSet::from(["net 30".to_owned(), "net 60".to_owned()])
    );
    // The second source is not recorded as a source of the first claim.
    let first = claims
        .iter()
        .find(|c| c.value.statement.contains("net 30"))
        .unwrap();
    let derived = w
        .store()
        .edges_from(
            &w.sys(),
            &Ref::main(),
            first.value.id.into(),
            Some(DERIVED_FROM),
        )
        .await
        .unwrap();
    assert_eq!(derived.len(), 1, "{derived:?}");
    assert_eq!(out.claims.len(), 1);
}

#[tokio::test]
async fn ingest_a_derived_entity_restating_a_plain_value_adds_no_second_claim() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({
            "entities": [
                { "ref": "e1", "type": "Company", "name": "Initech", "props": {} },
                { "ref": "e2", "type": "Contract", "name": "Initech payment terms",
                  "props": { "value": "net 45" } }
            ],
            "claims": [
                { "subject": "e1", "predicate": "has_contract_term", "object_ref": "e2",
                  "object_value": null,
                  "statement": "Initech has a payment terms contract term of net 45.",
                  "kind": "fact", "source": 1 },
                { "subject": "e1", "predicate": "payment_terms", "object_ref": null,
                  "object_value": "net 45", "statement": "Initech's payment terms are net 45.",
                  "kind": "fact", "source": 1 }
            ],
            "questions": []
        })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w
        .source("Priya says Initech's payment terms are net 45.")
        .await;
    let out = w.extract(s1).await.unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1, "{:?}", out.skipped);
    assert_eq!(claims[0].value.predicate, "payment_terms");
    assert!(out.skipped.iter().any(|s| s.contains("restates")));
}

#[tokio::test]
async fn ingest_a_statement_never_keeps_a_local_reference() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({
            "entities": [
                { "ref": "e1", "type": "Company", "name": "Wingtip Toys", "props": {} },
                { "ref": "e2", "type": "Contract", "name": "Wingtip Toys payment terms",
                  "props": { "value": "net 30" } }
            ],
            "claims": [
                { "subject": "e1", "predicate": "has_contract_term", "object_ref": "e2",
                  "object_value": null, "statement": "Wingtip Toys has contract term e2.",
                  "kind": "fact", "source": 1 }
            ],
            "questions": []
        })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w.source("Wingtip Toys pays net 30.").await;
    w.extract(s1).await.unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1);
    assert_eq!(
        claims[0].value.statement,
        "Wingtip Toys has contract term net 30."
    );
}

#[tokio::test]
async fn ingest_statements_of_absence_are_not_claims() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({
            "entities": [{ "ref": "a", "type": "Company", "name": "Fabrikam", "props": {} }],
            "claims": [
                { "subject": "a", "predicate": "renewal_status", "object_ref": null,
                  "object_value": "not stated",
                  "statement": "Fabrikam's renewal status is not stated in the source.",
                  "kind": "fact", "source": 1 },
                { "subject": "a", "predicate": "renewal_status", "object_ref": null,
                  "object_value": "unknown",
                  "statement": "No renewal status for Fabrikam is stated in the source.",
                  "kind": "fact", "source": 1 },
                { "subject": "a", "predicate": "payment_terms", "object_ref": null,
                  "object_value": "net 60", "statement": "Fabrikam's payment terms are net 60.",
                  "kind": "fact", "source": 1 }
            ],
            "questions": []
        })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w.source("Fabrikam payment terms are net 60.").await;
    let out = w.extract(s1).await.unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1, "{:?}", out.skipped);
    assert_eq!(
        claims[0].value.statement,
        "Fabrikam's payment terms are net 60."
    );
}

/// Two windows of one extraction: the first states net 30, the second (another voice) net 60
/// and, as the small model did, calls itself a correction of the listed claim.
async fn disagreement(
    second_is_another_person: bool,
    second_statement: &'static str,
) -> (World, ko_interview::Extracted) {
    let w = world(Arc::new(move |req| match req.purpose {
        Purpose::Extraction => {
            let prompt = &req.messages[0].content;
            if prompt.contains("net 60 for Acme") {
                Ok(json!({
                    "entities": [{ "ref": "a", "type": "Company", "name": "Acme", "props": {} }],
                    "claims": [
                        { "subject": "a", "predicate": "payment_terms", "object_ref": null,
                          "object_value": "net 60", "statement": second_statement,
                          "kind": "fact", "source": 2, "supersedes": 1 }
                    ],
                    "questions": []
                }))
            } else {
                Ok(json!({
                    "entities": [{ "ref": "a", "type": "Company", "name": "Acme", "props": {} }],
                    "claims": [
                        { "subject": "a", "predicate": "payment_terms", "object_ref": null,
                          "object_value": "net 30",
                          "statement": "Acme's payment terms are net 30, according to Maria.",
                          "kind": "fact", "source": 1 }
                    ],
                    "questions": []
                }))
            }
        }
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let a = w.author;
    let b = if second_is_another_person {
        w.person("Tom").await
    } else {
        w.author
    };
    let s1 = w
        .source_by(a, &format!("Maria says net 30 for Acme. {}", filler()))
        .await;
    let s2 = w.source_by(b, "Tom says net 60 for Acme.").await;
    let out = w
        .extractor()
        .extract(&w.sys(), &BranchName::main(), &[s1, s2], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(w.extraction_prompts().len(), 2);
    (w, out)
}

#[tokio::test]
async fn ingest_another_persons_contradiction_is_never_a_correction() {
    let (w, out) = disagreement(true, "Acme's payment terms are net 60, according to Tom.").await;
    assert!(out.superseded.is_empty(), "{:?}", out.skipped);
    let claims = w.claims().await;
    assert_eq!(claims.len(), 2);
    assert!(claims.iter().all(|c| c.value.status == ClaimStatus::Active));
    assert!(out.skipped.iter().any(|s| s.contains("another person")));
}

#[tokio::test]
async fn ingest_a_different_attributed_voice_is_never_a_correction() {
    // One account relays two people: the same author, but not the same speaker.
    let (w, out) = disagreement(
        false,
        "Acme's payment terms are net 60, according to Tom from sales.",
    )
    .await;
    assert!(out.superseded.is_empty(), "{:?}", out.skipped);
    let claims = w.claims().await;
    assert_eq!(claims.len(), 2);
    assert!(claims.iter().all(|c| c.value.status == ClaimStatus::Active));
}

#[tokio::test]
async fn ingest_the_same_voice_still_corrects_itself() {
    let (w, out) = disagreement(
        false,
        "Acme's payment terms are net 60, according to Maria.",
    )
    .await;
    assert_eq!(out.superseded.len(), 1, "{:?}", out.skipped);
    let claims = w.claims().await;
    let old = claims
        .iter()
        .find(|c| c.value.statement.contains("net 30"))
        .unwrap();
    assert_eq!(old.value.status, ClaimStatus::Superseded);
}

#[tokio::test]
async fn ingest_prompt_says_listed_claims_never_reduce_what_is_extracted() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({
            "entities": [{ "ref": "a", "type": "Company", "name": "Acme", "props": {} }],
            "claims": [], "questions": []
        })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w.source("Acme pays net 30.").await;
    w.extract(s1).await.unwrap();
    let system = w.model.requests()[0].system.clone().unwrap_or_default();
    for rule in [
        "A statement by a different person or document than the listed claim's is never a correction",
        "record every statement of the sources",
        "never write a local reference",
        "every checkable statement of a source is a claim",
        "never record that something is missing",
    ] {
        assert!(system.contains(rule), "missing {rule:?}: {system}");
    }
}

#[tokio::test]
async fn ingest_a_claim_that_names_its_entity_instead_of_its_reference_is_about_that_entity() {
    // Captured from gpt-5.4-mini: entities c1.., claims with "subject": "Tailwind Traders". Each
    // such claim used to hang off a new Topic of the same name, and the next window was then
    // shown "Topic: Tailwind Traders" and typed its new customers as Topics too.
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({
            "entities": [
                { "ref": "c1", "type": "Company", "name": "Tailwind Traders", "props": {} },
                { "ref": "c2", "type": "Company", "name": "Tailwind Foods", "props": {} }
            ],
            "claims": [
                { "subject": "Tailwind Traders", "predicate": "payment_terms",
                  "object_ref": null, "object_value": "net 30",
                  "statement": "Tailwind Traders has payment terms of net 30.",
                  "kind": "fact", "source": 1 },
                { "subject": "tailwind foods", "predicate": "payment_terms",
                  "object_ref": null, "object_value": "net 45",
                  "statement": "Tailwind Foods has payment terms of net 45.",
                  "kind": "fact", "source": 1 }
            ],
            "questions": []
        })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w
        .source("Tailwind Traders net 30. Tailwind Foods net 45.")
        .await;
    let out = w.extract(s1).await.unwrap();
    let store = w.store();
    let topics = store
        .nodes_by_type(&w.sys(), &Ref::main(), &TypeName::new("Topic"))
        .await
        .unwrap();
    assert!(topics.is_empty(), "{topics:?} {:?}", out.skipped);
    let companies = store
        .nodes_by_type(&w.sys(), &Ref::main(), &TypeName::new("Company"))
        .await
        .unwrap();
    assert_eq!(companies.len(), 2);
    let claims = w.claims().await;
    assert_eq!(claims.len(), 2);
    assert!(
        claims
            .iter()
            .all(|c| companies.iter().any(|n| n.id == c.value.subject))
    );
}

// ---- a speaker's own correction inside one request (spec 0057) ----

/// What gpt-5.4-mini returned for "renewed in Q2" and, ten replies later, "Correction: it
/// happened in Q3, not Q2" (diag 2026-12-03): both claims, the first as claim 4 of the reply,
/// the second quoting it in `corrects`.
const Q2: &str = "Meridian Foods renewed its contract in Q2 this year.";

fn renewal_reply(corrects: Option<&str>, second_statement: &'static str) -> Value {
    json!({
        "entities": [
            { "ref": "c1", "type": "Company", "name": "Meridian Foods", "props": {} },
            { "ref": "c2", "type": "Company", "name": "Pinecrest Hotels", "props": {} }
        ],
        "claims": [
            { "subject": "c1", "predicate": "payment_terms", "object_ref": null,
              "object_value": "net 45", "statement": "Meridian Foods has payment terms of net 45.",
              "kind": "fact", "source": 1, "supersedes": null },
            { "subject": "c1", "predicate": "renewal_date", "object_ref": null,
              "object_value": "2026-07-01",
              "statement": "Meridian Foods renewed its contract in Q2 this year.",
              "kind": "fact", "source": 1, "supersedes": null },
            { "subject": "c2", "predicate": "rebate", "object_ref": null,
              "object_value": "4 percent",
              "statement": "Pinecrest Hotels gets a 4 percent rebate.",
              "kind": "fact", "source": 1, "supersedes": null },
            { "subject": "c1", "predicate": "renewal_quarter", "object_ref": null,
              "object_value": "Q3", "statement": second_statement,
              "kind": "fact", "source": 2, "supersedes": null, "corrects": corrects }
        ],
        "questions": []
    })
}

async fn renewal(
    corrects: Option<&'static str>,
    second_statement: &'static str,
    second_is_another_person: bool,
) -> (World, ko_interview::Extracted) {
    let w = world(Arc::new(move |req| match req.purpose {
        Purpose::Extraction => Ok(renewal_reply(corrects, second_statement)),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let second = if second_is_another_person {
        w.person("Tom").await
    } else {
        w.author
    };
    let s1 = w
        .source_by(
            w.author,
            "Meridian Foods pays net 45 and renewed in Q2. Pinecrest Hotels gets 4 percent.",
        )
        .await;
    let s2 = w
        .source_by(
            second,
            "Correction to what I said about the Meridian Foods renewal: it happened in Q3, not Q2.",
        )
        .await;
    let out = w
        .extractor()
        .extract(&w.sys(), &BranchName::main(), &[s1, s2], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(w.extraction_prompts().len(), 1);
    (w, out)
}

fn status_of(claims: &[Record<Claim>], text: &str) -> ClaimStatus {
    claims
        .iter()
        .find(|c| c.value.statement.contains(text))
        .unwrap_or_else(|| panic!("no claim with {text:?}"))
        .value
        .status
        .clone()
}

#[tokio::test]
async fn ingest_a_correction_inside_one_reply_supersedes_the_earlier_claim() {
    let (w, out) = renewal(
        Some(Q2),
        "Meridian Foods renewed its contract in Q3, not Q2.",
        false,
    )
    .await;
    let claims = w.claims().await;
    assert_eq!(claims.len(), 4, "{:?}", out.skipped);
    assert_eq!(
        status_of(&claims, "renewed its contract in Q2"),
        ClaimStatus::Superseded
    );
    assert_eq!(status_of(&claims, "in Q3"), ClaimStatus::Active);
    // Everything else about the entity is untouched.
    assert_eq!(status_of(&claims, "net 45"), ClaimStatus::Active);
    assert_eq!(status_of(&claims, "4 percent"), ClaimStatus::Active);
    assert_eq!(out.superseded.len(), 1);
    let q3 = claims
        .iter()
        .find(|c| c.value.statement.contains("in Q3"))
        .unwrap();
    let edges = w
        .store()
        .edges_from(&w.sys(), &Ref::main(), q3.value.id.into(), Some(SUPERSEDES))
        .await
        .unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(out.superseded[0], ClaimId::from(edges[0].to));
}

#[tokio::test]
async fn ingest_another_persons_correction_inside_one_reply_is_not_one() {
    let (w, out) = renewal(
        Some(Q2),
        "Meridian Foods renewed its contract in Q3, not Q2.",
        true,
    )
    .await;
    let claims = w.claims().await;
    assert_eq!(claims.len(), 4);
    assert!(claims.iter().all(|c| c.value.status == ClaimStatus::Active));
    assert!(out.superseded.is_empty());
}

#[tokio::test]
async fn ingest_a_correction_by_another_attributed_voice_inside_one_reply_is_not_one() {
    let (w, out) = renewal(
        Some(Q2),
        "Meridian Foods renewed its contract in Q3, according to Tom from sales.",
        false,
    )
    .await;
    // The correction relays someone else ("according to Tom") while the earlier claim is
    // the speaker's own words: another voice, so not a correction.
    assert!(out.superseded.is_empty());
    let claims = w.claims().await;
    assert!(claims.iter().all(|c| c.value.status == ClaimStatus::Active));
}

#[tokio::test]
async fn ingest_a_correction_attributed_to_the_speaker_themselves_is_their_own_voice() {
    // What glm-5.4 wrote on 2026-12-03: the correcting claim names its own speaker.
    let (w, out) = renewal(
        Some(Q2),
        "Meridian Foods renewed its contract in Q3, according to Ada's correction of her earlier statement.",
        false,
    )
    .await;
    assert_eq!(out.superseded.len(), 1, "{:?}", out.skipped);
    let claims = w.claims().await;
    assert_eq!(
        status_of(&claims, "renewed its contract in Q2"),
        ClaimStatus::Superseded
    );
}

#[tokio::test]
async fn ingest_a_correction_that_points_at_the_wrong_claim_is_ignored() {
    // A claim about another entity, the correction itself, a statement nobody made, a
    // statement of the right entity that is not the one earlier, an empty string: none of
    // them changes any status.
    for corrects in [
        "Pinecrest Hotels gets a 4 percent rebate.",
        "Meridian Foods renewed its contract in Q3, not Q2.",
        "Meridian Foods renewed in 2019.",
        "Meridian Foods has payment terms of net 45.x",
        "",
    ] {
        let (w, out) = renewal(
            Some(corrects),
            "Meridian Foods renewed its contract in Q3, not Q2.",
            false,
        )
        .await;
        let claims = w.claims().await;
        assert_eq!(claims.len(), 4);
        let superseded = claims
            .iter()
            .filter(|c| c.value.status != ClaimStatus::Active)
            .count();
        // Only the quote that is exactly an earlier claim of the same entity holds; the
        // payment-terms case is that, apart from a stray letter, and does not.
        assert_eq!(superseded, 0, "corrects {corrects:?}");
        assert!(out.superseded.is_empty(), "corrects {corrects:?}");
    }
}

#[tokio::test]
async fn ingest_a_quote_is_compared_without_case_spacing_and_punctuation() {
    let (w, out) = renewal(
        Some("meridian foods renewed its contract in q2 this year"),
        "Meridian Foods renewed its contract in Q3, not Q2.",
        false,
    )
    .await;
    assert_eq!(out.superseded.len(), 1);
    assert_eq!(
        status_of(&w.claims().await, "renewed its contract in Q2"),
        ClaimStatus::Superseded
    );
}

#[tokio::test]
async fn ingest_without_a_declared_correction_nothing_is_guessed() {
    // The words of the second statement say it corrects the first; the reply does not.
    let (w, out) = renewal(
        None,
        "Meridian Foods renewed its contract in Q3, not Q2.",
        false,
    )
    .await;
    let claims = w.claims().await;
    assert!(claims.iter().all(|c| c.value.status == ClaimStatus::Active));
    assert!(out.superseded.is_empty());
}

#[tokio::test]
async fn ingest_prompt_describes_an_in_reply_correction() {
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Ok(json!({ "entities": [], "claims": [], "questions": [] })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s1 = w.source("Acme pays net 30.").await;
    w.extract(s1).await.unwrap();
    let system = w.model.requests()[0].system.clone().unwrap_or_default();
    assert!(
        system.contains("give the correcting claim `corrects`"),
        "{system}"
    );
    assert!(
        system.contains("never for a claim of your own reply"),
        "{system}"
    );
}
