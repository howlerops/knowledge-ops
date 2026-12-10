//! Tenant registry, provisioning, metering. CLOSED.

mod config;
mod error;
mod file_registry;
mod hosts;
mod meter;
mod secrets;
mod settings;
mod tenant;

pub use config::{EmbeddingConfig, ModelConfig, ModelSecrets, ProviderConfig, build_models};
pub use error::ControlError;
pub use file_registry::FileRegistry;
pub use hosts::{
    BaseUrlError, EgressError, GuardedChat, HostPolicy, Resolver, SystemResolver, TenantEgress,
    check_base_url, check_resolved, check_resolved_with, is_private_ip,
};
pub use meter::{MemoryMeter, Meter, MeteredChat, Metric, UsageEvent};
pub use secrets::{CHAT_API_KEY, EnvSecrets, MemorySecrets, SecretStore};
pub use settings::{TenantModelSettings, build_tenant_models};
pub use tenant::{
    MAX_TENANT_NAME_CHARS, MemoryRegistry, Tenant, TenantRegistry, TenantStatus, tenant_ctx,
    validate_tenant_name,
};
