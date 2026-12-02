#![allow(clippy::unwrap_used)]

mod common;
use common::tenant;

use ko_control::{
    ControlError, EmbeddingConfig, ModelConfig, ModelSecrets, ProviderConfig, TenantStatus,
    build_models,
};
use ko_models::ModelError;

#[test]
fn build_models_missing_secret() {
    let t = tenant("acme", &[], false, TenantStatus::Active);
    let err =
        build_models(&t, &ModelConfig::default_hosted(), &ModelSecrets::default()).unwrap_err();
    assert!(matches!(err, ControlError::MissingSecret("chat_api_key")));

    // OpenAI-compatible endpoints work without a key.
    let cfg = ModelConfig {
        chat: ProviderConfig::OpenAiCompat {
            base_url: "http://llm.internal:8000".into(),
            model: "local".into(),
            self_hosted: true,
            covered_by_agreement: false,
        },
        embeddings: None,
    };
    let models = build_models(&t, &cfg, &ModelSecrets::default()).unwrap();
    assert_eq!(models.chat.info().model, "local");
    assert_eq!(models.embedder.dimensions(), 256);
}

#[test]
fn build_models_regulated_mode() {
    let regulated = tenant("acme", &[], true, TenantStatus::Active);
    let secrets = ModelSecrets {
        chat_api_key: Some("sk-test-key".into()),
        embeddings_api_key: None,
    };

    // Hosted, not covered: refused.
    let err = build_models(&regulated, &ModelConfig::default_hosted(), &secrets).unwrap_err();
    assert!(matches!(
        err,
        ControlError::Model(ModelError::NotPermitted(_))
    ));

    // Same config covered by an agreement: accepted.
    let covered = ModelConfig {
        chat: ProviderConfig::Anthropic {
            model: "claude-sonnet-5-5".into(),
            covered_by_agreement: true,
        },
        embeddings: None,
    };
    let models = build_models(&regulated, &covered, &secrets).unwrap();
    assert!(models.chat.info().covered_by_agreement);

    // Self-hosted OpenAI-compatible chat: accepted.
    let self_hosted = ModelConfig {
        chat: ProviderConfig::OpenAiCompat {
            base_url: "http://llm.internal:8000".into(),
            model: "local".into(),
            self_hosted: true,
            covered_by_agreement: false,
        },
        embeddings: None,
    };
    build_models(&regulated, &self_hosted, &ModelSecrets::default()).unwrap();

    // A non-covered hosted embedder is refused in regulated mode too.
    let bad_embed = ModelConfig {
        chat: ProviderConfig::OpenAiCompat {
            base_url: "http://llm.internal:8000".into(),
            model: "local".into(),
            self_hosted: true,
            covered_by_agreement: false,
        },
        embeddings: Some(EmbeddingConfig {
            base_url: "https://embed.example.test".into(),
            model: "embed-1".into(),
            dimensions: 768,
            self_hosted: false,
            covered_by_agreement: false,
        }),
    };
    assert!(matches!(
        build_models(&regulated, &bad_embed, &ModelSecrets::default()),
        Err(ControlError::Model(ModelError::NotPermitted(_)))
    ));

    // The same embedder is fine for an unregulated tenant.
    let open = tenant("open", &[], false, TenantStatus::Active);
    let models = build_models(&open, &bad_embed, &ModelSecrets::default()).unwrap();
    assert_eq!(models.embedder.dimensions(), 768);
}
