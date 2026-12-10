#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_graph::{Graph, GraphError};
use ko_interview::{Extractor, IngestError, Pipeline};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, ModelError, ProviderInfo, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Commit, MemoryStore, Ref, Store, get_record, records_of};
use serde_json::{Value, json};

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn label(l: &str) -> Label {
    Label::new(l).unwrap()
}

fn main_branch() -> BranchName {
    BranchName::main()
}

/// A scripted judge that agrees with the structural rule: a candidate the detector marked as
/// "same subject and attribute, different value" contradicts; everything else is left alone.
fn conflict_verdicts(req: &ko_models::ChatRequest) -> Value {
    let results: Vec<Value> = req
        .messages
        .iter()
        .flat_map(|m| m.content.lines())
        // Structural candidates, and (scripted explicitly) anything about "Initech" or its
        // thirty days, which no structural rule or lexical overlap nominates in the index test.
        .filter(|l| {
            l.contains(ko_conflict::STRUCTURAL_HINT)
                || l.contains("Initech")
                || l.contains("thirty days")
        })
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
    tenant: TenantId,
    admin: PersonId,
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

    fn admin_ctx(&self) -> TenantCtx {
        TenantCtx::new(
            self.tenant,
            Region::new("us-east"),
            Actor::Person(self.admin),
        )
    }

    fn store(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.sys()).unwrap()
    }

    fn script(&self, reply: Value) {
        self.script.lock().unwrap().push_back(reply);
    }

    fn extractor(&self) -> Extractor {
        Extractor::new(self.graph.clone(), self.model.clone())
    }

    fn pipeline(&self) -> Pipeline {
        Pipeline::new(self.graph.clone(), self.model.clone())
    }

    fn extraction_requests(&self) -> usize {
        self.model
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Extraction)
            .count()
    }

    async fn person(&self, name: &str) -> PersonId {
        let p = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: Some(self.admin),
            locale: None,
        };
        let id = p.id;
        self.graph
            .add_person(&self.admin_ctx(), p, &["member"], &[])
            .await
            .unwrap();
        id
    }

    async fn set_ontology(&self, types: Vec<TypeDef>) {
        let target = Ontology {
            types,
            relations: Vec::new(),
        };
        let ctx = self.sys();
        let store = self.store();
        let cs = ko_ontology::changes_to(&*store, &ctx, &main_branch(), &target)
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
    }

    /// A source on main written as the system.
    async fn source(
        &self,
        text: &str,
        language: &str,
        author: Option<PersonId>,
        labels: &[&str],
        scopes: &[ScopeId],
    ) -> SourceId {
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: language.to_owned(),
            },
            author,
            captured_at: ts(),
        };
        self.put_source(source, labels, scopes).await
    }

    async fn put_source(&self, source: Source, labels: &[&str], scopes: &[ScopeId]) -> SourceId {
        let mut record =
            Record::new(source).with_labels(LabelSet::from_labels(labels.iter().map(|l| label(l))));
        for s in scopes {
            record = record.with_scope(*s);
        }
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

    async fn claim(&self, id: ClaimId) -> Record<Claim> {
        get_record::<Claim>(&*self.store(), &self.sys(), &Ref::main(), id.into())
            .await
            .unwrap()
            .unwrap()
    }

    async fn questions(&self) -> Vec<Record<Question>> {
        records_of::<Question>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    async fn nodes_of(&self, ty: &str) -> Vec<Node> {
        self.store()
            .nodes_by_type(&self.sys(), &Ref::main(), &TypeName::new(ty))
            .await
            .unwrap()
    }

    async fn edges(&self, ty: &str, from: impl Into<NodeId>) -> Vec<Edge> {
        self.store()
            .edges_from(&self.sys(), &Ref::main(), from.into(), Some(ty))
            .await
            .unwrap()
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

fn type_def(name: &str, props: Vec<PropDef>) -> TypeDef {
    TypeDef {
        name: name.to_owned(),
        description: format!("{name} description"),
        props,
        serves_goals: Vec::new(),
        half_life_days: None,
    }
}

fn company() -> TypeDef {
    type_def(
        "Company",
        vec![
            prop("name", PropKind::Text, true),
            prop("region", PropKind::Text, false),
        ],
    )
}

fn contract() -> TypeDef {
    type_def(
        "Contract",
        vec![
            prop("name", PropKind::Text, true),
            prop("value", PropKind::Number, true),
        ],
    )
}

async fn world() -> World {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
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
        tenant,
        admin: admin_id,
        tenant_scope: boot.tenant_scope,
        bob: admin_id,
        cleo: admin_id,
        model,
        script,
    };
    w.bob = w.person("Bob").await;
    w.cleo = w.person("Cleo").await;
    w.set_ontology(vec![company(), contract()]).await;
    w
}

fn acme_claim(object: &str, statement: &str, source: i64) -> Value {
    json!({
        "subject": "acme", "predicate": "payment_terms", "object_ref": null,
        "object_value": object, "statement": statement, "kind": "fact", "source": source
    })
}

fn acme_entity() -> Value {
    json!({ "ref": "acme", "type": "Company", "name": "Acme", "props": {} })
}

// ---- extractor ---------------------------------------------------------------------------

#[tokio::test]
async fn ingest_extract_creates_entities_claims_questions() {
    let w = world().await;
    let src = w
        .source(
            "Acme pays in 30 days and I think Bob is great to work with",
            "en",
            Some(w.bob),
            &[],
            &[w.tenant_scope],
        )
        .await;
    w.script(json!({
        "entities": [
            { "ref": "acme", "type": "Company", "name": "  Acme ", "props": { "region": "EU" } },
            { "ref": "bob", "type": "Person", "name": "bob", "props": {} }
        ],
        "claims": [
            acme_claim("net30", "Acme pays net 30.", 1),
            { "subject": "acme", "predicate": "contact", "object_ref": "bob", "object_value": null,
              "statement": "Bob is the contact for Acme.", "kind": "perception", "source": 1 }
        ],
        "questions": [ { "text": "Who signs Acme invoices?", "about": "acme" } ]
    }));

    let before = w.claims().await.len();
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    assert_eq!(out.entities_created.len(), 1);
    assert_eq!(out.claims.len(), 2);
    assert_eq!(out.questions.len(), 1);
    let commit = out.commit.clone().unwrap();
    assert_eq!(commit.meta.cause, Cause::Human);
    assert_eq!(commit.meta.derived_from, vec![src]);
    assert_eq!(w.claims().await.len(), before + 2);

    // Entity: name trimmed, extra props kept.
    let acme = w
        .store()
        .get_node(&w.sys(), &Ref::main(), out.entities_created[0])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(acme.ty.as_str(), "Company");
    assert_eq!(acme.props["name"], json!("Acme"));
    assert_eq!(acme.props["region"], json!("EU"));
    // Person was resolved, never created.
    assert_eq!(w.nodes_of("Person").await.len(), 3);

    // Claims.
    let fact = w.claim(out.claims[0]).await;
    assert_eq!(fact.value.subject, acme.id);
    assert_eq!(fact.value.predicate, "payment_terms");
    assert_eq!(fact.value.object, ClaimObject::Value(json!("net30")));
    assert_eq!(fact.value.kind, ClaimKind::Fact);
    assert_eq!(fact.value.status, ClaimStatus::Active);
    assert_eq!(fact.value.belief, LogOdds::ZERO);
    assert!(!fact.value.confidential);
    assert_eq!(fact.scopes, BTreeSet::from([w.tenant_scope]));
    let asserted = w.edges(ASSERTED_BY, fact.value.id).await;
    assert_eq!(asserted.len(), 1);
    assert_eq!(asserted[0].to, NodeId::from(w.bob));
    let derived = w.edges(DERIVED_FROM, fact.value.id).await;
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].to, NodeId::from(src));
    assert_eq!(w.edges(ABOUT, fact.value.id).await.len(), 1);

    let perception = w.claim(out.claims[1]).await;
    assert_eq!(perception.value.kind, ClaimKind::Perception);
    assert_eq!(perception.value.object, ClaimObject::Node(w.bob.into()));
    let about: BTreeSet<NodeId> = w
        .edges(ABOUT, perception.value.id)
        .await
        .into_iter()
        .map(|e| e.to)
        .collect();
    assert_eq!(about, BTreeSet::from([acme.id, w.bob.into()]));

    // Question.
    let q = w.claim_question(out.questions[0]).await;
    assert_eq!(q.value.text, "Who signs Acme invoices?");
    assert_eq!(q.value.status, QuestionStatus::Open);
    assert!((q.value.priority - 0.5).abs() < f64::EPSILON);
    assert_eq!(q.value.target, Some(acme.id));
    assert_eq!(q.scopes, BTreeSet::from([w.tenant_scope]));
    let spawned = w.edges(SPAWNED_BY, q.value.id).await;
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].to, NodeId::from(src));
}

