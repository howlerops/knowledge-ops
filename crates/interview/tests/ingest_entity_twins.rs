//! Spec 0059: a declared entity whose name is another entity's name of the same type plus or
//! minus only the type's own name or a generic noun is that entity. Shapes captured from
//! glm-5.4 on `long_interview` ("Rotterdam" and "Rotterdam depot" both stored as Depot).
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

fn reply(entities: Vec<Value>) -> Value {
    json!({ "entities": entities, "claims": [], "questions": [] })
}

async fn names_after(replies: Vec<Vec<Value>>) -> Vec<(String, String)> {
    let n = replies.len();
    let queue = std::sync::Mutex::new(
        replies
            .into_iter()
            .collect::<std::collections::VecDeque<_>>(),
    );
    let w = world(Arc::new(move |req| match req.purpose {
        Purpose::Extraction => Ok(reply(queue.lock().unwrap().pop_front().unwrap_or_default())),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
    .await;
    for i in 0..n {
        let s = w.source(&format!("Source number {i}.")).await;
        w.extract(s).await.unwrap();
    }
    let store = w.store();
    let mut out = Vec::new();
    for ty in ["Company", "Depot"] {
        for n in store
            .nodes_by_type(&w.sys(), &Ref::main(), &TypeName::new(ty))
            .await
            .unwrap()
        {
            out.push((ty.to_owned(), n.props["name"].as_str().unwrap().to_owned()));
        }
    }
    out.sort();
    out
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[tokio::test]
async fn a_shorter_name_arriving_later_is_the_existing_entity() {
    // glm-5.4: "Rotterdam depot" in one window, "Rotterdam" in a later one.
    let got = names_after(vec![
        vec![entity("e1", "Depot", "Rotterdam depot")],
        vec![entity("e1", "Depot", "Rotterdam")],
    ])
    .await;
    assert_eq!(got, pairs(&[("Depot", "Rotterdam depot")]));
}

#[tokio::test]
async fn a_longer_name_arriving_later_is_the_existing_entity() {
    let got = names_after(vec![
        vec![entity("e1", "Depot", "Rotterdam")],
        vec![entity("e1", "Depot", "Rotterdam depot")],
    ])
    .await;
    assert_eq!(got, pairs(&[("Depot", "Rotterdam")]));
}

#[tokio::test]
async fn the_pair_in_one_reply_is_one_entity_in_either_order() {
    for order in [
        [("e1", "Rotterdam"), ("e2", "Rotterdam depot")],
        [("e1", "Rotterdam depot"), ("e2", "Rotterdam")],
    ] {
        let got = names_after(vec![
            order.iter().map(|(r, n)| entity(r, "Depot", n)).collect(),
        ])
        .await;
        assert_eq!(got.len(), 1, "{order:?}: {got:?}");
    }
}

#[tokio::test]
async fn a_generic_noun_of_place_or_organisation_folds_too() {
    let got = names_after(vec![
        vec![entity("e1", "Company", "Meridian Foods")],
        vec![entity("e1", "Company", "Meridian Foods Ltd")],
        vec![entity("e1", "Depot", "Lyon")],
        vec![entity("e1", "Depot", "Lyon site")],
    ])
    .await;
    assert_eq!(
        got,
        pairs(&[("Company", "Meridian Foods"), ("Depot", "Lyon")])
    );
}

#[tokio::test]
async fn antwerp_depot_and_antwerp_site_canteen_stay_two_entities() {
    for order in [
        ["Antwerp depot", "Antwerp site canteen"],
        ["Antwerp site canteen", "Antwerp depot"],
    ] {
        let got = names_after(
            order
                .iter()
                .map(|n| vec![entity("e1", "Depot", n)])
                .collect(),
        )
        .await;
        assert_eq!(got.len(), 2, "{order:?}: {got:?}");
    }
}

#[tokio::test]
async fn a_name_matching_two_entities_is_not_guessed() {
    let got = names_after(vec![
        vec![entity("e1", "Depot", "Rotterdam depot")],
        vec![entity("e1", "Depot", "Rotterdam warehouse")],
        vec![entity("e1", "Depot", "Rotterdam")],
    ])
    .await;
    // "Rotterdam" matches both earlier entities, so it is not guessed.
    assert_eq!(got.len(), 3, "{got:?}");
}

#[tokio::test]
async fn different_types_never_fold_this_way() {
    let got = names_after(vec![
        vec![entity("e1", "Company", "Rotterdam")],
        vec![entity("e1", "Depot", "Rotterdam depot")],
    ])
    .await;
    assert_eq!(
        got,
        pairs(&[("Company", "Rotterdam"), ("Depot", "Rotterdam depot")])
    );
}
