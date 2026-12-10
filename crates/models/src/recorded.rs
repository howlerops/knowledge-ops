use crate::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo};
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::Arc;

/// Replays recorded responses from `<dir>/<fingerprint>.json`; can also record.
pub struct RecordedChat {
    dir: PathBuf,
    inner: Option<Arc<dyn ChatModel>>,
}

impl std::fmt::Debug for RecordedChat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordedChat")
            .field("dir", &self.dir)
            .field("recording", &self.inner.is_some())
            .finish()
    }
}

impl RecordedChat {
    /// Missing fixture yields `NoFixture`.
    pub fn replay(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            inner: None,
        }
    }

    /// Call `inner`, save the response, return it.
    pub fn record(dir: impl Into<PathBuf>, inner: Arc<dyn ChatModel>) -> Self {
        Self {
            dir: dir.into(),
            inner: Some(inner),
        }
    }
}

#[async_trait]
impl ChatModel for RecordedChat {
    /// Replaying is offline (nothing to pin); recording would dial through `inner`, which is
    /// refused here.
    async fn chat_pinned(
        &self,
        request: ChatRequest,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        if self.inner.is_some() {
            return Err(ModelError::NotPermitted(
                "a recording provider cannot be pinned to a checked address".into(),
            ));
        }
        self.chat(request).await
    }

    async fn chat_via_proxy(
        &self,
        request: ChatRequest,
        _proxy: &crate::EgressProxy,
    ) -> Result<ChatResponse, ModelError> {
        if self.inner.is_some() {
            return Err(ModelError::NotPermitted(
                "a recording provider cannot go through an egress proxy".into(),
            ));
        }
        self.chat(request).await
    }

    fn info(&self) -> ProviderInfo {
        match &self.inner {
            Some(inner) => inner.info(),
            None => ProviderInfo {
                name: "recorded".into(),
                model: "recorded".into(),
                self_hosted: true,
                covered_by_agreement: false,
            },
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let path = self.dir.join(format!("{}.json", request.fingerprint()));
        match &self.inner {
            None => {
                let bytes = std::fs::read(&path).map_err(|_| {
                    ModelError::NoFixture(format!(
                        "no fixture {} for purpose {:?}",
                        path.display(),
                        request.purpose
                    ))
                })?;
                serde_json::from_slice(&bytes).map_err(|e| {
                    ModelError::InvalidResponse(format!(
                        "fixture {} unreadable: {e}",
                        path.display()
                    ))
                })
            }
            Some(inner) => {
                let resp = inner.chat(request).await?;
                let io_err = |e: std::io::Error| {
                    ModelError::InvalidResponse(format!("cannot write fixture: {e}"))
                };
                std::fs::create_dir_all(&self.dir).map_err(io_err)?;
                let text = serde_json::to_string_pretty(&resp)
                    .map_err(|e| ModelError::InvalidResponse(e.to_string()))?;
                std::fs::write(&path, text).map_err(io_err)?;
                Ok(resp)
            }
        }
    }
}
