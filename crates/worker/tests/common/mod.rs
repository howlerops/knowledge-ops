#![allow(clippy::unwrap_used, dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_control::{MemoryMeter, MemoryRegistry, Meter, Metric};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::PolicySet;
use ko_store::{MemoryStore, Ref, Store};
use ko_worker::{FixedModels, MemoryQueue, NewTenant, Runtime, RuntimeParts, TenantRuntime};
use serde_json::{Value, json};

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub fn far_future() -> DateTime<Utc> {
    Utc::now() + chrono::Duration::days(1)
}

pub fn epoch() -> DateTime<Utc> {
    DateTime::from_timestamp(0, 0).unwrap()
}

pub const INPUT: u64 = 10;
pub const OUTPUT: u64 = 5;

/// One scripted extraction reply: Ok(json) or Err(message).
pub type Script = Arc<Mutex<VecDeque<Result<Value, String>>>>;

pub struct Env {
    pub rt: Runtime,
    pub store: Arc<MemoryStore>,
    pub meter: Arc<MemoryMeter>,
    pub queue: MemoryQueue,
    pub chat: Arc<MockChat>,
    pub script: Script,
    /// Ontology proposal reply.
    pub ontology_reply: Arc<Mutex<Option<Value>>>,
}

fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage {
            input_tokens: INPUT,
            output_tokens: OUTPUT,
        },
        model: "mock".into(),
    })
}

pub fn env() -> Env {
    let script: Script = Arc::default();
    let queue_script = script.clone();
    let ontology_reply: Arc<Mutex<Option<Value>>> = Arc::default();
    let ont = ontology_reply.clone();
    let chat = Arc::new(MockChat::new().with_handler(move |req| match req.purpose {
        Purpose::Extraction => match queue_script.lock().unwrap().pop_front() {
            Some(Ok(v)) => reply(v),
            Some(Err(m)) => Err(ModelError::Scripted(m)),
            None => Err(ModelError::Scripted("no extraction reply queued".into())),
        },
        Purpose::ConflictCheck => reply(json!({ "results": [] })),
        Purpose::Summary => reply(json!({ "summary": "Summary [1]" })),
        Purpose::Interview => reply(json!({ "message": "Tell me more.", "done": false })),
        Purpose::Router => reply(json!({
            "ack": "Looking.", "plan": "answer", "clarifying_question": null,
            "search_terms": ["acme", "payment"], "types": []
        })),
        Purpose::Answer => reply(json!({
            "answerable": true, "answer": "Here you go [1].", "used": [1], "confidence": 0.9
        })),
        Purpose::Ontology => match ont.lock().unwrap().clone() {
            Some(v) => reply(v),
            None => Err(ModelError::Scripted("no ontology reply".into())),
        },
        other => Err(ModelError::Scripted(format!(
            "unexpected purpose {other:?}"
        ))),
    }));
    let store = Arc::new(MemoryStore::new());
    let meter = Arc::new(MemoryMeter::new());
    let queue = MemoryQueue::new();
    let rt = Runtime::new(RuntimeParts {
        store: store.clone(),
        registry: Arc::new(MemoryRegistry::new()),
        meter: meter.clone(),
        models: Arc::new(FixedModels(ModelSet::offline(chat.clone()))),
        queue: Arc::new(queue.clone()),
        policies: PolicySet::default_policies(),
    });
    Env {
        rt,
        store,
        meter,
        queue,
        chat,
        script,
        ontology_reply,
    }
}

pub fn admin_person(name: &str) -> Person {
    Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: None,
        manager: None,
        locale: None,
    }
}

impl Env {
    pub fn script_ok(&self, v: Value) {
        self.script.lock().unwrap().push_back(Ok(v));
    }

    pub fn script_err(&self, m: &str) {
        self.script.lock().unwrap().push_back(Err(m.to_owned()));
    }

    /// Provisions a tenant with an admin and the Company/Contract ontology.
    pub async fn tenant(&self, slug: &str) -> T {
        let admin = admin_person("Ada");
        let admin_id = admin.id;
        let tenant = self
            .rt
            .provision(
                NewTenant {
                    slug: slug.to_owned(),
                    name: slug.to_owned(),
                    region: Region::new("us-east"),
                    domains: vec![format!("{slug}.example")],
                    regulated: false,
                    admin,
                },
                ts(),
            )
            .await
            .unwrap();
        let rt = self.rt.tenant(tenant.id).await.unwrap();
        let t = T {
            rt,
            admin: admin_id,
        };
        t.set_ontology(&*self.store, vec![company()]).await;
        t
    }

    pub async fn totals(&self, tenant: TenantId) -> BTreeMap<Metric, u64> {
        self.meter.totals(tenant, epoch(), far_future()).await
    }
}

pub struct T {
    pub rt: TenantRuntime,
    pub admin: PersonId,
}

impl T {
    pub fn id(&self) -> TenantId {
        self.rt.tenant.id
    }

    pub fn sys(&self) -> TenantCtx {
        self.rt.system_ctx()
    }

    pub fn admin_ctx(&self) -> TenantCtx {
        self.rt.ctx(Actor::Person(self.admin))
    }

    pub fn graph(&self) -> &Graph {
        &self.rt.graph
    }

    pub fn store(&self) -> Arc<dyn Store> {
        self.rt.graph.system_store(&self.sys()).unwrap()
    }

    pub async fn add_person(&self, name: &str, roles: &[&str]) -> PersonId {
        let mut p = admin_person(name);
        p.manager = Some(self.admin);
        let id = p.id;
        self.rt
            .graph
            .add_person(&self.admin_ctx(), p, roles, &[])
            .await
            .unwrap();
        id
    }

    pub async fn tenant_scope(&self) -> ScopeId {
        let v = self.rt.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::Tenant).unwrap()
    }

    pub async fn set_ontology(&self, store: &dyn Store, types: Vec<TypeDef>) {
        let ctx = self.sys();
        let target = Ontology {
            types,
            relations: Vec::new(),
        };
        let cs = ko_ontology::changes_to(store, &ctx, &BranchName::main(), &target)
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
    }

    /// A tenant-scoped source on main.
    pub async fn source(&self, text: &str, author: Option<PersonId>) -> SourceId {
        let scope = self.tenant_scope().await;
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: "en".to_owned(),
            },
            author,
            captured_at: ts(),
        };
        let mut tx = self
            .rt
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        let id = tx
            .add_source(Record::new(source).with_scope(scope))
            .unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    pub async fn claims(&self) -> Vec<Record<Claim>> {
        ko_store::records_of::<Claim>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    pub async fn all<K: KernelType>(&self) -> Vec<Record<K>> {
        ko_store::records_of::<K>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }
}

fn company() -> TypeDef {
    TypeDef {
        name: "Company".to_owned(),
        description: "Company description".to_owned(),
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

pub fn acme_entity() -> Value {
    json!({ "ref": "acme", "type": "Company", "name": "Acme", "props": {} })
}

pub fn acme_claim(predicate: &str, object: &str, statement: &str, source: i64) -> Value {
    json!({
        "subject": "acme", "predicate": predicate, "object_ref": null,
        "object_value": object, "statement": statement, "kind": "fact", "source": source
    })
}

pub fn extraction(claims: Vec<Value>) -> Value {
    json!({ "entities": [acme_entity()], "claims": claims, "questions": [] })
}
