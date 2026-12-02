#![allow(clippy::unwrap_used)]

mod common;
use common::tenant;

use ko_control::{ModelConfig, ModelSecrets, TenantStatus, build_models};

const CHAT_KEY: &str = "sk-chat-secret-123";
const EMBED_KEY: &str = "sk-embed-secret-456";

#[test]
fn secrets_redacted() {
    let secrets = ModelSecrets {
        chat_api_key: Some(CHAT_KEY.into()),
        embeddings_api_key: Some(EMBED_KEY.into()),
    };
    let debug = format!("{secrets:?}");
    assert!(!debug.contains(CHAT_KEY));
    assert!(!debug.contains(EMBED_KEY));
    assert!(debug.contains("redacted"));

    // Errors that involve secrets never echo them.
    let t = tenant("acme", &[], true, TenantStatus::Active);
    let err =
        build_models(&t, &ModelConfig::default_hosted(), &ModelSecrets::default()).unwrap_err();
    assert!(!format!("{err:?}").contains(CHAT_KEY));
    // Refused by regulated mode (not covered), so the error must not carry the key.
    let err = build_models(&t, &ModelConfig::default_hosted(), &secrets).unwrap_err();
    assert!(!err.to_string().contains(CHAT_KEY));
    assert!(!format!("{err:?}").contains(CHAT_KEY));

    // The provider's own Debug output redacts the key too.
    let models = build_models(
        &tenant("open", &[], false, TenantStatus::Active),
        &ModelConfig::default_hosted(),
        &secrets,
    )
    .unwrap();
    assert!(!format!("{models:?}").contains(CHAT_KEY));
}