impl World {
    async fn claim_question(&self, id: QuestionId) -> Record<Question> {
        get_record::<Question>(&*self.store(), &self.sys(), &Ref::main(), id.into())
            .await
            .unwrap()
            .unwrap()
    }
}

#[tokio::test]
async fn ingest_extract_request_has_ontology_sources_schema() {
    let w = world().await;
    let s1 = w
        .source("Acme zahlt in 30 Tagen", "de", Some(w.bob), &[], &[])
        .await;
    let s2 = w
        .source("Second source text", "en", Some(w.cleo), &[], &[])
        .await;
    w.script(json!({ "entities": [], "claims": [], "questions": [] }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[s1, s2], Cause::Human, ts())
        .await
        .unwrap();
    assert!(out.commit.is_none());

    let requests = w.model.requests();
    assert_eq!(requests.len(), 1);
    let req = &requests[0];
    assert_eq!(req.purpose, Purpose::Extraction);
    let system = req.system.clone().unwrap();
    assert!(system.contains("English"));
    assert!(system.contains("perception"));
    assert!(system.contains("invent"));

    let ontology = ko_ontology::load(&*w.store(), &w.sys(), &Ref::main())
        .await
        .unwrap();
    let prompt = &req.messages[0].content;
    assert!(prompt.contains(&ontology.describe()));
    assert!(prompt.contains("[1] (language: de, author: Bob)"));
    assert!(prompt.contains("Acme zahlt in 30 Tagen"));
    assert!(prompt.contains("[2] (language: en, author: Cleo)"));
    assert!(prompt.contains("Second source text"));
    assert!(prompt.find("[1]").unwrap() < prompt.find("[2]").unwrap());

    let schema = req.json_schema.clone().unwrap();
    let props = &schema["properties"];
    for key in ["entities", "claims", "questions"] {
        assert!(props[key].is_object(), "schema lacks {key}");
    }
    let claim_props = &props["claims"]["items"]["properties"];
    for key in [
        "subject",
        "predicate",
        "object_ref",
        "object_value",
        "statement",
        "kind",
        "source",
    ] {
        assert!(claim_props[key].is_object() || claim_props.get(key).is_some());
    }
    let entity_props = &props["entities"]["items"]["properties"];
    for key in ["ref", "type", "name", "props"] {
        assert!(entity_props.get(key).is_some());
    }
}

#[tokio::test]
async fn ingest_extract_reuses_entities_by_name() {
    let w = world().await;
    let acme = w.domain_node("Company", "Acme").await;
    let src = w
        .source("Acme pays net 30", "en", Some(w.bob), &[], &[])
        .await;
    w.script(json!({
        "entities": [
            { "ref": "a", "type": "Company", "name": "  ACME ", "props": {} },
            { "ref": "g", "type": "Company", "name": "Globex", "props": {} },
            { "ref": "g2", "type": "Company", "name": "globex", "props": {} }
        ],
        "claims": [
            { "subject": "a", "predicate": "p", "object_ref": null, "object_value": "x",
              "statement": "Acme x.", "kind": "fact", "source": 1 },
            { "subject": "g2", "predicate": "p", "object_ref": null, "object_value": "y",
              "statement": "Globex y.", "kind": "fact", "source": 1 }
        ],
        "questions": []
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    // Only Globex is new, once.
    assert_eq!(out.entities_created.len(), 1);
    assert_eq!(w.nodes_of("Company").await.len(), 2);
    let c0 = w.claim(out.claims[0]).await;
    assert_eq!(c0.value.subject, acme);
    let c1 = w.claim(out.claims[1]).await;
    assert_eq!(c1.value.subject, out.entities_created[0]);

    // A second run reuses both.
    let src2 = w.source("again", "en", Some(w.bob), &[], &[]).await;
    w.script(json!({
        "entities": [ { "ref": "g", "type": "Company", "name": "Globex", "props": {} } ],
        "claims": [], "questions": []
    }));
    let out2 = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src2], Cause::Human, ts())
        .await
        .unwrap();
    assert!(out2.entities_created.is_empty());
    assert!(out2.commit.is_none());
    assert_eq!(w.nodes_of("Company").await.len(), 2);
}

#[tokio::test]
async fn ingest_extract_subject_that_extends_an_entity_name_is_that_entity() {
    // Captured from a real model (spec 0056): the entity is "Meridian Foods" and one claim
    // names its subject "Meridian Foods Ltd", which is not declared. It must not become a
    // second, empty Topic next to the customer.
    let w = world().await;
    let src = w
        .source(
            "Meridian Foods Ltd buys pallets",
            "en",
            Some(w.bob),
            &[],
            &[],
        )
        .await;
    w.script(json!({
        "entities": [
            { "ref": "m", "type": "Company", "name": "Meridian Foods", "props": {} }
        ],
        "claims": [
            { "subject": "Meridian Foods Ltd", "predicate": "buys", "object_ref": null,
              "object_value": "pallets", "statement": "Meridian Foods Ltd buys pallets.",
              "kind": "fact", "source": 1 },
            { "subject": "Meridian Group", "predicate": "buys", "object_ref": null,
              "object_value": "crates", "statement": "Meridian Group buys crates.",
              "kind": "fact", "source": 1 }
        ],
        "questions": []
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    let nodes = w.nodes_of("Company").await;
    assert_eq!(nodes.len(), 1);
    assert_eq!(out.claims.len(), 2);
    let first = w.claim(out.claims[0]).await;
    assert_eq!(first.value.subject, nodes[0].id);
    // Only a variant of the name is the entity; a different name stays a Topic of its own.
    let topics = w.nodes_of("Topic").await;
    assert_eq!(topics.len(), 1, "{:?}", out.skipped);
    let second = w.claim(out.claims[1]).await;
    assert_eq!(second.value.subject, topics[0].id);
}

#[tokio::test]
async fn ingest_extract_skips_unknown_types_and_bad_refs_with_reasons() {
    let w = world().await;
    let src = w.source("text", "en", Some(w.bob), &[], &[]).await;
    w.script(json!({
        "entities": [
            acme_entity(),
            { "ref": "ship", "type": "Spaceship", "name": "Voyager", "props": {} },
            { "ref": "k", "type": "Claim", "name": "kernel", "props": {} },
            { "ref": "c", "type": "Contract", "name": "MSA", "props": {} },
            { "ref": "z", "type": "Person", "name": "Zed", "props": {} },
            { "ref": "w", "type": "Company", "name": "Wonky", "props": { "bogus": 1 } }
        ],
        "claims": [
            acme_claim("net30", "Good claim.", 1),
            { "subject": "nobody", "predicate": "p", "object_ref": null, "object_value": 1,
              "statement": "Bad subject.", "kind": "fact", "source": 1 },
            { "subject": "ship", "predicate": "p", "object_ref": null, "object_value": 1,
              "statement": "Skipped entity subject.", "kind": "fact", "source": 1 },
            acme_claim("net60", "Source zero.", 0),
            acme_claim("net60", "Source too high.", 2),
            acme_claim("net60", "Source negative.", -1),
            { "subject": "acme", "predicate": "p", "object_ref": "ghost", "object_value": null,
              "statement": "Bad object.", "kind": "fact", "source": 1 }
        ],
        "questions": [ { "text": "Q with bad target?", "about": "ghost" } ]
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    // Spec 0034: Acme, MSA (required prop missing) and Wonky (bad prop dropped) are created;
    // well-formed claims about unresolvable subjects attach to Topics ("nobody", "Voyager").
    // Spec 0060: a claim whose object does not resolve is kept, without the object link.
    assert_eq!(out.entities_created.len(), 5);
    assert_eq!(out.claims.len(), 4);
    let skipped = out.skipped.join("\n");
    for needle in [
        "Spaceship",
        "Claim",
        "Zed",
        "Wonky",
        "Bad subject.",
        "Skipped entity subject.",
        "topic \"nobody\"",
        "topic \"Voyager\"",
        "Source zero.",
        "Source too high.",
        "Source negative.",
        "Bad object.",
    ] {
        assert!(
            skipped.contains(needle),
            "no reason mentioning {needle}: {skipped}"
        );
    }
    // A dropped prop is reported by name; a missing required prop is a question, not a skip.
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("Wonky") && s.contains("bogus"))
    );
    assert!(!out.skipped.iter().any(|s| s.contains("MSA")));
    assert_eq!(w.nodes_of("Company").await.len(), 2);
    assert!(w.nodes_of("Spaceship").await.is_empty());
    assert_eq!(w.nodes_of("Contract").await.len(), 1);
    assert_eq!(w.nodes_of("Topic").await.len(), 2);
    // The valid claims are still written, plus gap questions and the model's (target dropped).
    assert_eq!(w.claims().await.len(), 4);
    let kept = out
        .skipped
        .iter()
        .find(|s| s.contains("Bad object."))
        .unwrap();
    assert!(kept.contains("kept without the object link"), "{kept}");
    assert_eq!(out.questions.len(), 3);
    let mut texts = Vec::new();
    for id in &out.questions {
        let q = w.claim_question(*id).await;
        texts.push(q.value.text.clone());
        if q.value.text == "Q with bad target?" {
            assert_eq!(q.value.target, None);
        } else {
            assert!(q.value.target.is_some());
        }
    }
    assert!(
        texts.contains(&"What is the value for MSA?".to_owned()),
        "{texts:?}"
    );
    assert!(
        texts.contains(&"What is the bogus for Wonky?".to_owned()),
        "{texts:?}"
    );
}

#[tokio::test]
async fn ingest_extract_duplicate_claim_becomes_corroboration() {
    let w = world().await;
    let s1 = w
        .source("Acme pays net 30", "en", Some(w.bob), &[], &[])
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net30", "Acme pays net 30.", 1)],
        "questions": [ { "text": "Who signs?", "about": null } ]
    }));
    let first = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[s1], Cause::Human, ts())
        .await
        .unwrap();
    let original = first.claims[0];

    let s2 = w
        .source("Yes, net thirty", "en", Some(w.cleo), &[], &[])
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [{
            "subject": "acme", "predicate": "  Payment_Terms ", "object_ref": null,
            "object_value": "net30", "statement": "Net thirty for Acme.", "kind": "fact", "source": 1
        }],
        "questions": [ { "text": "  who SIGNS? ", "about": null } ]
    }));
    let second = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[s2], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(second.claims, vec![original]);
    assert!(second.entities_created.is_empty());
    // Duplicate open question is not created again.
    assert!(second.questions.is_empty());
    assert_eq!(w.questions().await.len(), 1);
    assert!(second.commit.is_some());
    assert_eq!(w.claims().await.len(), 1);
    let derived: BTreeSet<NodeId> = w
        .edges(DERIVED_FROM, original)
        .await
        .into_iter()
        .map(|e| e.to)
        .collect();
    assert_eq!(derived, BTreeSet::from([s1.into(), s2.into()]));

    // Re-extracting the same source changes nothing.
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net30", "Acme pays net 30.", 1)],
        "questions": []
    }));
    let third = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[s2], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(third.claims, vec![original]);
    assert!(third.commit.is_none());

    // A different object is a new claim.
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net60", "Acme pays net 60.", 1)],
        "questions": []
    }));
    let fourth = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[s2], Cause::Human, ts())
        .await
        .unwrap();
    assert_ne!(fourth.claims[0], original);
    assert_eq!(w.claims().await.len(), 2);
}

