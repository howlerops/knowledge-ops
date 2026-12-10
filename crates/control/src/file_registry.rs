//! `FileRegistry`: a tenant registry persisted as one JSON file (dev and single-node path).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use ko_kernel::TenantId;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::tenant::TenantTable;
use crate::{ControlError, Tenant, TenantModelSettings, TenantRegistry, TenantStatus};

/// Tenant registry stored in one JSON file. Same rules as `MemoryRegistry`.
///
/// Every mutation rewrites the file atomically (temp file in the same directory, fsync,
/// rename) before it becomes visible in memory, so a failed write leaves both unchanged.
/// Clones share state. Safe under concurrent use within one process; two processes on one
/// file are unsupported.
#[derive(Debug, Clone)]
pub struct FileRegistry {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    table: Mutex<TenantTable>,
}

fn backend(what: &str, path: &Path, e: impl std::fmt::Display) -> ControlError {
    ControlError::Backend(format!("{what} {}: {e}", path.display()))
}

/// The file: the current form is an object; a file written before model settings existed is a
/// bare list of tenants and loads with no settings.
#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Current {
        tenants: Vec<Tenant>,
        #[serde(default)]
        model_settings: Vec<StoredSettings>,
    },
    Legacy(Vec<Tenant>),
}

#[derive(Serialize, Deserialize)]
struct StoredSettings {
    tenant: TenantId,
    settings: TenantModelSettings,
}

#[derive(Serialize)]
struct StoredOut<'a> {
    tenants: &'a [Tenant],
    model_settings: Vec<StoredSettings>,
}

fn read_table(path: &Path) -> Result<TenantTable, ControlError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(TenantTable::default()),
        Err(e) => return Err(backend("cannot read registry", path, e)),
    };
    let stored: Stored =
        serde_json::from_slice(&bytes).map_err(|e| backend("malformed registry file", path, e))?;
    let (tenants, settings) = match stored {
        Stored::Legacy(tenants) => (tenants, Vec::new()),
        Stored::Current {
            tenants,
            model_settings,
        } => (
            tenants,
            model_settings
                .into_iter()
                .map(|s| (s.tenant, s.settings))
                .collect(),
        ),
    };
    TenantTable::from_parts(tenants, settings)
        .map_err(|e| backend("invalid registry file", path, e))
}

fn write_table(path: &Path, table: &TenantTable) -> Result<(), ControlError> {
    let tenants = table.list();
    let out = StoredOut {
        tenants: &tenants,
        model_settings: table
            .all_model_settings()
            .into_iter()
            .map(|(tenant, settings)| StoredSettings { tenant, settings })
            .collect(),
    };
    let bytes =
        serde_json::to_vec_pretty(&out).map_err(|e| backend("cannot encode registry", path, e))?;
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        // Make the rename durable. Best effort: not every platform can fsync a directory.
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
            && let Ok(d) = std::fs::File::open(dir)
        {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(backend("cannot write registry", path, e));
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ControlError> + Send + 'static,
) -> Result<T, ControlError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ControlError::Backend(format!("registry task failed: {e}")))?
}

impl FileRegistry {
    /// Opens the registry at `path`. A missing file is an empty registry; an unreadable or
    /// malformed file is `ControlError::Backend` and is left untouched.
    pub async fn open(path: impl Into<PathBuf>) -> Result<Self, ControlError> {
        let path: PathBuf = path.into();
        let p = path.clone();
        let table = blocking(move || read_table(&p)).await?;
        Ok(Self {
            inner: Arc::new(Inner {
                path,
                table: Mutex::new(table),
            }),
        })
    }

    /// Applies `f` to a copy of the table, persists the copy, then publishes it.
    async fn mutate<T>(
        &self,
        f: impl FnOnce(&mut TenantTable) -> Result<T, ControlError>,
    ) -> Result<T, ControlError> {
        let mut guard = self.inner.table.lock().await;
        let mut next = guard.clone();
        let out = f(&mut next)?;
        let path = self.inner.path.clone();
        let to_write = next.clone();
        blocking(move || write_table(&path, &to_write)).await?;
        *guard = next;
        Ok(out)
    }
}

#[async_trait]
impl TenantRegistry for FileRegistry {
    async fn create(&self, tenant: Tenant) -> Result<(), ControlError> {
        self.mutate(|t| t.insert(tenant)).await
    }

    async fn get(&self, id: TenantId) -> Result<Option<Tenant>, ControlError> {
        Ok(self.inner.table.lock().await.get(id))
    }

    async fn by_slug(&self, slug: &str) -> Result<Option<Tenant>, ControlError> {
        Ok(self.inner.table.lock().await.by_slug(slug))
    }

    async fn by_email(&self, email: &str) -> Result<Option<Tenant>, ControlError> {
        Ok(self.inner.table.lock().await.by_email(email))
    }

    async fn set_status(&self, id: TenantId, status: TenantStatus) -> Result<(), ControlError> {
        self.mutate(|t| t.set_status(id, status)).await
    }

    async fn set_name(&self, id: TenantId, name: &str) -> Result<Tenant, ControlError> {
        self.mutate(|t| t.set_name(id, name)).await
    }

    async fn list(&self) -> Result<Vec<Tenant>, ControlError> {
        Ok(self.inner.table.lock().await.list())
    }

    async fn model_settings(
        &self,
        id: TenantId,
    ) -> Result<Option<TenantModelSettings>, ControlError> {
        Ok(self.inner.table.lock().await.model_settings(id))
    }

    async fn set_model_settings(
        &self,
        id: TenantId,
        settings: Option<TenantModelSettings>,
    ) -> Result<(), ControlError> {
        self.mutate(|t| t.set_model_settings(id, settings)).await
    }
}
