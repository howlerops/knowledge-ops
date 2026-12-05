//! The vault: named secrets and per-source content keys on top of a [`Kms`] and [`Blobs`].

use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use ko_kernel::TenantId;
use serde::{Deserialize, Serialize};

use crate::blobs::{Blobs, MemoryBlobs};
use crate::crypto::{self, ALG, SecretKey};
use crate::error::VaultError;
use crate::kms::{Kms, LocalKms};
use crate::sealed::{Sealed, b64};

const MAX_NAME: usize = 80;
const SECRET_PREFIX: &str = "secret/";
const KEY_PREFIX: &str = "key/";
const SHRED_PREFIX: &str = "shred/";

/// Envelope encryption: every secret and every content key id has its own random data key,
/// wrapped by the [`Kms`] and stored in the [`Blobs`]. Deleting a wrapped key makes what it
/// protected unrecoverable.
#[derive(Clone)]
pub struct Vault {
    kms: Arc<dyn Kms>,
    blobs: Arc<dyn Blobs>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault").finish_non_exhaustive()
    }
}

/// The stored form of a secret: its wrapped data key and the sealed value.
#[derive(Serialize, Deserialize)]
struct SecretRecord {
    v: u8,
    #[serde(with = "b64")]
    wrapped: Vec<u8>,
    #[serde(with = "b64")]
    nonce: Vec<u8>,
    #[serde(with = "b64")]
    ct: Vec<u8>,
    alg: String,
}

fn check_name(name: &str) -> Result<(), VaultError> {
    if name.is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(VaultError::InvalidName);
    }
    Ok(())
}

/// Associated data binds a ciphertext to its tenant, its purpose and its name.
fn aad(domain: &str, tenant: TenantId, name: &str) -> Vec<u8> {
    let mut a = format!("ko-vault/{domain}/v1/").into_bytes();
    a.extend_from_slice(tenant.as_uuid().as_bytes());
    a.extend_from_slice(name.as_bytes());
    a
}

impl Vault {
    pub fn new(kms: Arc<dyn Kms>, blobs: Arc<dyn Blobs>) -> Self {
        Self { kms, blobs }
    }

    /// A throwaway vault: a random [`LocalKms`] and [`MemoryBlobs`].
    pub fn in_memory() -> Self {
        Self::new(Arc::new(LocalKms::generate()), Arc::new(MemoryBlobs::new()))
    }

    // ---- named secrets -------------------------------------------------------------------

    pub async fn put_secret(
        &self,
        tenant: TenantId,
        name: &str,
        value: &str,
    ) -> Result<(), VaultError> {
        check_name(name)?;
        let key = SecretKey::random()?;
        let wrapped = self.kms.wrap(tenant, key.as_bytes()).await?;
        let (nonce, ct) = crypto::encrypt(
            key.as_bytes(),
            &aad("secret", tenant, name),
            value.as_bytes(),
        )?;
        let rec = SecretRecord {
            v: 1,
            wrapped,
            nonce,
            ct,
            alg: ALG.to_owned(),
        };
        let bytes = serde_json::to_vec(&rec).map_err(|_| VaultError::Encrypt)?;
        self.blobs
            .put(tenant, &format!("{SECRET_PREFIX}{name}"), &bytes)
            .await
    }

    pub async fn get_secret(
        &self,
        tenant: TenantId,
        name: &str,
    ) -> Result<Option<String>, VaultError> {
        check_name(name)?;
        let Some(bytes) = self
            .blobs
            .get(tenant, &format!("{SECRET_PREFIX}{name}"))
            .await?
        else {
            return Ok(None);
        };
        let rec: SecretRecord = serde_json::from_slice(&bytes).map_err(|_| VaultError::Corrupt)?;
        if rec.alg != ALG {
            return Err(VaultError::UnsupportedAlg);
        }
        let key = SecretKey::from_slice(&self.kms.unwrap(tenant, &rec.wrapped).await?)?;
        let pt = crypto::decrypt(
            key.as_bytes(),
            &aad("secret", tenant, name),
            &rec.nonce,
            &rec.ct,
        )?;
        String::from_utf8(pt)
            .map(Some)
            .map_err(|_| VaultError::Corrupt)
    }

