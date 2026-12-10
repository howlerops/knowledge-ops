//! Spec 0071: the credential scope of a tenant's model set comes from the `ModelSource`, so a
//! source other than `TenantModels` can say whose credential a set uses. Deterministic: one
//! thread, gates instead of sleeps, no clock.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use ko_control::{
    HostPolicy, MemoryMeter, MemoryRegistry, MemorySecrets, ProviderConfig, Tenant, TenantRegistry,
};
use ko_kernel::{Person, PersonId, Region, TenantId};
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, ProviderInfo, Purpose, RetryPolicy,
    Usage,
};
use ko_policy::PolicySet;
use ko_skills::ActionRegistry;
use ko_store::MemoryStore;
use ko_vault::Vault;
use ko_worker::{
    Candidate, ChatRetry, FixedModels, MemoryQueue, ModelSource, NewTenant, NoConnectors, Runtime,
    RuntimeError, RuntimeParts, TenantModels,
};
use tokio::sync::Notify;

/// Holds every call until the test lets it go, and logs the order calls started in.
struct Gated {
    name: &'static str,
    released: Mutex<BTreeSet<String>>,
    wake: Notify,
    started: Mutex<Vec<String>>,
    in_flight: AtomicUsize,
}

impl Gated {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            released: Mutex::default(),
            wake: Notify::new(),
            started: Mutex::default(),
            in_flight: AtomicUsize::new(0),
        })
    }
    /// Lets the call with this tag return.
    fn release(&self, tag: &str) {
        self.released.lock().unwrap().insert(tag.to_owned());
        self.wake.notify_waiters();
    }
    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
}

#[async_trait]
impl ChatModel for Gated {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.into(),
            model: "m".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let tag = request.messages[0].content.clone();
        self.started.lock().unwrap().push(tag.clone());
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if self.released.lock().unwrap().contains(&tag) {
                break;
            }
            woken.await;
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(ChatResponse {
            text: "ok".into(),
            json: None,
            usage: Usage::default(),
            model: "m".into(),
        })
    }
}

/// Not `TenantModels`: it says by itself which tenants call with a key of their own.
struct OwnKeys {
    models: ModelSet,
    own: Arc<Mutex<BTreeSet<TenantId>>>,
}

#[async_trait]
impl ModelSource for OwnKeys {
    async fn models_for(&self, _tenant: &Tenant) -> Result<ModelSet, RuntimeError> {
        Ok(self.models.clone())
    }
    async fn limit_scope(&self, tenant: &Tenant) -> Result<String, RuntimeError> {
        Ok(if self.own.lock().unwrap().contains(&tenant.id) {
            format!("own-key:{}", tenant.id)
        } else {
            String::new()
        })
    }
}

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 3, 12, 0, 0).unwrap()
}

async fn provision(rt: &Runtime, slug: &str) -> TenantId {
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    rt.provision(
        NewTenant {
            slug: slug.into(),
            name: slug.into(),
            region: Region::new("us-east"),
            domains: vec![],
            regulated: false,
            admin,
        },
        now(),
    )
    .await
    .unwrap()
    .id
}

fn parts(
    registry: Arc<MemoryRegistry>,
    models: Arc<dyn ModelSource>,
    vault: Arc<Vault>,
) -> RuntimeParts {
    RuntimeParts {
        store: Arc::new(MemoryStore::new()),
        registry,
        meter: Arc::new(MemoryMeter::new()),
        models,
        queue: Arc::new(MemoryQueue::new()),
        policies: PolicySet::default_policies(),
        connectors: Arc::new(NoConnectors),
        actions: ActionRegistry::new(),
        allowed_actions: BTreeSet::new(),
        vault: Some(vault),
        index: None,
    }
}

/// Lets every ready task run until it blocks (one thread: this is deterministic).
async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

fn call(rt: &ko_worker::TenantRuntime, tag: &str) -> tokio::task::JoinHandle<()> {
    let chat = rt.models.chat.clone();
    let tag = tag.to_owned();
    tokio::spawn(async move {
        chat.chat(ChatRequest::new(Purpose::Answer, tag))
            .await
            .unwrap();
    })
}

