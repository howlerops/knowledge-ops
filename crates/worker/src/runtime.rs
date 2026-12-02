//! Process-wide composition: store, registry, meter, models, queue and policies.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_control::{
    MemoryMeter, MemoryRegistry, Meter, Metric, Tenant, TenantRegistry, TenantStatus, UsageEvent,
    tenant_ctx,
};
use ko_graph::Graph;
use ko_kernel::{Actor, Person, Region, TenantCtx, TenantId};
use ko_models::ModelSet;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Store};

use crate::error::RuntimeError;
use crate::queue::{JobQueue, MemoryQueue};
use crate::tenant::TenantRuntime;

/// Where a tenant's models come from.
#[async_trait]
pub trait ModelSource: Send + Sync {
    async fn models_for(&self, tenant: &Tenant) -> Result<ModelSet, RuntimeError>;
}

/// The same model set for every tenant (dev, tests).
pub struct FixedModels(pub ModelSet);

#[async_trait]
impl ModelSource for FixedModels {
    async fn models_for(&self, _tenant: &Tenant) -> Result<ModelSet, RuntimeError> {
        Ok(self.0.clone())
    }
}

/// Everything a `Runtime` is made of.
pub struct RuntimeParts {
    pub store: Arc<dyn Store>,
    pub registry: Arc<dyn TenantRegistry>,
    pub meter: Arc<dyn Meter>,
    pub models: Arc<dyn ModelSource>,
    pub queue: Arc<dyn JobQueue>,
    pub policies: PolicySet,
}

/// A request to create a tenant.
#[derive(Debug, Clone)]
pub struct NewTenant {
    pub slug: String,
    pub name: String,
    pub region: Region,
    pub domains: Vec<String>,
    pub regulated: bool,
    pub admin: Person,
}

/// Shared handles; cheap to clone.
#[derive(Clone)]
pub struct Runtime {
    store: Arc<dyn Store>,
    registry: Arc<dyn TenantRegistry>,
    meter: Arc<dyn Meter>,
    authorizer: Arc<Authorizer>,
    models: Arc<dyn ModelSource>,
    queue: Arc<dyn JobQueue>,
}

impl Runtime {
    pub fn new(parts: RuntimeParts) -> Self {
        Self {
            store: parts.store,
            registry: parts.registry,
            meter: parts.meter,
            authorizer: Arc::new(Authorizer::new(parts.policies)),
            models: parts.models,
            queue: parts.queue,
        }
    }

    /// All-in-memory runtime for dev and tests.
    pub fn in_memory(models: ModelSet) -> Self {
        Self::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(MemoryRegistry::new()),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(models)),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
        })
    }

    /// Registers the tenant, bootstraps its graph with the admin, marks it Active.
    ///
    /// If bootstrap fails the tenant stays `Provisioning` and the error is returned.
    pub async fn provision(
        &self,
        new: NewTenant,
        now: DateTime<Utc>,
    ) -> Result<Tenant, RuntimeError> {
        let mut tenant = Tenant {
            id: TenantId::new(),
            slug: new.slug,
            name: new.name,
            region: new.region,
            domains: new.domains,
            regulated: new.regulated,
            status: TenantStatus::Provisioning,
            created_at: now,
        };
        self.registry.create(tenant.clone()).await?;
        // Domains are stored lowercase by the registry; return what it holds.
        let ctx = TenantCtx::new(tenant.id, tenant.region.clone(), Actor::System);
        self.graph().bootstrap(&ctx, new.admin).await?;
        self.registry
            .set_status(tenant.id, TenantStatus::Active)
            .await?;
        tenant.domains = tenant.domains.iter().map(|d| d.to_lowercase()).collect();
        tenant.status = TenantStatus::Active;
        Ok(tenant)
    }

    /// Builds the tenant's engines. Fails with `UnknownTenant` for a missing id and with the
    /// control error for a tenant that is not active.
    pub async fn tenant(&self, id: TenantId) -> Result<TenantRuntime, RuntimeError> {
        let tenant = self
            .registry
            .get(id)
            .await?
            .ok_or(RuntimeError::UnknownTenant(id))?;
        // Also the active-status gate.
        tenant_ctx(&tenant, Actor::System)?;
        let models = self.models.models_for(&tenant).await?;
        models.validate(tenant.regulated)?;
        Ok(TenantRuntime::build(
            tenant,
            self.graph(),
            models,
            self.meter.clone(),
            self.queue.clone(),
        ))
    }

    pub fn registry(&self) -> &Arc<dyn TenantRegistry> {
        &self.registry
    }

    pub fn meter(&self) -> &Arc<dyn Meter> {
        &self.meter
    }

    pub fn queue(&self) -> &Arc<dyn JobQueue> {
        &self.queue
    }

    pub fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }

    pub fn authorizer(&self) -> &Arc<Authorizer> {
        &self.authorizer
    }

    fn graph(&self) -> Graph {
        Graph::new(self.store.clone(), self.authorizer.clone())
    }
}

pub(crate) async fn record(
    meter: &dyn Meter,
    tenant: TenantId,
    metric: Metric,
    quantity: u64,
    at: DateTime<Utc>,
) {
    meter
        .record(UsageEvent {
            tenant,
            metric,
            quantity,
            at,
        })
        .await;
}
