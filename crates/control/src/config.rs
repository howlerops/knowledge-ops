//! Per-tenant model configuration, secrets and construction of the tenant's `ModelSet`.

use std::fmt;
use std::sync::Arc;

use ko_models::{
    AnthropicChat, ChatModel, Embedder, HashEmbedder, ModelSet, OpenAiCompatChat,
    OpenAiCompatEmbedder,
};
use serde::{Deserialize, Serialize};

use crate::{ControlError, Tenant};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProviderConfig {
    Anthropic {
        model: String,
        covered_by_agreement: bool,
    },
    OpenAiCompat {
        base_url: String,
        model: String,
        self_hosted: bool,
        covered_by_agreement: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingConfig {
    pub base_url: String,
    pub model: String,
    pub dimensions: usize,
    pub self_hosted: bool,
    pub covered_by_agreement: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub chat: ProviderConfig,
    /// `None` -> `HashEmbedder(256)`.
    pub embeddings: Option<EmbeddingConfig>,
}

impl ModelConfig {
    /// Hosted Claude, not covered by an agreement.
    pub fn default_hosted() -> Self {
        Self {
            chat: ProviderConfig::Anthropic {
                model: "claude-sonnet-5-5".to_string(),
                covered_by_agreement: false,
            },
            embeddings: None,
        }
    }
}

/// API keys. Never stored in `ModelConfig`; `Debug` is redacted and there is no `Serialize`.
#[derive(Clone, Default)]
pub struct ModelSecrets {
    pub chat_api_key: Option<String>,
    pub embeddings_api_key: Option<String>,
}

impl fmt::Debug for ModelSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redact = |k: &Option<String>| k.as_ref().map(|_| "<redacted>");
        f.debug_struct("ModelSecrets")
            .field("chat_api_key", &redact(&self.chat_api_key))
            .field("embeddings_api_key", &redact(&self.embeddings_api_key))
            .finish()
    }
}

/// Builds the tenant's ModelSet and enforces regulated mode (`ModelSet::validate`).
pub fn build_models(
    tenant: &Tenant,
    config: &ModelConfig,
    secrets: &ModelSecrets,
) -> Result<ModelSet, ControlError> {
    let chat: Arc<dyn ChatModel> = match &config.chat {
        ProviderConfig::Anthropic {
            model,
            covered_by_agreement,
        } => {
            let key = secrets
                .chat_api_key
                .clone()
                .ok_or(ControlError::MissingSecret("chat_api_key"))?;
            Arc::new(
                AnthropicChat::new(key, model.clone()).covered_by_agreement(*covered_by_agreement),
            )
        }
        ProviderConfig::OpenAiCompat {
            base_url,
            model,
            self_hosted,
            covered_by_agreement,
        } => Arc::new(
            OpenAiCompatChat::new(
                base_url.clone(),
                secrets.chat_api_key.clone(),
                model.clone(),
            )
            .self_hosted(*self_hosted)
            .covered_by_agreement(*covered_by_agreement),
        ),
    };

    let embedder: Arc<dyn Embedder> = match &config.embeddings {
        Some(e) => Arc::new(
            OpenAiCompatEmbedder::new(
                e.base_url.clone(),
                secrets.embeddings_api_key.clone(),
                e.model.clone(),
                e.dimensions,
            )
            .self_hosted(e.self_hosted)
            .covered_by_agreement(e.covered_by_agreement),
        ),
        None => Arc::new(HashEmbedder::new(256)),
    };

    let models = ModelSet {
        chat,
        embedder,
        stt: None,
        tts: None,
    };
    models.validate(tenant.regulated)?;
    Ok(models)
}
