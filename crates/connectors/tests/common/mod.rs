#![allow(clippy::unwrap_used, dead_code)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_connectors::*;
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref};

pub struct Env {
    pub graph: Graph,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub engine: SyncEngine,
}

pub fn ts(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

pub async fn env() -> Env {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: Some("Ada@Example.com".to_owned()),
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let boot = graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let engine = SyncEngine::new(graph.clone());
    Env {
        graph,
        tenant,
        boot,
        engine,
    }
}

impl Env {
    pub fn sys(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }
    pub fn admin_ctx(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(self.boot.admin))
    }
    pub fn config(&self) -> SyncConfig {
        SyncConfig::new(self.boot.tenant_scope)
    }
    /// Sources of the sync's documents as seen by the system, by id.
    pub async fn sources(&self) -> Vec<Record<Source>> {
        let store = self.graph.system_store(&self.sys()).unwrap();
        ko_store::records_of::<Source>(&*store, &self.sys(), &Ref::main())
            .await
            .unwrap()
    }
    pub async fn documents(&self) -> Vec<Record<Document>> {
        let store = self.graph.system_store(&self.sys()).unwrap();
        ko_store::records_of::<Document>(&*store, &self.sys(), &Ref::main())
            .await
            .unwrap()
    }
    pub async fn commit_count(&self) -> usize {
        let store = self.graph.system_store(&self.sys()).unwrap();
        store
            .log(&self.sys(), &Ref::main(), 10_000)
            .await
            .unwrap()
            .len()
    }
}

pub fn item(id: &str, text: &str, secs: i64) -> ExternalItem {
    ExternalItem {
        external_id: id.to_owned(),
        kind: SourceKind::Issue,
        title: Some(format!("title {id}")),
        uri: Some(format!("https://example.test/{id}")),
        text: text.to_owned(),
        language: "en".to_owned(),
        author_email: None,
        updated_at: ts(secs),
        container: Some("acme/api".to_owned()),
        restricted: false,
        deleted: false,
    }
}

pub fn page(items: Vec<ExternalItem>, next: Option<&str>, done: bool) -> Page {
    Page {
        items,
        next_cursor: next.map(str::to_owned),
        done,
    }
}

pub enum Step {
    Page(Page),
    Fail,
}

/// A connector that replays scripted steps and records the cursors it was asked for.
pub struct Scripted {
    steps: Mutex<VecDeque<Step>>,
    pub seen: Mutex<Vec<Option<String>>>,
}

impl Scripted {
    pub fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            seen: Mutex::new(Vec::new()),
        }
    }
    pub fn pages(pages: Vec<Page>) -> Self {
        Self::new(pages.into_iter().map(Step::Page).collect())
    }
    pub fn seen(&self) -> Vec<Option<String>> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Connector for Scripted {
    fn name(&self) -> &'static str {
        "github"
    }
    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        self.seen.lock().unwrap().push(cursor.map(str::to_owned));
        match self.steps.lock().unwrap().pop_front() {
            Some(Step::Page(p)) => Ok(p),
            Some(Step::Fail) => Err(ConnectorError::Http("boom".to_owned())),
            None => Ok(Page {
                items: vec![],
                next_cursor: None,
                done: true,
            }),
        }
    }
}