#[tokio::test]
async fn two_tenants_with_their_own_keys_do_not_share_a_limit_and_shared_tenants_take_turns() {
    let provider = Gated::new("scope-0071");
    let own: Arc<Mutex<BTreeSet<TenantId>>> = Arc::default();
    let source = OwnKeys {
        models: ModelSet::offline(provider.clone()),
        own: own.clone(),
    };
    // One call at a time per limiter, so who waits on whom is what the test sees.
    let retry = ChatRetry {
        policy: RetryPolicy::default().with_max_concurrency(1),
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        seed: Some(1),
    };
    let rt = Runtime::new(parts(
        Arc::new(MemoryRegistry::new()),
        Arc::new(source),
        Arc::new(Vault::in_memory()),
    ))
    .with_chat_retry(retry);
    let (a, b) = (provision(&rt, "own-a").await, provision(&rt, "own-b").await);
    let (c, d) = (
        provision(&rt, "shared-c").await,
        provision(&rt, "shared-d").await,
    );
    own.lock().unwrap().extend([a, b]);
    let (ta, tb, tc, td) = (
        rt.tenant(a).await.unwrap(),
        rt.tenant(b).await.unwrap(),
        rt.tenant(c).await.unwrap(),
        rt.tenant(d).await.unwrap(),
    );

    // Own keys: A holds its limiter, B still gets in; so does a shared tenant.
    let ha = call(&ta, "a1");
    settle().await;
    let hb = call(&tb, "b1");
    let hc = call(&tc, "c1");
    settle().await;
    assert_eq!(provider.started(), ["a1", "b1", "c1"]);
    assert_eq!(provider.in_flight.load(Ordering::SeqCst), 3);
    // A second call of A waits behind A's own first call, not behind anyone else.
    let ha2 = call(&ta, "a2");
    settle().await;
    assert_eq!(provider.started(), ["a1", "b1", "c1"]);

    // Shared scope: c1 is in flight; c2 and c3 wait, then d1 waits. First come would run c2, c3,
    // d1; turns run c2, d1, c3.
    let hc2 = call(&tc, "c2");
    settle().await;
    let hc3 = call(&tc, "c3");
    settle().await;
    let hd1 = call(&td, "d1");
    settle().await;
    assert_eq!(provider.started(), ["a1", "b1", "c1"]);
    provider.release("c1");
    settle().await;
    assert_eq!(provider.started(), ["a1", "b1", "c1", "c2"]);
    provider.release("c2");
    settle().await;
    assert_eq!(provider.started(), ["a1", "b1", "c1", "c2", "d1"]);
    // a1 finishing frees A's own limiter for a2, and nothing else.
    provider.release("a1");
    settle().await;
    assert_eq!(provider.started(), ["a1", "b1", "c1", "c2", "d1", "a2"]);

    for tag in ["b1", "d1", "a2", "c3"] {
        provider.release(tag);
        settle().await;
    }
    for h in [ha, hb, hc, ha2, hc2, hc3, hd1] {
        h.await.unwrap();
    }
    assert_eq!(
        provider.started(),
        ["a1", "b1", "c1", "c2", "d1", "a2", "c3"]
    );
}

#[tokio::test]
async fn tenant_models_gives_a_tenant_with_its_own_provider_its_own_scope() {
    let registry = Arc::new(MemoryRegistry::new());
    let secrets = MemorySecrets::new();
    let models = TenantModels::new(
        Arc::new(FixedModels(ModelSet::offline(Gated::new("scope-0071-tm")))),
        registry.clone(),
        Arc::new(secrets),
    )
    .with_host_policy(HostPolicy::default());
    let boot = Runtime::new(parts(
        registry.clone(),
        Arc::new(FixedModels(ModelSet::offline(Gated::new("scope-0071-b")))),
        Arc::new(Vault::in_memory()),
    ));
    let own = provision(&boot, "tm-own").await;
    let plain = provision(&boot, "tm-plain").await;
    let own_t = registry.get(own).await.unwrap().unwrap();
    let plain_t = registry.get(plain).await.unwrap().unwrap();
    assert_eq!(models.limit_scope(&own_t).await.unwrap(), "");
    models
        .save(
            &own_t,
            Candidate {
                provider: ProviderConfig::OpenAiCompat {
                    base_url: "https://api.z.ai/api/coding/paas/v4".into(),
                    model: "glm".into(),
                    self_hosted: false,
                    covered_by_agreement: false,
                },
                preset: None,
                api_key: Some("sk-test".into()),
            },
            PersonId::new(),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(
        models.limit_scope(&own_t).await.unwrap(),
        format!("tenant:{own}")
    );
    assert_eq!(models.limit_scope(&plain_t).await.unwrap(), "");
}
