//! Tenant records, the tenant registry and request-context construction.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_kernel::{Actor, Region, TenantCtx, TenantId};
use serde::{Deserialize, Serialize};

use crate::ControlError;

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
    /// Sorted by slug.
    async fn list(&self) -> Result<Vec<Tenant>, ControlError>;
}

/// In-memory registry. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemoryRegistry {
    inner: Arc<Mutex<BTreeMap<TenantId, Tenant>>>,
}

impl MemoryRegistry {
    pub fn new() -> Self {
        Self::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `^[a-z0-9][a-z0-9-]{1,62}$`, checked without a regex engine.
fn valid_slug(slug: &str) -> bool {
    if !(2..=63).contains(&slug.len()) {
        return false;
    }
    slug.bytes().enumerate().all(|(i, c)| {
        let alnum = c.is_ascii_lowercase() || c.is_ascii_digit();
        if i == 0 {
            alnum
        } else {
            alnum || c == b'-'
        }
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
    async fn create(&self, mut tenant: Tenant) -> Result<(), ControlError> {
        if !valid_slug(&tenant.slug) {
            return Err(ControlError::BadSlug(tenant.slug));
        }
        tenant.domains = tenant.domains.iter().map(|d| d.to_lowercase()).collect();
        let mut map = lock(&self.inner);
        if map.values().any(|t| t.slug == tenant.slug) {
            return Err(ControlError::SlugTaken(tenant.slug));
        }
        if map.contains_key(&tenant.id) {
            return Err(ControlError::Backend(format!(
                "tenant id already exists: {}",
                tenant.id
            )));
        }
        for domain in &tenant.domains {
            if map.values().any(|t| t.domains.contains(domain)) {
                return Err(ControlError::DomainTaken(domain.clone()));
            }
        }
        map.insert(tenant.id, tenant);
        Ok(())
    }

    async fn get(&self, id: TenantId) -> Result<Option<Tenant>, ControlError> {
        Ok(lock(&self.inner).get(&id).cloned())
    }

    async fn by_slug(&self, slug: &str) -> Result<Option<Tenant>, ControlError> {
        Ok(lock(&self.inner).values().find(|t| t.slug == slug).cloned())
    }

    async fn by_email(&self, email: &str) -> Result<Option<Tenant>, ControlError> {
        let Some(domain) = email_domain(email) else {
            return Ok(None);
        };
        Ok(lock(&self.inner)
            .values()
            .find(|t| t.status == TenantStatus::Active && t.domains.contains(&domain))
            .cloned())
    }

    async fn set_status(&self, id: TenantId, status: TenantStatus) -> Result<(), ControlError> {
        let mut map = lock(&self.inner);
        let tenant = map.get_mut(&id).ok_or(ControlError::NotFound)?;
        tenant.status = status;
        Ok(())
    }

    async fn list(&self) -> Result<Vec<Tenant>, ControlError> {
        let mut out: Vec<Tenant> = lock(&self.inner).values().cloned().collect();
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        Ok(out)
    }
}

/// Builds the request context for an authenticated person. Refuses non-active tenants.
pub fn tenant_ctx(tenant: &Tenant, actor: Actor) -> Result<TenantCtx, ControlError> {
    if tenant.status != TenantStatus::Active {
        return Err(ControlError::TenantNotActive(tenant.status));
    }
    Ok(TenantCtx::new(tenant.id, tenant.region.clone(), actor))
}