    pub async fn delete_secret(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError> {
        check_name(name)?;
        self.blobs
            .delete(tenant, &format!("{SECRET_PREFIX}{name}"))
            .await
    }

    pub async fn has_secret(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError> {
        check_name(name)?;
        Ok(self
            .blobs
            .get(tenant, &format!("{SECRET_PREFIX}{name}"))
            .await?
            .is_some())
    }

    /// Names of the tenant's secrets (never values), sorted.
    pub async fn list_secrets(&self, tenant: TenantId) -> Result<Vec<String>, VaultError> {
        Ok(self
            .blobs
            .list(tenant, SECRET_PREFIX)
            .await?
            .into_iter()
            .filter_map(|n| n.strip_prefix(SECRET_PREFIX).map(str::to_owned))
            .collect())
    }

    // ---- content keys --------------------------------------------------------------------

    /// Encrypts `plaintext` under the data key of `key_id`, creating and storing the wrapped
    /// key on first use, and returns the ciphertext envelope to store wherever the caller
    /// likes. Sealing again under the same id reuses its key (with a fresh nonce), so a retried
    /// write does not orphan earlier ciphertexts. A shredded id cannot be sealed under.
    pub async fn seal(
        &self,
        tenant: TenantId,
        key_id: &str,
        plaintext: &[u8],
    ) -> Result<Sealed, VaultError> {
        check_name(key_id)?;
        if self.is_shredded(tenant, key_id).await? {
            return Err(VaultError::Shredded);
        }
        let key_blob = format!("{KEY_PREFIX}{key_id}");
        let key = match self.blobs.get(tenant, &key_blob).await? {
            Some(wrapped) => SecretKey::from_slice(&self.kms.unwrap(tenant, &wrapped).await?)?,
            None => {
                let key = SecretKey::random()?;
                let wrapped = self.kms.wrap(tenant, key.as_bytes()).await?;
                self.blobs.put(tenant, &key_blob, &wrapped).await?;
                key
            }
        };
        let (nonce, ciphertext) =
            crypto::encrypt(key.as_bytes(), &aad("content", tenant, key_id), plaintext)?;
        Ok(Sealed {
            nonce,
            ciphertext,
            alg: ALG.to_owned(),
        })
    }

    /// `Ok(None)` when the key has been shredded (or never existed). `Err` when the key exists
    /// but the envelope does not belong to this tenant and key id, or has been altered.
    pub async fn open(
        &self,
        tenant: TenantId,
        key_id: &str,
        sealed: &Sealed,
    ) -> Result<Option<Vec<u8>>, VaultError> {
        check_name(key_id)?;
        if sealed.alg != ALG {
            return Err(VaultError::UnsupportedAlg);
        }
        let Some(wrapped) = self
            .blobs
            .get(tenant, &format!("{KEY_PREFIX}{key_id}"))
            .await?
        else {
            return Ok(None);
        };
        let key = SecretKey::from_slice(&self.kms.unwrap(tenant, &wrapped).await?)?;
        crypto::decrypt(
            key.as_bytes(),
            &aad("content", tenant, key_id),
            &sealed.nonce,
            &sealed.ciphertext,
        )
        .map(Some)
    }

    /// Deletes the key, stamping the marker with the current time. Idempotent. After this
    /// `open` returns `None` forever. `true` when a key was deleted by this call.
    pub async fn shred(&self, tenant: TenantId, key_id: &str) -> Result<bool, VaultError> {
        self.shred_at(tenant, key_id, Utc::now()).await
    }

    /// [`Vault::shred`] with an explicit time for the marker (deterministic callers).
    pub async fn shred_at(
        &self,
        tenant: TenantId,
        key_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, VaultError> {
        check_name(key_id)?;
        let key_blob = format!("{KEY_PREFIX}{key_id}");
        let marker = format!("{SHRED_PREFIX}{key_id}");
        let has_key = self.blobs.get(tenant, &key_blob).await?.is_some();
        let has_marker = self.blobs.get(tenant, &marker).await?.is_some();
        if !has_key && !has_marker {
            return Ok(false);
        }
        // Marker first: a crash between the two steps leaves a shredded-looking key that the
        // next call deletes, never a deleted key without a marker.
        if !has_marker {
            let stamp = at.to_rfc3339_opts(SecondsFormat::Secs, true);
            self.blobs.put(tenant, &marker, stamp.as_bytes()).await?;
        }
        if has_key {
            self.blobs.delete(tenant, &key_blob).await?;
        }
        Ok(has_key)
    }

    /// `true` once the key was shredded; `false` for a live key and for one that never existed.
    pub async fn is_shredded(&self, tenant: TenantId, key_id: &str) -> Result<bool, VaultError> {
        check_name(key_id)?;
        Ok(self
            .blobs
            .get(tenant, &format!("{SHRED_PREFIX}{key_id}"))
            .await?
            .is_some())
    }

    /// When the key was shredded, if it was.
    pub async fn shredded_at(
        &self,
        tenant: TenantId,
        key_id: &str,
    ) -> Result<Option<DateTime<Utc>>, VaultError> {
        check_name(key_id)?;
        let Some(bytes) = self
            .blobs
            .get(tenant, &format!("{SHRED_PREFIX}{key_id}"))
            .await?
        else {
            return Ok(None);
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| VaultError::Corrupt)?;
        DateTime::parse_from_rfc3339(text)
            .map(|d| Some(d.with_timezone(&Utc)))
            .map_err(|_| VaultError::Corrupt)
    }

    /// `true` when a live key exists for the id.
    pub async fn has_key(&self, tenant: TenantId, key_id: &str) -> Result<bool, VaultError> {
        check_name(key_id)?;
        Ok(self
            .blobs
            .get(tenant, &format!("{KEY_PREFIX}{key_id}"))
            .await?
            .is_some())
    }
}
