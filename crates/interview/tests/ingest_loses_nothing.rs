//! Spec 0060: extraction that loses nothing. A cut reply is split and every claim lands once, a
//! name in a claim resolves to the entity of the reply or the store, a claim whose object does
//! not resolve is kept, and every item the model sent is stored or has a reason.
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

    #[allow(dead_code)]
    fn extraction_prompts(&self) -> Vec<String> {
        self.model
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Extraction)
            .map(|r| r.messages[0].content.clone())
            .collect()
    }

    #[allow(dead_code)]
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
        types: vec![type_def("Company"), type_def("Depot")],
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

fn entity(r: &str, ty: &str, name: &str) -> Value {
    json!({ "ref": r, "type": ty, "name": name, "props": {} })
}

fn claim(subject: &str, object_ref: Option<&str>, statement: &str) -> Value {
    json!({
        "subject": subject, "predicate": "served_from", "object_ref": object_ref,
        "object_value": null, "statement": statement, "kind": "fact", "source": 1
    })
}

fn value_claim(subject: &str, statement: &str) -> Value {
    json!({
        "subject": subject, "predicate": "payment_terms", "object_ref": null,
        "object_value": "net 30", "statement": statement, "kind": "fact", "source": 1
    })
}

fn scripted(replies: Vec<Value>) -> Arc<Handler> {
    let queue = std::sync::Mutex::new(
        replies
            .into_iter()
            .collect::<std::collections::VecDeque<_>>(),
    );
    Arc::new(move |req| match req.purpose {
        Purpose::Extraction => Ok(queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| json!({ "entities": [], "claims": [], "questions": [] }))),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    })
}

async fn names_of(w: &World, ty: &str) -> Vec<String> {
    let mut v: Vec<String> = w
        .store()
        .nodes_by_type(&w.sys(), &Ref::main(), &TypeName::new(ty))
        .await
        .unwrap()
        .iter()
        .filter_map(|n| n.props["name"].as_str().map(str::to_owned))
        .collect();
    v.sort();
    v
}

