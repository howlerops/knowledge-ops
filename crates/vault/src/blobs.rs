//! Blob storage for wrapped keys and ciphertexts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use ko_kernel::TenantId;

use crate::crypto;
use crate::error::VaultError;

/// Where wrapped keys and ciphertexts live. Every operation is scoped to one tenant: a tenant
/// can never see another's blobs.
#[async_trait]
pub trait Blobs: Send + Sync {
    async fn put(&self, tenant: TenantId, name: &str, bytes: &[u8]) -> Result<(), VaultError>;
    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<Vec<u8>>, VaultError>;
    async fn delete(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError>;
    async fn list(&self, tenant: TenantId, prefix: &str) -> Result<Vec<String>, VaultError>;
}

/// In-memory blobs, for tests and throwaway instances.
#[derive(Default)]
pub struct MemoryBlobs {
    inner: Mutex<BTreeMap<(TenantId, String), Vec<u8>>>,
}

impl MemoryBlobs {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<(TenantId, String), Vec<u8>>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl std::fmt::Debug for MemoryBlobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryBlobs").finish_non_exhaustive()
    }
}

#[async_trait]
impl Blobs for MemoryBlobs {
    async fn put(&self, tenant: TenantId, name: &str, bytes: &[u8]) -> Result<(), VaultError> {
        self.lock()
            .insert((tenant, name.to_owned()), bytes.to_vec());
        Ok(())
    }

    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(self.lock().get(&(tenant, name.to_owned())).cloned())
    }

    async fn delete(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError> {
        Ok(self.lock().remove(&(tenant, name.to_owned())).is_some())
    }

    async fn list(&self, tenant: TenantId, prefix: &str) -> Result<Vec<String>, VaultError> {
        Ok(self
            .lock()
            .keys()
            .filter(|(t, n)| *t == tenant && n.starts_with(prefix))
            .map(|(_, n)| n.clone())
            .collect())
    }
}

/// A directory of files: one subdirectory per tenant, one file per blob. Writes are atomic
/// (temp file, fsync, rename); files are created with mode 0600 and directories 0700.
#[derive(Debug, Clone)]
pub struct DirBlobs {
    root: PathBuf,
}

const MAX_FILE_NAME: usize = 255;

impl DirBlobs {
    /// Opens (creating if needed) the directory.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, VaultError> {
        let root = path.as_ref().to_path_buf();
        create_dir(&root)?;
        Ok(Self { root })
    }

    fn tenant_dir(&self, tenant: TenantId) -> PathBuf {
        self.root.join(tenant.as_uuid().to_string())
    }

    fn file(&self, tenant: TenantId, name: &str) -> Result<PathBuf, VaultError> {
        let escaped = escape(name);
        if escaped.is_empty() || escaped.len() > MAX_FILE_NAME {
            return Err(VaultError::InvalidName);
        }
        Ok(self.tenant_dir(tenant).join(escaped))
    }
}

/// Keeps ASCII letters, digits, `-` and `_`; everything else (including `.` and `/`) becomes
/// `%XX`, so a name can never be a path, `.`, `..` or a dot-file.
fn escape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn unescape(file: &str) -> Option<String> {
    let bytes = file.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = file.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn io(e: std::io::Error) -> VaultError {
    // Only the error kind: OS messages can embed paths.
    VaultError::Storage(format!("{:?}", e.kind()))
}

fn create_dir(path: &Path) -> Result<(), VaultError> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(path).map_err(io)
}

fn write_atomic(dir: &Path, final_path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    use std::io::Write;
    create_dir(dir)?;
    let mut tag = [0u8; 8];
    crypto::fill(&mut tag)?;
    let tmp = dir.join(format!(
        ".tmp-{}",
        tag.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let result = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, final_path)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(io(e));
    }
    // Best effort: persist the rename.
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, VaultError> + Send + 'static,
) -> Result<T, VaultError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| VaultError::Storage("task failed".to_owned()))?
}

#[async_trait]
impl Blobs for DirBlobs {
    async fn put(&self, tenant: TenantId, name: &str, bytes: &[u8]) -> Result<(), VaultError> {
        let path = self.file(tenant, name)?;
        let dir = self.tenant_dir(tenant);
        let bytes = bytes.to_vec();
        blocking(move || write_atomic(&dir, &path, &bytes)).await
    }

    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        let path = self.file(tenant, name)?;
        blocking(move || match std::fs::read(&path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(e)),
        })
        .await
    }

    async fn delete(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError> {
        let path = self.file(tenant, name)?;
        blocking(move || match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io(e)),
        })
        .await
    }

    async fn list(&self, tenant: TenantId, prefix: &str) -> Result<Vec<String>, VaultError> {
        let dir = self.tenant_dir(tenant);
        let prefix = prefix.to_owned();
        blocking(move || {
            let rd = match std::fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(io(e)),
            };
            let mut out = Vec::new();
            for entry in rd {
                let entry = entry.map_err(io)?;
                let file = entry.file_name();
                let Some(file) = file.to_str() else { continue };
                if file.starts_with('.') {
                    continue;
                }
                if let Some(name) = unescape(file)
                    && name.starts_with(&prefix)
                {
                    out.push(name);
                }
            }
            out.sort();
            Ok(out)
        })
        .await
    }
}
