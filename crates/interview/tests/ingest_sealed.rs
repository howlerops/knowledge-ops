#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Graph, Vault};
use ko_interview::Extractor;
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store, get_record};
use serde_json::{Value, json};

const TEXT: &str = "Acme pays on net 45 terms, said SEALED-PLAINTEXT-5521";

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

struct World {
    graph: Graph,
    tenant: TenantId,
    admin: PersonId,
    model: Arc<MockChat>,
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

    async fn source(&self, text: &str) -> SourceId {
        let record = Record::new(Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: "en".to_owned(),
            },
            author: Some(self.admin),
            captured_at: ts(),
        });
        let mut tx = self
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        let id = tx.add_source(record).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    }
}

fn reply(v: Value) -> ChatResponse {
    ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    }
}

async fn world() -> World {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(Vault::in_memory());
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    graph
        .bootstrap(
            &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id)),
            admin,
        )
        .await
        .unwrap();
    let model = Arc::new(MockChat::new().with_handler(|req| {
        assert_eq!(req.purpose, Purpose::Extraction);
        Ok(reply(json!({
            "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
            "claims": [{
                "subject": "acme", "predicate": "payment_terms", "object_ref": null,
                "object_value": "net 45", "statement": "Acme pays on net 45 terms",
                "kind": "fact", "source": 1
            }],
            "questions": []
        })))
    }));
    let w = World {
        graph,
        tenant,
        admin: admin_id,
        model,
    };
    let ontology = Ontology {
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
    let store = w.store();
    let cs = ko_ontology::changes_to(&*store, &w.sys(), &BranchName::main(), &ontology)
        .await
        .unwrap();
    let head = store.resolve(&w.sys(), &Ref::main()).await.unwrap();
    store
        .commit(
            &w.sys(),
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

#[tokio::test]
async fn ingest_reads_sealed_sources() {
    let w = world().await;
    let id = w.source(TEXT).await;
    // The store holds ciphertext only.
    let raw = w
        .store()
        .get_node(&w.sys(), &Ref::main(), id.into())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !serde_json::to_string(&raw)
            .unwrap()
            .contains("SEALED-PLAINTEXT")
    );

    let out = Extractor::new(w.graph.clone(), w.model.clone())
        .extract(&w.sys(), &BranchName::main(), &[id], Cause::Human, ts())
        .await
        .unwrap();
    // The model saw the opened text, once.
    let requests = w.model.requests();
    assert_eq!(requests.len(), 1);
    let prompt = &requests[0].messages[0].content;
    assert!(prompt.contains("SEALED-PLAINTEXT-5521"), "{prompt}");
    assert!(prompt.contains("[1] (language: en, author: Ada)"));
    assert_eq!(out.claims.len(), 1);
    // The claim is derived from the sealed source and the history still holds no plaintext.
    let claim: Record<Claim> =
        get_record(&*w.store(), &w.sys(), &Ref::main(), out.claims[0].into())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(claim.value.status, ClaimStatus::Active);
    let from = w
        .store()
        .edges_from(
            &w.sys(),
            &Ref::main(),
            out.claims[0].into(),
            Some(DERIVED_FROM),
        )
        .await
        .unwrap();
    assert_eq!(from.len(), 1);
    assert_eq!(from[0].to, NodeId::from(id));
    for c in w
        .store()
        .log(&w.sys(), &Ref::main(), usize::MAX)
        .await
        .unwrap()
    {
        for n in &c.changed_nodes {
            let node = w
                .store()
                .get_node(&w.sys(), &Ref::Commit(c.id.clone()), *n)
                .await
                .unwrap();
            assert!(
                !serde_json::to_string(&node)
                    .unwrap()
                    .contains("SEALED-PLAINTEXT")
            );
        }
    }
}

#[tokio::test]
async fn ingest_skips_erased_sources() {
    let w = world().await;
    let erased = w.source(TEXT).await;
    let live = w.source("A second, living statement about Acme").await;
    w.graph
        .erase_source(&w.admin_ctx(), erased, ts())
        .await
        .unwrap();

    // Only the erased source: nothing to extract, no model call, no commit.
    let head = w.store().resolve(&w.sys(), &Ref::main()).await.unwrap();
    let out = Extractor::new(w.graph.clone(), w.model.clone())
        .extract(&w.sys(), &BranchName::main(), &[erased], Cause::Human, ts())
        .await
        .unwrap();
    assert_eq!(out, ko_interview::Extracted::default());
    assert!(w.model.requests().is_empty());
    assert_eq!(
        w.store().resolve(&w.sys(), &Ref::main()).await.unwrap(),
        head
    );

    // Mixed: the erased one is left out of the prompt, the live one is read.
    Extractor::new(w.graph.clone(), w.model.clone())
        .extract(
            &w.sys(),
            &BranchName::main(),
            &[erased, live],
            Cause::Human,
            ts(),
        )
        .await
        .unwrap();
    let requests = w.model.requests();
    assert_eq!(requests.len(), 1);
    let prompt = &requests[0].messages[0].content;
    assert!(prompt.contains("A second, living statement"));
    assert!(!prompt.contains("SEALED-PLAINTEXT"));
    assert!(!prompt.contains("[2]"));
}