#[tokio::test]
async fn ingest_extract_labels_and_confidential_from_source() {
    let w = world().await;
    let secret = w
        .source(
            "Acme gets a secret discount",
            "en",
            Some(w.bob),
            &["confidential", "legal"],
            &[w.tenant_scope],
        )
        .await;
    let open = w
        .source("Acme is in the EU", "en", Some(w.cleo), &[], &[])
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [ acme_claim("20%", "Acme gets a 20% discount.", 1) ],
        "questions": [ { "text": "Why is the discount so high?", "about": "acme" } ]
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[secret], Cause::Human, ts())
        .await
        .unwrap();
    let claim = w.claim(out.claims[0]).await;
    assert!(claim.value.confidential);
    assert!(claim.labels.contains(&label("confidential")));
    assert!(claim.labels.contains(&label("legal")));
    assert_eq!(claim.scopes, BTreeSet::from([w.tenant_scope]));
    let q = w.claim_question(out.questions[0]).await;
    assert!(q.labels.contains(&label("confidential")));
    assert!(q.labels.contains(&label("legal")));
    assert_eq!(q.scopes, BTreeSet::from([w.tenant_scope]));

    w.script(json!({
        "entities": [acme_entity()],
        "claims": [ { "subject": "acme", "predicate": "region", "object_ref": null,
            "object_value": "EU", "statement": "Acme is in the EU.", "kind": "fact", "source": 1 } ],
        "questions": []
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[open], Cause::Human, ts())
        .await
        .unwrap();
    let claim = w.claim(out.claims[0]).await;
    assert!(!claim.value.confidential);
    assert!(claim.labels.is_empty());
    assert!(claim.scopes.is_empty());
}

#[tokio::test]
async fn ingest_extract_skips_shredded_and_empty() {
    let w = world().await;
    let shredded = w
        .put_source(
            Source {
                id: SourceId::new(),
                kind: SourceKind::InterviewTurn,
                uri: None,
                content: SourceContent::Shredded { at: ts() },
                author: Some(w.bob),
                captured_at: ts(),
            },
            &[],
            &[],
        )
        .await;
    let head = w.store().resolve(&w.sys(), &Ref::main()).await.unwrap();

    // Only shredded, and no sources at all: empty result, no model call, no commit.
    for sources in [vec![shredded], vec![]] {
        let out = w
            .extractor()
            .extract(&w.sys(), &main_branch(), &sources, Cause::Human, ts())
            .await
            .unwrap();
        assert_eq!(out, Extracted::default());
    }
    assert!(w.model.requests().is_empty());

    // Unknown id.
    let unknown = SourceId::new();
    let err = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[unknown], Cause::Human, ts())
        .await
        .unwrap_err();
    assert!(matches!(err, IngestError::UnknownSource(id) if id == unknown));
    // A node that is not a source is unknown too.
    let company = w.domain_node("Company", "Acme").await;
    let err = w
        .extractor()
        .extract(
            &w.sys(),
            &main_branch(),
            &[SourceId::from(company)],
            Cause::Human,
            ts(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, IngestError::UnknownSource(_)));

    // Mixed: the shredded source is left out of the request.
    let live = w.source("live text", "en", Some(w.bob), &[], &[]).await;
    w.script(json!({ "entities": [], "claims": [], "questions": [] }));
    w.extractor()
        .extract(
            &w.sys(),
            &main_branch(),
            &[shredded, live],
            Cause::Human,
            ts(),
        )
        .await
        .unwrap();
    let requests = w.model.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].messages[0]
            .content
            .contains("[1] (language: en")
    );
    assert!(!requests[0].messages[0].content.contains("[2]"));
    assert!(w.store().resolve(&w.sys(), &Ref::main()).await.unwrap() != head);
}

