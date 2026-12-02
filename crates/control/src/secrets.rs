//! Tenant-scoped secret storage. Values never go in the registry or the graph.
//!
//! Nothing here implements `Debug` or `Serialize` for a value, and no error mentions one.
//! A production store (KMS-backed) is a later spec; `MemorySecrets` and `EnvSecrets` are for
//! dev servers and tests.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use ko_kernel::TenantId;

use crate::ControlError;

/// The name under which a tenant's chat provider key is stored.
pub const CHAT_API_KEY: &str = "chat_api_key";

#[async_trait]
pub trait SecretStore: Send + Sync {
    async fn put(&self, tenant: TenantId, name: &str, value: &str) -> Result<(), ControlError>;
    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<String>, ControlError>;
    async fn delete(&self, tenant: TenantId, name: &str) -> Result<(), ControlError>;
    async fn exists(&self, tenant: TenantId, name: &str) -> Result<bool, ControlError>;
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// In-memory store for dev and tests. Clones share state. The map is keyed by tenant, so one
/// tenant can never read another's value.
#[derive(Clone, Default)]
pub struct MemorySecrets {
    inner: Arc<Mutex<BTreeMap<(TenantId, String), String>>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SecretStore for MemorySecrets {
    async fn put(&self, tenant: TenantId, name: &str, value: &str) -> Result<(), ControlError> {
        lock(&self.inner).insert((tenant, name.to_owned()), value.to_owned());
        Ok(())
    }

    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<String>, ControlError> {
        Ok(lock(&self.inner).get(&(tenant, name.to_owned())).cloned())
    }

    async fn delete(&self, tenant: TenantId, name: &str) -> Result<(), ControlError> {
        lock(&self.inner).remove(&(tenant, name.to_owned()));
        Ok(())
    }

    async fn exists(&self, tenant: TenantId, name: &str) -> Result<bool, ControlError> {
        Ok(lock(&self.inner).contains_key(&(tenant, name.to_owned())))
    }
}

type Lookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Read-only store over the process environment, for dev servers that are given their key
/// as a variable. It serves exactly one tenant (so it is tenant-scoped like any store): the
/// secret `name` of that tenant is the variable `<PREFIX>_<NAME>` in upper case. Other
/// tenants have no secrets. `put` and `delete` are refused.
#[derive(Clone)]
pub struct EnvSecrets {
    tenant: TenantId,
    prefix: String,
    lookup: Lookup,
}

impl EnvSecrets {
    /// Reads the process environment.
    pub fn new(tenant: TenantId, prefix: &str) -> Self {
        Self::with_lookup(tenant, prefix, |name| {
            std::env::var(name).ok().filter(|v| !v.trim().is_empty())
        })
    }

    /// Reads through `lookup` instead of the environment (tests).
    pub fn with_lookup(
        tenant: TenantId,
        prefix: &str,
        lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            tenant,
            prefix: prefix.to_owned(),
            lookup: Arc::new(lookup),
        }
    }

    fn var(&self, name: &str) -> String {
        format!("{}_{}", self.prefix, name).to_ascii_uppercase()
    }
}

const READ_ONLY: &str = "the environment secret store is read-only";

#[async_trait]
impl SecretStore for EnvSecrets {
    async fn put(&self, _tenant: TenantId, _name: &str, _value: &str) -> Result<(), ControlError> {
        Err(ControlError::Backend(READ_ONLY.to_owned()))
    }

    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<String>, ControlError> {
        if tenant != self.tenant {
            return Ok(None);
        }
        Ok((self.lookup)(&self.var(name)))
    }

    async fn delete(&self, _tenant: TenantId, _name: &str) -> Result<(), ControlError> {
        Err(ControlError::Backend(READ_ONLY.to_owned()))
    }

    async fn exists(&self, tenant: TenantId, name: &str) -> Result<bool, ControlError> {
        Ok(self.get(tenant, name).await?.is_some())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn memory_round_trip_and_isolation() {
        let s = MemorySecrets::new();
        let (a, b) = (TenantId::new(), TenantId::new());
        s.put(a, CHAT_API_KEY, "sk-a").await.unwrap();
        assert_eq!(
            s.get(a, CHAT_API_KEY).await.unwrap().as_deref(),
            Some("sk-a")
        );
        assert!(s.exists(a, CHAT_API_KEY).await.unwrap());
        assert_eq!(s.get(b, CHAT_API_KEY).await.unwrap(), None);
        assert!(!s.exists(b, CHAT_API_KEY).await.unwrap());
        s.put(b, CHAT_API_KEY, "sk-b").await.unwrap();
        s.delete(a, CHAT_API_KEY).await.unwrap();
        assert_eq!(s.get(a, CHAT_API_KEY).await.unwrap(), None);
        assert_eq!(
            s.get(b, CHAT_API_KEY).await.unwrap().as_deref(),
            Some("sk-b")
        );
        // Deleting what is not there is fine; clones share state.
        s.delete(a, CHAT_API_KEY).await.unwrap();
        assert!(s.clone().exists(b, CHAT_API_KEY).await.unwrap());
    }

    #[tokio::test]
    async fn env_store_is_read_only_and_single_tenant() {
        let (a, b) = (TenantId::new(), TenantId::new());
        let s = EnvSecrets::with_lookup(a, "KO", |n| (n == "KO_CHAT_API_KEY").then(|| "k".into()));
        assert_eq!(s.get(a, CHAT_API_KEY).await.unwrap().as_deref(), Some("k"));
        assert!(s.exists(a, CHAT_API_KEY).await.unwrap());
        assert_eq!(s.get(b, CHAT_API_KEY).await.unwrap(), None);
        assert_eq!(s.get(a, "other").await.unwrap(), None);
        let err = s.put(a, CHAT_API_KEY, "v").await.unwrap_err();
        assert!(!err.to_string().contains('v') || err.to_string().contains("read-only"));
        assert!(s.delete(a, CHAT_API_KEY).await.is_err());
    }
}
