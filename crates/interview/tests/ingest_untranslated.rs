//! Spec 0059: a claim statement that keeps a word of its non-English source is sent back once
//! for rewording. Shapes captured from gpt-5.4-mini on `multilingual_mixed` ("Tailspin Toys'
//! payment terms are 60 días.").
#![allow(clippy::unwrap_used)]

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

    #[allow(dead_code)]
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

    async fn source(&self, text: &str, language: &str) -> SourceId {
        self.source_by(self.author, text, language).await
    }

    async fn source_by(&self, author: PersonId, text: &str, language: &str) -> SourceId {
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: language.to_owned(),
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
        types: vec![type_def("Company")],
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

const SPANISH: &str = "El plazo de pago de Tailspin Toys es de 60 días.";

fn extraction(statement: &str) -> Value {
    json!({
        "entities": [{ "ref": "c1", "type": "Company", "name": "Tailspin Toys", "props": {} }],
        "claims": [{ "subject": "c1", "predicate": "payment_terms", "object_ref": null,
                    "object_value": "60 días", "statement": statement, "kind": "fact",
                    "source": 1 }],
        "questions": []
    })
}

/// Extraction replies in order; a request whose system prompt is the rewording one gets
/// `reword` (an error when `None`). Returns the world and how many requests were made.
async fn run(
    first: &'static str,
    reword: Option<&'static str>,
    language: &str,
) -> (Vec<String>, usize, Vec<String>) {
    let w = world(Arc::new(move |req| {
        if req
            .system
            .as_deref()
            .is_some_and(|s| s.contains("put statements into English"))
        {
            return match reword {
                Some(r) => Ok(json!({ "statements": [{ "index": 0, "statement": r }] })),
                None => Err(ModelError::Scripted("reword fails".into())),
            };
        }
        Ok(extraction(first))
    }))
    .await;
    let s = w.source(SPANISH, language).await;
    w.extract(s).await.unwrap();
    let statements = w
        .claims()
        .await
        .into_iter()
        .map(|c| c.value.statement)
        .collect();
    let prompts = w.extraction_prompts();
    let n = prompts.len();
    (statements, n, prompts)
}

#[tokio::test]
async fn a_statement_with_a_word_of_the_source_is_reworded_once() {
    let (statements, n, prompts) = run(
        "Tailspin Toys' payment terms are 60 días.",
        Some("Tailspin Toys' payment terms are 60 days."),
        "es",
    )
    .await;
    assert_eq!(statements, ["Tailspin Toys' payment terms are 60 days."]);
    assert_eq!(n, 2);
    assert!(
        prompts[1].contains("[0] Tailspin Toys' payment terms are 60 días.")
            && prompts[1].contains("días")
    );
}

#[tokio::test]
async fn a_second_attempt_that_still_has_the_word_is_stored_and_not_retried() {
    let (statements, n, _) = run(
        "Tailspin Toys' payment terms are 60 días.",
        Some("Tailspin Toys has a payment term of 60 días."),
        "es",
    )
    .await;
    assert_eq!(statements, ["Tailspin Toys has a payment term of 60 días."]);
    assert_eq!(n, 2, "sent back once");
}

#[tokio::test]
async fn a_failed_rewording_keeps_the_claim_as_extracted() {
    let (statements, n, _) = run("Tailspin Toys' payment terms are 60 días.", None, "es").await;
    assert_eq!(statements, ["Tailspin Toys' payment terms are 60 días."]);
    assert_eq!(n, 2);
}

#[tokio::test]
async fn english_statements_and_english_sources_are_not_sent_back() {
    for (first, language) in [
        ("Tailspin Toys' payment terms are 60 days.", "es"),
        ("Tailspin Toys' payment terms are 60 días.", "en"),
    ] {
        let (statements, n, _) = run(first, Some("never used"), language).await;
        assert_eq!(statements, [first]);
        assert_eq!(n, 1, "{first} ({language})");
    }
}