use ko_interview::Extracted;

// ---- pipeline ----------------------------------------------------------------------------

#[tokio::test]
async fn ingest_pipeline_end_to_end_conflict_belief_pack() {
    let w = world().await;
    let pipeline = w.pipeline();

    let s1 = w
        .source(
            "Acme pays net 30",
            "en",
            Some(w.bob),
            &[],
            &[w.tenant_scope],
        )
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net30", "Acme pays net 30.", 1)],
        "questions": []
    }));
    let r1 = pipeline
        .ingest(&w.sys(), &[s1], Cause::Human, ts())
        .await
        .unwrap();
    assert!(r1.conflicts.is_empty());
    assert_eq!(r1.extracted.claims.len(), 1);
    assert!(r1.beliefs_updated >= 1);

    let s2 = w
        .source(
            "Acme pays net 60",
            "en",
            Some(w.cleo),
            &[],
            &[w.tenant_scope],
        )
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net60", "Acme pays net 60.", 1)],
        "questions": []
    }));
    let r2 = pipeline
        .ingest(&w.sys(), &[s2], Cause::Human, ts())
        .await
        .unwrap();

    // One open conflict with a follow-up question.
    let conflicts = records_of::<Conflict>(&*w.store(), &w.sys(), &Ref::main())
        .await
        .unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].value.status, ConflictStatus::Open);
    assert_eq!(r2.conflicts, vec![conflicts[0].value.id]);
    assert_eq!(r2.follow_up_questions.len(), 1);
    let questions = w.questions().await;
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].value.id, r2.follow_up_questions[0]);

    // Beliefs were computed for both claims.
    let claims = w.claims().await;
    assert_eq!(claims.len(), 2);
    for c in &claims {
        assert!(
            c.value.belief.value().abs() > 1e-9,
            "belief of {} is zero",
            c.value.statement
        );
    }
    assert!(r2.beliefs_updated >= 1);

    // A pack exists and cites the claims.
    let packs = records_of::<Pack>(&*w.store(), &w.sys(), &Ref::main())
        .await
        .unwrap();
    assert!(!packs.is_empty());
    assert!(r2.packs_refreshed >= 1);
    assert!(
        packs
            .iter()
            .any(|p| p.value.open_conflicts == vec![conflicts[0].value.id])
    );
    assert!(
        w.model
            .requests()
            .iter()
            .any(|r| r.purpose == Purpose::Summary)
    );
}

