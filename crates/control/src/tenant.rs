//! Tenant records, the tenant registry and request-context construction.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_kernel::{Actor, Region, TenantCtx, TenantId};
use serde::{Deserialize, Serialize};

use crate::{ControlError, TenantModelSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantStatus {
    Provisioning,
    Active,
    Suspended,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tenant {
    pub id: TenantId,
    /// `^[a-z0-9][a-z0-9-]{1,62}$`, unique.
    pub slug: String,
    pub name: String,
    pub region: Region,
    /// Lowercase email domains that map to this tenant.
    pub domains: Vec<String>,
    pub regulated: bool,
    pub status: TenantStatus,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait TenantRegistry: Send + Sync {
    async fn create(&self, tenant: Tenant) -> Result<(), ControlError>;
    async fn get(&self, id: TenantId) -> Result<Option<Tenant>, ControlError>;
    async fn by_slug(&self, slug: &str) -> Result<Option<Tenant>, ControlError>;
    /// Tenant for an email address, by its domain (case-insensitive). Only `Active` tenants.
    async fn by_email(&self, email: &str) -> Result<Option<Tenant>, ControlError>;
    async fn set_status(&self, id: TenantId, status: TenantStatus) -> Result<(), ControlError>;
    /// Changes the tenant's display name; the id, slug, domains and status do not change.
    /// The name is checked by [`validate_tenant_name`] (`BadName` if it fails); `NotFound` for
    /// an unknown tenant. Returns the tenant as stored. Registries that cannot rename refuse.
    async fn set_name(&self, _id: TenantId, _name: &str) -> Result<Tenant, ControlError> {
        Err(ControlError::Backend(
            "this registry cannot rename a tenant".to_owned(),
        ))
    }
    /// Sorted by slug.
    async fn list(&self) -> Result<Vec<Tenant>, ControlError>;
    /// The tenant's own model-provider setting, if it has one. Registries that do not store
    /// settings report none.
    async fn model_settings(
        &self,
        _id: TenantId,
    ) -> Result<Option<TenantModelSettings>, ControlError> {
        Ok(None)
    }
    /// Stores (`Some`) or removes (`None`) the tenant's model-provider setting. `NotFound` for
    /// an unknown tenant. Registries that do not store settings refuse.
    async fn set_model_settings(
        &self,
        _id: TenantId,
        _settings: Option<TenantModelSettings>,
    ) -> Result<(), ControlError> {
        Err(ControlError::Backend(
            "this registry does not store model settings".to_owned(),
        ))
    }
}

/// The tenant set and the rules every registry shares (slug, domain, status). Backends
/// differ only in where a mutated table is stored.
#[derive(Debug, Clone, Default)]
pub(crate) struct TenantTable {
    map: BTreeMap<TenantId, Tenant>,
    settings: BTreeMap<TenantId, TenantModelSettings>,
}

impl TenantTable {
    pub(crate) fn from_tenants(tenants: Vec<Tenant>) -> Result<Self, ControlError> {
        let mut table = Self::default();
        for t in tenants {
            table.insert(t)?;
        }
        Ok(table)
    }

    pub(crate) fn from_parts(
        tenants: Vec<Tenant>,
        settings: Vec<(TenantId, TenantModelSettings)>,
    ) -> Result<Self, ControlError> {
        let mut table = Self::from_tenants(tenants)?;
        for (id, s) in settings {
            table.set_model_settings(id, Some(s))?;
        }
        Ok(table)
    }

    pub(crate) fn insert(&mut self, mut tenant: Tenant) -> Result<(), ControlError> {
        if !valid_slug(&tenant.slug) {
            return Err(ControlError::BadSlug(tenant.slug));
        }
        tenant.domains = tenant.domains.iter().map(|d| d.to_lowercase()).collect();
        if self.map.values().any(|t| t.slug == tenant.slug) {
            return Err(ControlError::SlugTaken(tenant.slug));
        }
        if self.map.contains_key(&tenant.id) {
            return Err(ControlError::Backend(format!(
                "tenant id already exists: {}",
                tenant.id
            )));
        }
        for domain in &tenant.domains {
            if self.map.values().any(|t| t.domains.contains(domain)) {
                return Err(ControlError::DomainTaken(domain.clone()));
            }
        }
        self.map.insert(tenant.id, tenant);
        Ok(())
    }

    pub(crate) fn get(&self, id: TenantId) -> Option<Tenant> {
        self.map.get(&id).cloned()
    }

    pub(crate) fn by_slug(&self, slug: &str) -> Option<Tenant> {
        self.map.values().find(|t| t.slug == slug).cloned()
    }

    pub(crate) fn by_email(&self, email: &str) -> Option<Tenant> {
        let domain = email_domain(email)?;
        self.map
            .values()
            .find(|t| t.status == TenantStatus::Active && t.domains.contains(&domain))
            .cloned()
    }

    pub(crate) fn set_status(
        &mut self,
        id: TenantId,
        status: TenantStatus,
    ) -> Result<(), ControlError> {
        self.map.get_mut(&id).ok_or(ControlError::NotFound)?.status = status;
        Ok(())
    }

    pub(crate) fn set_name(&mut self, id: TenantId, name: &str) -> Result<Tenant, ControlError> {
        let name = validate_tenant_name(name)?;
        let tenant = self.map.get_mut(&id).ok_or(ControlError::NotFound)?;
        tenant.name = name;
        Ok(tenant.clone())
    }

    pub(crate) fn model_settings(&self, id: TenantId) -> Option<TenantModelSettings> {
        self.settings.get(&id).cloned()
    }

    pub(crate) fn set_model_settings(
        &mut self,
        id: TenantId,
        settings: Option<TenantModelSettings>,
    ) -> Result<(), ControlError> {
        if !self.map.contains_key(&id) {
            return Err(ControlError::NotFound);
        }
        match settings {
            Some(s) => self.settings.insert(id, s),
            None => self.settings.remove(&id),
        };
        Ok(())
    }

    /// Every stored setting, by tenant id.
    pub(crate) fn all_model_settings(&self) -> Vec<(TenantId, TenantModelSettings)> {
        self.settings.iter().map(|(k, v)| (*k, v.clone())).collect()
    }

    /// Sorted by slug.
    pub(crate) fn list(&self) -> Vec<Tenant> {
        let mut out: Vec<Tenant> = self.map.values().cloned().collect();
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        out
    }
}

/// In-memory registry. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemoryRegistry {
    inner: Arc<Mutex<TenantTable>>,
}

impl MemoryRegistry {
    pub fn new() -> Self {
        Self::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The longest tenant display name, in characters.
pub const MAX_TENANT_NAME_CHARS: usize = 100;

/// The rule for a tenant's display name: trimmed, not empty, at most
/// [`MAX_TENANT_NAME_CHARS`] characters, no control characters (newlines and tabs included).
/// Returns the trimmed name.
pub fn validate_tenant_name(name: &str) -> Result<String, ControlError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ControlError::BadName("the name is empty"));
    }
    if name.chars().count() > MAX_TENANT_NAME_CHARS {
        return Err(ControlError::BadName("the name is too long"));
    }
    if name.chars().any(char::is_control) {
        return Err(ControlError::BadName("the name has a control character"));
    }
    Ok(name.to_owned())
}

/// `^[a-z0-9][a-z0-9-]{1,62}$`, checked without a regex engine.
fn valid_slug(slug: &str) -> bool {
    if !(2..=63).contains(&slug.len()) {
        return false;
    }
    slug.bytes().enumerate().all(|(i, c)| {
        let alnum = c.is_ascii_lowercase() || c.is_ascii_digit();
        if i == 0 { alnum } else { alnum || c == b'-' }
    })
}

/// The lowercase domain of an address (text after the last `@`), if the address is well formed.
fn email_domain(email: &str) -> Option<String> {
    match email.rsplit_once('@') {
        Some((local, domain)) if !local.is_empty() && !domain.is_empty() => {
            Some(domain.to_lowercase())
        }
        _ => None,
    }
}

#[async_trait]
impl TenantRegistry for MemoryRegistry {
    async fn create(&self, tenant: Tenant) -> Result<(), ControlError> {
        lock(&self.inner).insert(tenant)
    }

    async fn get(&self, id: TenantId) -> Result<Option<Tenant>, ControlError> {
        Ok(lock(&self.inner).get(id))
    }

    async fn by_slug(&self, slug: &str) -> Result<Option<Tenant>, ControlError> {
        Ok(lock(&self.inner).by_slug(slug))
    }

    async fn by_email(&self, email: &str) -> Result<Option<Tenant>, ControlError> {
        Ok(lock(&self.inner).by_email(email))
    }

    async fn set_status(&self, id: TenantId, status: TenantStatus) -> Result<(), ControlError> {
        lock(&self.inner).set_status(id, status)
    }

    async fn set_name(&self, id: TenantId, name: &str) -> Result<Tenant, ControlError> {
        lock(&self.inner).set_name(id, name)
    }

    async fn list(&self) -> Result<Vec<Tenant>, ControlError> {
        Ok(lock(&self.inner).list())
    }

    async fn model_settings(
        &self,
        id: TenantId,
    ) -> Result<Option<TenantModelSettings>, ControlError> {
        Ok(lock(&self.inner).model_settings(id))
    }

    async fn set_model_settings(
        &self,
        id: TenantId,
        settings: Option<TenantModelSettings>,
    ) -> Result<(), ControlError> {
        lock(&self.inner).set_model_settings(id, settings)
    }
}

/// Builds the request context for an authenticated person. Refuses non-active tenants.
pub fn tenant_ctx(tenant: &Tenant, actor: Actor) -> Result<TenantCtx, ControlError> {
    if tenant.status != TenantStatus::Active {
        return Err(ControlError::TenantNotActive(tenant.status));
    }
    Ok(TenantCtx::new(tenant.id, tenant.region.clone(), actor))
}
