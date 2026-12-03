//! Key wrapping.

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use ko_kernel::TenantId;
use sha2::Sha256;

use crate::crypto::{self, KEY_LEN, NONCE_LEN, SecretKey};
use crate::error::VaultError;

/// Wraps and unwraps data keys. Production implementations call a cloud KMS.
#[async_trait]
pub trait Kms: Send + Sync {
    async fn wrap(&self, tenant: TenantId, plaintext_key: &[u8]) -> Result<Vec<u8>, VaultError>;
    async fn unwrap(&self, tenant: TenantId, wrapped: &[u8]) -> Result<Vec<u8>, VaultError>;
}

/// One master key from configuration; per-tenant wrapping keys are derived from it with
/// HKDF-SHA256.
///
/// For single-node and development use only: the master key lives in the process and in its
/// configuration, so anyone who can read both the blobs and the master key can read
/// everything. Use a cloud KMS implementation of [`Kms`] where that matters.
pub struct LocalKms {
    master: SecretKey,
}

impl LocalKms {
    pub fn from_master_key(key: &[u8; 32]) -> Self {
        Self {
            master: SecretKey::from_array(*key),
        }
    }

    /// Reads a base64 (standard alphabet) 32-byte master key from the environment variable.
    /// Errors never include the value.
    pub fn from_env(var: &str) -> Result<Self, VaultError> {
        let raw = std::env::var(var).map_err(|_| VaultError::BadMasterKey)?;
        Self::from_base64(&raw)
    }

    /// Parses a base64 (standard alphabet) 32-byte master key. Errors never include the value.
    pub fn from_base64(encoded: &str) -> Result<Self, VaultError> {
        let bytes = STANDARD
            .decode(encoded.trim())
            .map_err(|_| VaultError::BadMasterKey)?;
        let key: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::BadMasterKey)?;
        Ok(Self::from_master_key(&key))
    }

    /// A random master key, for tests and throwaway instances.
    pub fn generate() -> Self {
        let mut key = [0u8; 32];
        rand::fill(&mut key[..]);
        Self::from_master_key(&key)
    }

    fn tenant_key(&self, tenant: TenantId) -> Result<SecretKey, VaultError> {
        let hk = Hkdf::<Sha256>::new(None, self.master.as_bytes());
        let mut okm = [0u8; KEY_LEN];
        let mut info = b"ko-vault/tenant-key/v1/".to_vec();
        info.extend_from_slice(tenant.as_uuid().as_bytes());
        hk.expand(&info, &mut okm)
            .map_err(|_| VaultError::Kms("key derivation failed".to_owned()))?;
        SecretKey::from_slice(&okm)
    }
}

impl std::fmt::Debug for LocalKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalKms(<redacted>)")
    }
}

fn wrap_aad(tenant: TenantId) -> Vec<u8> {
    let mut aad = b"ko-vault/wrap/v1/".to_vec();
    aad.extend_from_slice(tenant.as_uuid().as_bytes());
    aad
}

#[async_trait]
impl Kms for LocalKms {
    async fn wrap(&self, tenant: TenantId, plaintext_key: &[u8]) -> Result<Vec<u8>, VaultError> {
        let key = self.tenant_key(tenant)?;
        let (nonce, ct) = crypto::encrypt(key.as_bytes(), &wrap_aad(tenant), plaintext_key)?;
        let mut out = nonce;
        out.extend_from_slice(&ct);
        Ok(out)
    }

    async fn unwrap(&self, tenant: TenantId, wrapped: &[u8]) -> Result<Vec<u8>, VaultError> {
        if wrapped.len() <= NONCE_LEN {
            return Err(VaultError::Decrypt);
        }
        let key = self.tenant_key(tenant)?;
        let (nonce, ct) = wrapped.split_at(NONCE_LEN);
        crypto::decrypt(key.as_bytes(), &wrap_aad(tenant), nonce, ct)
    }
}