#[tokio::test]
async fn ingest_pipeline_corroboration_raises_belief() {
    let w = world().await;
    let pipeline = w.pipeline();
    let reply = json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net30", "Acme pays net 30.", 1)],
        "questions": []
    });

    let s1 = w
        .source(
            "Acme pays net 30",
            "en",
            Some(w.bob),
            &[],
            &[w.tenant_scope],
        )
        .await;
    w.script(reply.clone());
    let r1 = pipeline
        .ingest(&w.sys(), &[s1], Cause::Human, ts())
        .await
        .unwrap();
    let id = r1.extracted.claims[0];
    let before = w.claim(id).await.value.belief;
    assert!(before.value() > 0.0);

    let s2 = w
        .source(
            "Net thirty indeed",
            "en",
            Some(w.cleo),
            &[],
            &[w.tenant_scope],
        )
        .await;
    w.script(reply);
    let r2 = pipeline
        .ingest(&w.sys(), &[s2], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(r2.extracted.claims, vec![id]);
    assert!(r2.extracted.entities_created.is_empty());
    assert!(r2.conflicts.is_empty());
    assert_eq!(r2.beliefs_updated, 1);
    assert_eq!(w.claims().await.len(), 1);
    let after = w.claim(id).await.value.belief;
    assert!(after.value() > before.value(), "{after:?} vs {before:?}");
}

