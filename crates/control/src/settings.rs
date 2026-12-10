//! A tenant's own model-provider setting and how it becomes a `ModelSet`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_kernel::PersonId;
use ko_models::ModelSet;
use serde::{Deserialize, Serialize};

use crate::hosts::{GuardedChat, HostPolicy, check_base_url};
use crate::{ControlError, ModelConfig, ModelSecrets, ProviderConfig, Tenant, build_models};

/// What a tenant admin chose. Holds no secret: the key lives in a `SecretStore`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TenantModelSettings {
    pub provider: ProviderConfig,
    /// The preset the admin started from (`anthropic`, `openai`, `zai`, `self-hosted`,
    /// `custom`), for showing it again. Absent in settings written without one.
    #[serde(default)]
    pub preset: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: PersonId,
}

impl ProviderConfig {
    /// The model name.
    pub fn model(&self) -> &str {
        match self {
            ProviderConfig::Anthropic { model, .. }
            | ProviderConfig::OpenAiCompat { model, .. } => model,
        }
    }

    /// The provider as `ko_models::ProviderInfo::name` reports it.
    pub fn provider_name(&self) -> &'static str {
        match self {
            ProviderConfig::Anthropic { .. } => "anthropic",
            ProviderConfig::OpenAiCompat { .. } => "openai-compat",
        }
    }
}

/// Builds the tenant's `ModelSet` from its settings and key: checks the base URL, applies
/// regulated mode (`ModelSet::validate`), and wraps an OpenAI-compatible chat model so the
/// host it will contact is checked again, against the resolved address, on every call.
pub fn build_tenant_models(
    tenant: &Tenant,
    settings: &TenantModelSettings,
    api_key: Option<String>,
    policy: HostPolicy,
) -> Result<ModelSet, ControlError> {
    let config = ModelConfig {
        chat: settings.provider.clone(),
        embeddings: None,
    };
    let secrets = ModelSecrets {
        chat_api_key: api_key,
        embeddings_api_key: None,
    };
    let mut models = build_models(tenant, &config, &secrets)?;
    if let ProviderConfig::OpenAiCompat {
        base_url,
        self_hosted,
        ..
    } = &settings.provider
    {
        check_base_url(base_url, *self_hosted, policy)?;
        models.chat = Arc::new(GuardedChat::new(
            models.chat,
            base_url.clone(),
            *self_hosted,
            policy,
        ));
    }
    Ok(models)
}