async fn node_name(w: &World, id: NodeId) -> String {
    w.store()
        .get_node(&w.sys(), &Ref::main(), id)
        .await
        .unwrap()
        .and_then(|n| n.props["name"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

const FIFTEEN: [&str; 15] = [
    "Tailwind Traders",
    "Tailwind Foods",
    "Tailwind Logistics",
    "Bluebird Bakery",
    "Bluebird Bank",
    "Bluebird Bikes",
    "Maple Leaf Foods",
    "Maple Leaf Farms",
    "Maple Leaf Paper",
    "Granite Peak Mining",
    "Granite Peak Outfitters",
    "Redwood Trading",
    "Redwood Timber",
    "Redwood Telecom",
    "Silverline Foods",
];

// ---- fault 2: every declared entity is stored or has a reason ---------------------------

#[tokio::test]
async fn the_fifteen_customers_are_fifteen_entities_in_one_reply() {
    let entities: Vec<Value> = FIFTEEN
        .iter()
        .enumerate()
        .map(|(i, n)| entity(&format!("c{i}"), "Company", n))
        .collect();
    let claims: Vec<Value> = FIFTEEN
        .iter()
        .enumerate()
        .map(|(i, n)| {
            value_claim(
                &format!("c{i}"),
                &format!("{n} has payment terms of net 30."),
            )
        })
        .collect();
    let w = world(scripted(vec![
        json!({ "entities": entities, "claims": claims, "questions": [] }),
    ]))
    .await;
    let s = w.source("Fifteen customers.").await;
    let out = w.extract(s).await.unwrap();
    let mut want: Vec<String> = FIFTEEN.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(names_of(&w, "Company").await, want);
    assert_eq!(out.entities_created.len(), 15);
    assert_eq!(out.claims.len(), 15);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
}

#[tokio::test]
async fn the_redwood_names_stay_three_entities_whatever_the_order_and_the_window() {
    let orders: [[&str; 3]; 3] = [
        ["Redwood Trading", "Redwood Timber", "Redwood Telecom"],
        ["Redwood Telecom", "Redwood Timber", "Redwood Trading"],
        ["Redwood Timber", "Redwood Telecom", "Redwood Trading"],
    ];
    for order in orders {
        // One reply.
        let one = order
            .iter()
            .enumerate()
            .map(|(i, n)| entity(&format!("e{i}"), "Company", n))
            .collect();
        let w = world(scripted(vec![reply(one)])).await;
        let s = w.source("Three customers.").await;
        let out = w.extract(s).await.unwrap();
        assert_eq!(names_of(&w, "Company").await.len(), 3, "{order:?}");
        assert!(out.skipped.is_empty(), "{order:?}: {:?}", out.skipped);
        // One per reply, the same reference each time.
        let replies = order
            .iter()
            .map(|n| reply(vec![entity("e1", "Company", n)]))
            .collect();
        let w = world(scripted(replies)).await;
        for i in 0..3 {
            let s = w.source(&format!("Source number {i}.")).await;
            let out = w.extract(s).await.unwrap();
            assert!(out.skipped.is_empty(), "{order:?}: {:?}", out.skipped);
        }
        assert_eq!(names_of(&w, "Company").await.len(), 3, "{order:?}");
    }
}

fn reply(entities: Vec<Value>) -> Value {
    json!({ "entities": entities, "claims": [], "questions": [] })
}

#[tokio::test]
async fn a_claim_that_restates_a_stored_one_says_so() {
    let w = world(scripted(vec![
        json!({ "entities": [entity("c", "Company", "Acme")],
                "claims": [value_claim("c", "Acme has payment terms of net 30.")],
                "questions": [] }),
        json!({ "entities": [entity("c", "Company", "Acme")],
                "claims": [value_claim("c", "Acme has payment terms of net 30.")],
                "questions": [] }),
    ]))
    .await;
    let first = w.source("Acme pays net 30.").await;
    let out = w.extract(first).await.unwrap();
    assert_eq!(out.claims.len(), 1);
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    let second = w.source("Acme pays net 30, as before.").await;
    let out = w.extract(second).await.unwrap();
    assert_eq!(out.claims.len(), 1);
    assert_eq!(w.claims().await.len(), 1);
    assert!(
        out.skipped.iter().any(|s| s.contains("already recorded")),
        "{:?}",
        out.skipped
    );
}

#[tokio::test]
async fn one_reference_for_two_entities_is_reported() {
    let w = world(scripted(vec![reply(vec![
        entity("e1", "Company", "Acme"),
        entity("e1", "Company", "Globex"),
    ])]))
    .await;
    let s = w.source("Two companies.").await;
    let out = w.extract(s).await.unwrap();
    assert_eq!(names_of(&w, "Company").await, ["Acme", "Globex"]);
    assert!(
        out.skipped.iter().any(|s| s.contains("already used")),
        "{:?}",
        out.skipped
    );
}

// ---- fault 3: an object resolves like a subject ------------------------------------------

#[tokio::test]
async fn an_object_named_like_a_depot_of_the_reply_resolves_to_it() {
    // Captured shape (gpt-5.4-mini): the depot is declared as "Rotterdam", the claim says
    // "Rotterdam depot" in `object_ref`.
    let w = world(scripted(vec![json!({
        "entities": [
            entity("e1", "Company", "Ivory Coast Trading"),
            entity("e2", "Depot", "Rotterdam")
        ],
        "claims": [claim(
            "e1",
            Some("Rotterdam depot"),
            "Ivory Coast Trading is served from the Rotterdam depot."
        )],
        "questions": []
    })]))
    .await;
    let s = w
        .source("Ivory Coast Trading is served from the Rotterdam depot.")
        .await;
    let out = w.extract(s).await.unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1, "{:?}", out.skipped);
    let ClaimObject::Node(depot) = claims[0].value.object.clone() else {
        panic!(
            "not linked: {:?} / {:?}",
            claims[0].value.object, out.skipped
        );
    };
    assert_eq!(node_name(&w, depot).await, "Rotterdam");
    assert_eq!(names_of(&w, "Depot").await, ["Rotterdam"]);
    assert!(
        !out.skipped.iter().any(|s| s.contains("does not resolve")),
        "{:?}",
        out.skipped
    );
}

#[tokio::test]
async fn an_object_that_is_a_stored_entity_not_declared_in_the_reply_resolves_to_it() {
    let w = world(scripted(vec![
        reply(vec![entity("d", "Depot", "Rotterdam depot")]),
        json!({
            "entities": [entity("e1", "Company", "Ivory Coast Trading")],
            "claims": [
                claim("e1", Some("Rotterdam"), "Ivory Coast Trading is served from Rotterdam."),
                json!({ "subject": "e1", "predicate": "collects_from", "object_ref": "rotterdam depot",
                        "object_value": null,
                        "statement": "Ivory Coast Trading collects from the Rotterdam depot.",
                        "kind": "fact", "source": 1 })
            ],
            "questions": []
        }),
    ]))
    .await;
    let a = w.source("The Rotterdam depot exists.").await;
    w.extract(a).await.unwrap();
    let b = w
        .source("Ivory Coast Trading is served from Rotterdam.")
        .await;
    let out = w.extract(b).await.unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 2, "{:?}", out.skipped);
    for c in &claims {
        let ClaimObject::Node(depot) = c.value.object.clone() else {
            panic!("not linked: {:?} / {:?}", c.value.object, out.skipped);
        };
        assert_eq!(node_name(&w, depot).await, "Rotterdam depot");
    }
    assert_eq!(names_of(&w, "Depot").await, ["Rotterdam depot"]);
    assert!(names_of(&w, "Topic").await.is_empty());
}

#[tokio::test]
async fn an_object_that_resolves_to_nothing_keeps_the_claim_without_the_link() {
    let w = world(scripted(vec![json!({
        "entities": [entity("e1", "Company", "Ivory Coast Trading")],
        "claims": [claim(
            "e1",
            Some("Mombasa depot"),
            "Ivory Coast Trading is served from the Mombasa depot."
        )],
        "questions": []
    })]))
    .await;
    let s = w
        .source("Ivory Coast Trading is served from the Mombasa depot.")
        .await;
    let out = w.extract(s).await.unwrap();
    let claims = w.claims().await;
    assert_eq!(claims.len(), 1);
    assert_eq!(out.claims.len(), 1);
    assert_eq!(
        claims[0].value.statement,
        "Ivory Coast Trading is served from the Mombasa depot."
    );
    assert!(matches!(claims[0].value.object, ClaimObject::Value(_)));
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("Mombasa depot") && s.contains("kept without the object link")),
        "{:?}",
        out.skipped
    );
    assert!(names_of(&w, "Depot").await.is_empty());
}