#[tokio::test]
async fn ingest_pipeline_settle_updates_beliefs_after_a_commit() {
    let w = world().await;
    let pipeline = w.pipeline();
    let s1 = w
        .source(
            "Acme pays net 30",
            "en",
            Some(w.bob),
            &[],
            &[w.tenant_scope],
        )
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [acme_claim("net30", "Acme pays net 30.", 1)],
        "questions": []
    }));
    let report = pipeline
        .ingest(&w.sys(), &[s1], Cause::Human, ts())
        .await
        .unwrap();
    let commit: Commit = report.extracted.commit.unwrap();
    // Everything is already up to date: nothing to rewrite.
    let (beliefs, _) = pipeline.settle(&w.sys(), &commit, ts()).await.unwrap();
    assert_eq!(beliefs, 0);
}

#[tokio::test]
async fn ingest_requires_system_ctx() {
    let w = world().await;
    let src = w.source("text", "en", Some(w.bob), &[], &[]).await;
    w.script(json!({ "entities": [acme_entity()], "claims": [], "questions": [] }));
    let admin = w.admin_ctx();

    let err = w
        .extractor()
        .extract(&admin, &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, IngestError::Graph(GraphError::NotSystem)),
        "{err:?}"
    );
    let err = w
        .pipeline()
        .ingest(&admin, &[src], Cause::Human, ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, IngestError::Graph(GraphError::NotSystem)),
        "{err:?}"
    );
    assert_eq!(w.extraction_requests(), 0);
    assert!(w.nodes_of("Company").await.is_empty());
}

#[tokio::test]
async fn ingest_entity_from_confidential_source_is_hidden_until_public_mention() {
    let w = world().await;
    let secret = w
        .source(
            "Acme gets a secret discount",
            "en",
            Some(w.bob),
            &["confidential"],
            &[w.tenant_scope],
        )
        .await;
    let open = w
        .source("Acme is in the EU", "en", Some(w.cleo), &[], &[])
        .await;
    let member_sees_acme = || async {
        let view = w
            .graph
            .view(
                &TenantCtx::new(w.tenant, Region::new("us-east"), Actor::Person(w.cleo)),
                &Ref::main(),
            )
            .await
            .unwrap();
        view.nodes_of_type(&TypeName::new("Company"))
            .await
            .unwrap()
            .len()
    };

    w.script(json!({
        "entities": [acme_entity()],
        "claims": [ acme_claim("20%", "Acme gets a 20% discount.", 1) ],
        "questions": []
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[secret], Cause::Human, ts())
        .await
        .unwrap();
    let acme = w.nodes_of("Company").await;
    assert_eq!(acme.len(), 1);
    assert_eq!(out.entities_created, vec![acme[0].id]);
    assert_eq!(
        acme[0].labels,
        LabelSet::from_labels([label("confidential")])
    );
    assert_eq!(acme[0].scopes, BTreeSet::from([w.tenant_scope]));
    assert_eq!(member_sees_acme().await, 0);

    // A public source mentions Acme: labels shrink, the name becomes visible.
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [ { "subject": "acme", "predicate": "region", "object_ref": null,
            "object_value": "EU", "statement": "Acme is in the EU.", "kind": "fact", "source": 1 } ],
        "questions": []
    }));
    w.extractor()
        .extract(&w.sys(), &main_branch(), &[open], Cause::Human, ts())
        .await
        .unwrap();
    let acme = w.nodes_of("Company").await;
    assert_eq!(acme.len(), 1);
    assert!(acme[0].labels.is_empty());
    assert_eq!(member_sees_acme().await, 1);

    // Labels never grow again: a later confidential-only mention leaves it public.
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [ acme_claim("30 days", "Acme pays in 30 days.", 1) ],
        "questions": []
    }));
    let before = w.nodes_of("Company").await[0].clone();
    w.extractor()
        .extract(&w.sys(), &main_branch(), &[secret], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(w.nodes_of("Company").await[0], before);
}

#[tokio::test]
async fn ingest_entity_labels_are_intersection_over_mentioning_sources() {
    let w = world().await;
    let a = w
        .source("a", "en", Some(w.bob), &["confidential", "legal"], &[])
        .await;
    let b = w
        .source("b", "en", Some(w.bob), &["confidential", "hr"], &[])
        .await;
    // Acme is mentioned by both sources, Initech only by `a`; Globex by no claim.
    w.script(json!({
        "entities": [
            acme_entity(),
            { "ref": "ini", "type": "Company", "name": "Initech", "props": {} },
            { "ref": "glo", "type": "Company", "name": "Globex", "props": {} }
        ],
        "claims": [
            acme_claim("x", "Acme x.", 1),
            acme_claim("y", "Acme y.", 2),
            { "subject": "ini", "predicate": "p", "object_ref": null,
              "object_value": "z", "statement": "Initech z.", "kind": "fact", "source": 1 }
        ],
        "questions": []
    }));
    w.extractor()
        .extract(&w.sys(), &main_branch(), &[a, b], Cause::Human, ts())
        .await
        .unwrap();
    let by_name = |nodes: &[Node], n: &str| {
        nodes
            .iter()
            .find(|x| x.props.get("name") == Some(&json!(n)))
            .unwrap()
            .labels
            .clone()
    };
    let nodes = w.nodes_of("Company").await;
    assert_eq!(
        by_name(&nodes, "Acme"),
        LabelSet::from_labels([label("confidential")])
    );
    assert_eq!(
        by_name(&nodes, "Initech"),
        LabelSet::from_labels([label("confidential"), label("legal")])
    );
    assert_eq!(
        by_name(&nodes, "Globex"),
        LabelSet::from_labels([label("confidential")])
    );
}

async fn private_scope_of(w: &World, p: PersonId) -> ScopeId {
    w.graph
        .view(&w.sys(), &Ref::main())
        .await
        .unwrap()
        .scope_for(&ScopeKind::PersonPrivate(p))
        .unwrap()
}

