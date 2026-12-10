//! `SecretStore` over the vault: provider keys that survive a restart.

use std::sync::Arc;

use async_trait::async_trait;
use ko_control::{ControlError, SecretStore};
use ko_kernel::TenantId;
use ko_vault::{Vault, VaultError};

/// Tenant secrets (for example the chat provider key) sealed in a [`Vault`]: encrypted under a
/// per-secret data key, stored in the vault's blob store, so a new process over the same vault
/// reads them back. Errors carry the vault's fixed messages, never a value.
#[derive(Clone)]
pub struct VaultSecrets {
    vault: Arc<Vault>,
}

impl VaultSecrets {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self { vault }
    }
}

impl std::fmt::Debug for VaultSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultSecrets")
    }
}

fn backend(e: VaultError) -> ControlError {
    ControlError::Backend(e.to_string())
}

#[async_trait]
impl SecretStore for VaultSecrets {
    async fn put(&self, tenant: TenantId, name: &str, value: &str) -> Result<(), ControlError> {
        self.vault
            .put_secret(tenant, name, value)
            .await
            .map_err(backend)
    }

    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<String>, ControlError> {
        self.vault.get_secret(tenant, name).await.map_err(backend)
    }

    async fn delete(&self, tenant: TenantId, name: &str) -> Result<(), ControlError> {
        self.vault
            .delete_secret(tenant, name)
            .await
            .map(|_| ())
            .map_err(backend)
    }

    async fn exists(&self, tenant: TenantId, name: &str) -> Result<bool, ControlError> {
        self.vault.has_secret(tenant, name).await.map_err(backend)
    }
}