#[tokio::test]
async fn near_names_are_not_taken_for_each_other_as_objects() {
    // "Redwood Timber" is not "Redwood Trading": an object of the one never links to the other.
    let w = world(scripted(vec![json!({
        "entities": [
            entity("a", "Company", "Redwood Trading"),
            entity("b", "Company", "Redwood Timber"),
            entity("c", "Company", "Redwood Telecom")
        ],
        "claims": [claim("a", Some("Redwood Telecom"), "Redwood Trading buys from Redwood Telecom.")],
        "questions": []
    })]))
    .await;
    let s = w.source("Redwood Trading buys from Redwood Telecom.").await;
    w.extract(s).await.unwrap();
    let claims = w.claims().await;
    let ClaimObject::Node(obj) = claims[0].value.object.clone() else {
        panic!("not linked");
    };
    assert_eq!(node_name(&w, obj).await, "Redwood Telecom");
}

// ---- fault 1: a cut reply loses nothing --------------------------------------------------

/// "Cust-NN" tags in the sources part of an extraction prompt, in order.
fn customers_in(req: &ChatRequest) -> Vec<String> {
    let prompt = &req.messages[0].content;
    let text = prompt.split_once("\nSources:\n").map_or("", |(_, s)| s);
    let mut out: Vec<String> = Vec::new();
    for (i, _) in text.match_indices("Cust-") {
        let tag: String = text[i..].chars().take(7).collect();
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

/// A reply that declares only the customers the request does not list as known, and names the
/// known ones by their name, as a model does when it does not repeat itself.
fn terse_reply(req: &ChatRequest) -> Value {
    let customers = customers_in(req);
    let prompt = &req.messages[0].content;
    let entities: Vec<Value> = customers
        .iter()
        .filter(|c| !prompt.contains(&format!("- Company: {c}\n")))
        .map(|c| entity(c, "Company", c))
        .collect();
    let claims: Vec<Value> = customers
        .iter()
        .map(|c| value_claim(c, &format!("{c} has payment terms of net 30.")))
        .collect();
    json!({ "entities": entities, "claims": claims, "questions": [] })
}

fn truncating_over(n: usize) -> Arc<Handler> {
    Arc::new(move |req| match req.purpose {
        Purpose::Extraction if customers_in(req).len() > n => Err(ModelError::Truncated {
            purpose: req.purpose,
            max_tokens: req.max_tokens,
        }),
        Purpose::Extraction => Ok(terse_reply(req)),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    })
}

fn customers_text(n: usize) -> String {
    (1..=n)
        .map(|i| format!("Cust-{i:02} pays net 30."))
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test]
async fn a_cut_reply_is_split_and_every_claim_of_the_full_text_is_stored_once() {
    let w = world(truncating_over(3)).await;
    let s = w.source(&customers_text(8)).await;
    let out = w.extract(s).await.unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    let claims = w.claims().await;
    let mut statements: Vec<String> = claims.iter().map(|c| c.value.statement.clone()).collect();
    statements.sort();
    let mut want: Vec<String> = (1..=8)
        .map(|i| format!("Cust-{i:02} has payment terms of net 30."))
        .collect();
    want.sort();
    assert_eq!(statements, want);
    assert_eq!(out.claims.len(), 8);
    // Each customer is one entity: a part that only names a customer, as the model does when
    // the entity was declared in the part before, still reaches that entity.
    assert_eq!(names_of(&w, "Company").await.len(), 8);
    assert!(names_of(&w, "Topic").await.is_empty());
    for c in &claims {
        assert!(node_name(&w, c.value.subject).await.starts_with("Cust-"),);
    }
}

#[tokio::test]
async fn a_later_part_naming_an_entity_of_an_earlier_part_does_not_make_a_topic() {
    // Split sentence by sentence; only the very first request declares the entity.
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction if customers_in(req).len() > 1 => Err(ModelError::Truncated {
            purpose: req.purpose,
            max_tokens: req.max_tokens,
        }),
        Purpose::Extraction => {
            let c = customers_in(req).pop().unwrap_or_default();
            // Every part names Acme by its name and never declares it, except the first part.
            let declares = c == "Cust-01";
            let mut entities = vec![entity(&c, "Company", &c)];
            if declares {
                entities.push(entity("acme", "Company", "Acme"));
            }
            Ok(json!({
                "entities": entities,
                "claims": [json!({
                    "subject": "Acme", "predicate": format!("served_by_{c}"), "object_ref": null,
                    "object_value": c, "statement": format!("Acme is served by {c}."),
                    "kind": "fact", "source": 1
                })],
                "questions": []
            }))
        }
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s = w.source(&customers_text(4)).await;
    let out = w.extract(s).await.unwrap();
    assert_eq!(w.claims().await.len(), 4, "{:?}", out.skipped);
    assert!(names_of(&w, "Topic").await.is_empty(), "{:?}", out.skipped);
    let acme: Vec<NodeId> = w.claims().await.iter().map(|c| c.value.subject).collect();
    assert!(acme.windows(2).all(|p| p[0] == p[1]), "{acme:?}");
}

#[tokio::test]
async fn after_one_cut_reply_the_next_long_window_is_split_before_it_is_sent() {
    // Two windows of five customers (2,000 characters in all): the first is cut, so the
    // second is split without being sent whole.
    let filler = "The account is reviewed every quarter by the regional sales team. ";
    let part = |from: usize| {
        (from..from + 5)
            .map(|i| format!("Cust-{i:02} pays net 30. {}", filler.repeat(3)))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let text = format!("{}\n\n{}", part(1), part(6));
    let w = world(truncating_over(3)).await;
    let s = w.source(&text).await;
    let out = w.extract(s).await.unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(w.claims().await.len(), 10);
    let cut = w
        .model
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Extraction && customers_in(r).len() > 3)
        .count();
    assert_eq!(cut, 1, "only the first window is sent whole and cut");
}

#[tokio::test]
async fn splitting_is_bounded_in_depth_and_the_rest_is_reported() {
    // A model that cuts every reply: no endless halving, every part is accounted for.
    let w = world(Arc::new(|req| match req.purpose {
        Purpose::Extraction => Err(ModelError::Truncated {
            purpose: req.purpose,
            max_tokens: req.max_tokens,
        }),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    let s = w.source(&customers_text(60)).await;
    let out = w.extract(s).await.unwrap();
    let sent = w.extraction_prompts().len();
    assert!(sent <= 127, "{sent} requests");
    assert!(!out.skipped.is_empty());
    assert!(
        out.skipped.iter().all(|s| s.contains("too long")),
        "{:?}",
        out.skipped
    );
}

#[tokio::test]
async fn one_long_sentence_that_is_cut_is_split_at_its_clauses() {
    let sentence = "Cust-01 pays net 30 according to the signed contract of the regional office, \
                    Cust-02 pays net 45 according to the price list kept by the sales team in \
                    Hamburg, and Cust-03 pays net 60 according to the account notes of operations.";
    assert!(sentence.chars().count() > 160);
    let w = world(truncating_over(2)).await;
    let s = w.source(sentence).await;
    let out = w.extract(s).await.unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(w.claims().await.len(), 3);
}