fn one_acme_claim(source: i64) -> Value {
    json!({
        "entities": [acme_entity()],
        "claims": [ acme_claim("x", &format!("Acme x{source}."), source) ],
        "questions": []
    })
}

#[tokio::test]
async fn ingest_private_mention_does_not_hide_public_entity() {
    let w = world().await;
    let existing = w.domain_node("Company", "Acme").await;
    let private = private_scope_of(&w, w.bob).await;
    let src = w
        .source("Acme is big", "en", Some(w.bob), &[], &[private])
        .await;
    w.script(one_acme_claim(1));
    w.extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    let nodes = w.nodes_of("Company").await;
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].id, existing);
    assert!(nodes[0].scopes.is_empty());
}

#[tokio::test]
async fn ingest_entity_private_until_mentioned_outside_personal_scope() {
    let w = world().await;
    let private = private_scope_of(&w, w.bob).await;
    let private_src = w
        .source("Acme is big", "en", Some(w.bob), &[], &[private])
        .await;
    w.script(one_acme_claim(1));
    w.extractor()
        .extract(&w.sys(), &main_branch(), &[private_src], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(
        w.nodes_of("Company").await[0].scopes,
        BTreeSet::from([private])
    );

    // A further private-only mention keeps it private.
    w.extractor_script_again(&[private_src]).await;
    assert_eq!(
        w.nodes_of("Company").await[0].scopes,
        BTreeSet::from([private])
    );

    // A tenant-scoped source mentions it: personal scope replaced by the organisational one.
    let tenant_src = w
        .source("Acme pays", "en", Some(w.cleo), &[], &[w.tenant_scope])
        .await;
    w.script(json!({
        "entities": [acme_entity()],
        "claims": [ acme_claim("y", "Acme y.", 1) ],
        "questions": []
    }));
    w.extractor()
        .extract(&w.sys(), &main_branch(), &[tenant_src], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(
        w.nodes_of("Company").await[0].scopes,
        BTreeSet::from([w.tenant_scope])
    );
}

impl World {
    async fn extractor_script_again(&self, sources: &[SourceId]) {
        self.script(json!({
            "entities": [acme_entity()],
            "claims": [ acme_claim("z", "Acme z.", 1) ],
            "questions": []
        }));
        self.extractor()
            .extract(&self.sys(), &main_branch(), sources, Cause::Human, ts())
            .await
            .unwrap();
    }
}

// ---- spec 0034: tolerant extraction ---------------------------------------------------------

fn customer_type() -> TypeDef {
    type_def(
        "Customer",
        vec![
            prop("contract_renewal_date", PropKind::Date, true),
            prop("segment", PropKind::Text, false),
        ],
    )
}

/// The exact shape the real model returned on 2026-12-02: one entity with a bad date prop and
/// an unknown prop, three claims about it.
fn real_model_reply() -> Value {
    json!({
        "entities": [
            { "ref": "c1", "type": "Customer", "name": "Contoso",
              "props": { "contract_renewal_date": "every January", "name": "Contoso" } }
        ],
        "claims": [
            { "subject": "c1", "predicate": "payment_terms", "object_ref": null,
              "object_value": "net 30", "statement": "Contoso has payment terms of net 30.",
              "kind": "fact", "source": 1 },
            { "subject": "c1", "predicate": "rebate", "object_ref": null,
              "object_value": "3 percent over 30,000 dollars a quarter",
              "statement": "Contoso gets a 3 percent rebate once they pass 30,000 dollars a quarter.",
              "kind": "fact", "source": 1 },
            { "subject": "c1", "predicate": "renews", "object_ref": null,
              "object_value": "every January", "statement": "Contoso's contract renews every January.",
              "kind": "fact", "source": 1 }
        ],
        "questions": []
    })
}

#[tokio::test]
async fn ingest_real_model_reply_with_bad_date_still_creates_three_claims() {
    let w = world().await;
    w.set_ontology(vec![customer_type()]).await;
    let src = w.source("Contoso ...", "en", Some(w.bob), &[], &[]).await;
    w.script(real_model_reply());
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(out.claims.len(), 3, "{:?}", out.skipped);
    assert_eq!(out.entities_created.len(), 1);
    let customers = w.nodes_of("Customer").await;
    assert_eq!(customers.len(), 1);
    assert_eq!(customers[0].props.get("name"), Some(&json!("Contoso")));
    assert!(!customers[0].props.contains_key("contract_renewal_date"));
    assert!(
        out.skipped
            .iter()
            .any(|s| s.contains("contract_renewal_date") && s.contains("date"))
    );
    // The dropped value becomes a question about the entity (once).
    let qs = w.questions().await;
    assert_eq!(qs.len(), 1);
    assert_eq!(
        qs[0].value.text,
        "What is the contract renewal date for Contoso?"
    );
    assert_eq!(qs[0].value.target, Some(customers[0].id));
}

#[tokio::test]
async fn ingest_tolerates_unknown_prop_and_valid_date_forms_are_kept() {
    let w = world().await;
    w.set_ontology(vec![customer_type()]).await;
    let src = w.source("t", "en", Some(w.bob), &[], &[]).await;
    w.script(json!({
        "entities": [
            { "ref": "a", "type": "Customer", "name": "A",
              "props": { "contract_renewal_date": "2027-01-15", "colour": "red" } },
            { "ref": "b", "type": "Customer", "name": "B",
              "props": { "contract_renewal_date": "2027-01-15T00:00:00Z" } }
        ],
        "claims": [], "questions": []
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(out.entities_created.len(), 2);
    let nodes = w.nodes_of("Customer").await;
    for n in &nodes {
        assert!(n.props.contains_key("contract_renewal_date"), "{n:?}");
        assert!(!n.props.contains_key("colour"));
    }
    assert!(out.skipped.iter().any(|s| s.contains("colour")));
    let texts: Vec<String> = w
        .questions()
        .await
        .into_iter()
        .map(|q| q.value.text)
        .collect();
    assert_eq!(texts, vec!["What is the colour for A?".to_owned()]);
}

#[tokio::test]
async fn ingest_missing_required_prop_creates_entity_and_gap_question_deduplicated() {
    let w = world().await;
    w.set_ontology(vec![customer_type()]).await;
    let src = w.source("t", "en", Some(w.bob), &[], &[]).await;
    let reply = json!({
        "entities": [ { "ref": "a", "type": "Customer", "name": "Fabrikam", "props": {} } ],
        "claims": [], "questions": [
            { "text": "what is the contract renewal date for fabrikam?", "about": "a" }
        ]
    });
    w.script(reply);
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(out.entities_created.len(), 1);
    // The model's own near-identical question is deduplicated against the gap question.
    assert_eq!(out.questions.len(), 1);
    assert!(out.skipped.iter().any(|s| s.contains("already open")));
}

#[tokio::test]
async fn ingest_unresolved_subject_becomes_topic_named_after_entity_and_is_reused() {
    let w = world().await;
    let src = w.source("t", "en", Some(w.bob), &[], &[]).await;
    w.script(json!({
        "entities": [ { "ref": "s", "type": "Spaceship", "name": "Voyager", "props": {} } ],
        "claims": [
            { "subject": "s", "predicate": "crew", "object_ref": null, "object_value": 4,
              "statement": "Voyager has a crew of four.", "kind": "fact", "source": 1 },
            { "subject": "Voyager", "predicate": "range", "object_ref": null, "object_value": 9,
              "statement": "Voyager has a range of nine.", "kind": "fact", "source": 1 },
            { "subject": "ghost", "predicate": "", "object_ref": null, "object_value": 1,
              "statement": "Malformed.", "kind": "fact", "source": 1 },
            { "subject": "nobody", "predicate": "p", "object_ref": null, "object_value": 1,
              "statement": "Bad source.", "kind": "fact", "source": 9 }
        ],
        "questions": []
    }));
    let out = w
        .extractor()
        .extract(&w.sys(), &main_branch(), &[src], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(out.claims.len(), 2, "{:?}", out.skipped);
    let topics = w.nodes_of("Topic").await;
    assert_eq!(topics.len(), 1, "same-named topic is reused");
    assert_eq!(topics[0].props.get("name"), Some(&json!("Voyager")));
    let skipped = out.skipped.join("\n");
    assert!(skipped.contains("Malformed.") && skipped.contains("Bad source."));
}

struct Same;

#[async_trait::async_trait]
impl ko_models::Embedder for Same {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "same".into(),
            model: "same".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    fn dimensions(&self) -> usize {
        2
    }
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

fn claim_about(entity: &str, statement: &str) -> Value {
    json!({
        "subject": entity, "predicate": "settlement", "object_ref": null,
        "object_value": statement, "statement": statement, "kind": "fact", "source": 1
    })
}

#[tokio::test]
async fn ingest_conflict_check_uses_the_index() {
    // Two claims about different subjects that share no word: only nearest-by-meaning finds
    // the pair. They are about one matter (the new statement names Initech, spec 0054), or the
    // contradiction would not be recorded at all. The judge is scripted to call the thirty-day
    // candidate a contradiction.
    let run = |with_index: bool| async move {
        let w = world().await;
        let first = w
            .source("Initech", "en", Some(w.bob), &[], &[w.tenant_scope])
            .await;
        w.script(json!({
            "entities": [{ "ref": "i", "type": "Company", "name": "Initech", "props": {} }],
            "claims": [claim_about("i", "Invoices settle within thirty days")],
            "questions": []
        }));
        let plain = w.pipeline();
        plain
            .ingest(&w.sys(), &[first], Cause::Human, ts())
            .await
            .unwrap();

        let pipeline = if with_index {
            let index = Arc::new(ko_index::MemoryIndex::new());
            let embedder: Arc<dyn ko_models::Embedder> = Arc::new(Same);
            ko_index::Indexer::new(w.store(), embedder.clone(), index.clone())
                .rebuild(&w.sys())
                .await
                .unwrap();
            w.pipeline().with_index(index, embedder)
        } else {
            w.pipeline()
        };
        let second = w
            .source("Globex", "en", Some(w.cleo), &[], &[w.tenant_scope])
            .await;
        w.script(json!({
            "entities": [{ "ref": "g", "type": "Company", "name": "Globex", "props": {} }],
            "claims": [claim_about("g", "Globex refuses early cash, unlike Initech")],
            "questions": []
        }));
        let report = pipeline
            .ingest(&w.sys(), &[second], Cause::Human, ts())
            .await
            .unwrap();
        (report, w)
    };
    let (without, w0) = run(false).await;
    assert!(without.conflicts.is_empty());
    assert!(
        !w0.model
            .requests()
            .iter()
            .any(|r| r.purpose == Purpose::ConflictCheck)
    );
    let (with, w1) = run(true).await;
    assert_eq!(with.conflicts.len(), 1, "the index found the contradiction");
    assert_eq!(with.follow_up_questions.len(), 1);
    let conflicts = records_of::<Conflict>(&*w1.store(), &w1.sys(), &Ref::main())
        .await
        .unwrap();
    assert_eq!(conflicts.len(), 1);
}
