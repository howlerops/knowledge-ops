//! Tenant registry, provisioning, metering. CLOSED.

mod config;
mod error;
mod file_registry;
mod meter;
mod tenant;

pub use config::{EmbeddingConfig, ModelConfig, ModelSecrets, ProviderConfig, build_models};
pub use error::ControlError;
pub use file_registry::FileRegistry;
pub use meter::{MemoryMeter, Meter, MeteredChat, Metric, UsageEvent};
pub use tenant::{MemoryRegistry, Tenant, TenantRegistry, TenantStatus, tenant_ctx};
