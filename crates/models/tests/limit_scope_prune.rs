//! Spec 0064: the process-wide limiter map does not grow with every scope ever seen. Own file
//! (own process) so no other test touches the map.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use async_trait::async_trait;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, ResilientChat, RetryPolicy,
    Usage, limiter_registry_len,
};

struct Quiet;

#[async_trait]
impl ChatModel for Quiet {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "prune".into(),
            model: "m".into(),
            self_hosted: false,
            covered_by_agreement: true,
        }
    }
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, ModelError> {
        Ok(ChatResponse {
            text: String::new(),
            json: None,
            usage: Usage::default(),
            model: "m".into(),
        })
    }
}

#[test]
fn the_map_does_not_keep_scopes_nobody_uses() {
    for i in 0..500 {
        let chat = ResilientChat::new(Arc::new(Quiet), RetryPolicy::default())
            .with_limit_scope(format!("tenant:{i}"));
        drop(chat);
    }
    // Entries of dead limiters go when the map is next used.
    let live = ResilientChat::new(Arc::new(Quiet), RetryPolicy::default()).with_limit_scope("last");
    assert!(limiter_registry_len() <= 3, "{}", limiter_registry_len());
    drop(live);
}
