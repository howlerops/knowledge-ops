#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, Utc};
use ko_files::{Files, Item, ItemId, Placement, Upload};
use ko_graph::{Bootstrap, Graph, ROLE_MEMBER};
use ko_kernel::*;
use ko_models::{MockStt, ModelError, ProviderInfo, SpeechToText, Transcript};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store};
use ko_vault::Vault;

pub struct Env {
    pub store: Arc<MemoryStore>,
    pub graph: Graph,
    pub vault: Arc<Vault>,
    pub files: Files,
    pub stt: Arc<MockStt>,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub admin: PersonId,
}

pub fn ts(n: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + n, 0).unwrap()
}

pub fn label(l: &str) -> Label {
    Label::new(l).unwrap()
}

pub fn labels(l: &[&str]) -> LabelSet {
    LabelSet::from_labels(l.iter().map(|x| label(x)))
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

pub fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name);
    std::fs::read(path).unwrap()
}

pub fn person(name: &str) -> Person {
    Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: None,
        manager: None,
        locale: None,
    }
}

impl Env {
    pub async fn new() -> Env {
        Self::on(
            Arc::new(MemoryStore::new()),
            Arc::new(Vault::in_memory()),
            None,
        )
        .await
    }

    /// A tenant on shared infrastructure; `stt` is the (regulated flag, provider) override.
    pub async fn on(
        store: Arc<MemoryStore>,
        vault: Arc<Vault>,
        stt: Option<(Arc<dyn SpeechToText>, bool)>,
    ) -> Env {
        let graph = Graph::new(
            store.clone(),
            Arc::new(Authorizer::new(PolicySet::default_policies())),
        )
        .with_vault((*vault).clone());
        let tenant = TenantId::new();
        let admin = person("Ada");
        let admin_id = admin.id;
        let boot = graph
            .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
            .await
            .unwrap();
        let mock = Arc::new(MockStt::new());
        let mut files = Files::new(graph.clone(), vault.clone());
        files = match stt {
            Some((p, regulated)) => files.with_stt(p, regulated),
            None => files.with_stt(mock.clone(), false),
        };
        Env {
            store,
            graph,
            vault,
            files,
            stt: mock,
            tenant,
            boot,
            admin: admin_id,
        }
    }

    pub fn ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }

    pub fn admin_ctx(&self) -> TenantCtx {
        self.ctx(self.admin)
    }

    pub fn sys(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }

    pub async fn member(&self, name: &str) -> PersonId {
        self.member_in(name, &[ROLE_MEMBER], &[]).await
    }

    pub async fn member_in(&self, name: &str, roles: &[&str], teams: &[TeamId]) -> PersonId {
        let p = person(name);
        let id = p.id;
        self.graph
            .add_person(&self.admin_ctx(), p, roles, teams)
            .await
            .unwrap();
        id
    }

    pub async fn team(&self, name: &str) -> TeamId {
        let id = TeamId::new();
        let mut tx = self
            .graph
            .tx(&self.admin_ctx(), &BranchName::main())
            .await
            .unwrap();
        tx.put(Record::new(Team {
            id,
            name: name.to_owned(),
        }))
        .unwrap();
        tx.commit_at(Cause::Human, "team", vec![], ts(0))
            .await
            .unwrap();
        id
    }

    pub fn upload(&self, name: &str, bytes: Vec<u8>, placement: Placement) -> Upload {
        Upload {
            name: name.to_owned(),
            declared_mime: None,
            bytes,
            placement,
            labels: LabelSet::empty(),
            now: ts(10),
        }
    }

    /// Uploads as `who` and returns the item.
    pub async fn put(&self, who: PersonId, name: &str, bytes: Vec<u8>, at: Placement) -> Item {
        let up = self.upload(name, bytes, at);
        self.files.upload(&self.ctx(who), up).await.unwrap().item
    }

    /// Uploads and extracts (as the worker would).
    pub async fn put_extracted(
        &self,
        who: PersonId,
        name: &str,
        bytes: Vec<u8>,
        at: Placement,
    ) -> Item {
        let item = self.put(who, name, bytes, at).await;
        self.files.extract(&self.sys(), item.id).await.unwrap().item
    }

    pub async fn head(&self) -> CommitId {
        self.store.resolve(&self.sys(), &Ref::main()).await.unwrap()
    }

    /// Every node and edge value any commit of `main` ever held, as one string.
    pub async fn history_text(&self) -> String {
        let sys = self.sys();
        let log = self.store.log(&sys, &Ref::main(), 100_000).await.unwrap();
        let mut all = String::new();
        for c in &log {
            let from = c
                .parents
                .first()
                .cloned()
                .map(Ref::Commit)
                .unwrap_or_else(Ref::main);
            let to = Ref::Commit(c.id.clone());
            if c.parents.is_empty() {
                continue;
            }
            for d in self.store.diff(&sys, &from, &to).await.unwrap().entries {
                all.push_str(&format!("{:?}\n", d.after));
            }
        }
        all
    }

    /// Opened text of an item's sources, through the system's view.
    pub async fn texts(&self, item: &Item) -> Vec<String> {
        let sys = self.sys();
        let mut out = Vec::new();
        for s in &item.sources {
            let rec = self
                .graph
                .open_source(&sys, &Ref::main(), *s)
                .await
                .unwrap()
                .unwrap();
            match rec.value.content {
                SourceContent::Inline { text, .. } => out.push(text),
                SourceContent::Shredded { .. } => out.push("<shredded>".to_owned()),
                SourceContent::Sealed { .. } => out.push("<sealed>".to_owned()),
            }
        }
        out
    }
}

/// A speech provider that is neither self-hosted nor covered, and counts its calls.
pub struct UncoveredStt {
    pub calls: AtomicUsize,
}

impl UncoveredStt {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait::async_trait]
impl SpeechToText for UncoveredStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "uncovered".into(),
            model: "m".into(),
            self_hosted: false,
            covered_by_agreement: false,
        }
    }

    async fn transcribe(
        &self,
        _audio: &[u8],
        _mime: &str,
        _hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Transcript {
            text: "should never be produced".into(),
            language: "en".into(),
            segments: Vec::new(),
        })
    }
}

pub fn ids(items: &[Item]) -> BTreeSet<ItemId> {
    items.iter().map(|i| i.id).collect()
}
