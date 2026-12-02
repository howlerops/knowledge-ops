#![allow(clippy::unwrap_used, dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref};

pub struct Env {
    pub graph: Graph,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub admin: PersonId,
}

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub fn person(name: &str, manager: Option<PersonId>) -> Person {
    Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: None,
        manager,
        locale: None,
    }
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

pub fn new_graph() -> Graph {
    Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
}

pub async fn bootstrap_on(graph: &Graph) -> Env {
    let tenant = TenantId::new();
    let admin = person("Ada", None);
    let admin_id = admin.id;
    let ctx = ctx_for(tenant, Actor::Person(admin_id));
    let boot = graph.bootstrap(&ctx, admin).await.unwrap();
    Env {
        graph: graph.clone(),
        tenant,
        boot,
        admin: admin_id,
    }
}

pub async fn env() -> Env {
    bootstrap_on(&new_graph()).await
}

impl Env {
    pub fn ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }
    pub fn admin_ctx(&self) -> TenantCtx {
        self.ctx(self.admin)
    }
    pub fn system_ctx(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }

    /// Adds a person with `roles`, managed by `manager`, as admin.
    pub async fn add(&self, name: &str, manager: Option<PersonId>, roles: &[&str]) -> PersonId {
        let p = person(name, manager);
        let id = p.id;
        self.graph
            .add_person(&self.admin_ctx(), p, roles, &[])
            .await
            .unwrap();
        id
    }

    /// Writes a Doc node on `branch` as `ctx`; returns its id.
    pub async fn put_doc(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        title: &str,
        labels: &[&str],
        scopes: &[ScopeId],
    ) -> NodeId {
        let node = doc(title, labels, scopes);
        let id = node.id;
        let mut tx = self.graph.tx(ctx, branch).await.unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "doc", Vec::new(), ts())
            .await
            .unwrap();
        id
    }
}

pub fn doc(title: &str, labels: &[&str], scopes: &[ScopeId]) -> Node {
    let mut props = BTreeMap::new();
    props.insert("title".to_owned(), serde_json::json!(title));
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props,
        labels: LabelSet::from_labels(labels.iter().map(|l| Label::new(l).unwrap())),
        scopes: scopes.iter().copied().collect::<BTreeSet<_>>(),
    }
}

pub fn main_ref() -> Ref {
    Ref::main()
}
