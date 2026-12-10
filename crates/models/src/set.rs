use crate::{
    ChatModel, Embedder, HashEmbedder, ModelError, ProviderInfo, SpeechToText, TextToSpeech,
};
use std::sync::Arc;

/// The models a tenant's engine uses.
#[derive(Clone)]
pub struct ModelSet {
    pub chat: Arc<dyn ChatModel>,
    pub embedder: Arc<dyn Embedder>,
    pub stt: Option<Arc<dyn SpeechToText>>,
    pub tts: Option<Arc<dyn TextToSpeech>>,
}

impl std::fmt::Debug for ModelSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelSet")
            .field("chat", &self.chat.info())
            .field("embedder", &self.embedder.info())
            .field("stt", &self.stt.as_ref().map(|s| s.info()))
            .field("tts", &self.tts.as_ref().map(|s| s.info()))
            .finish()
    }
}

impl ModelSet {
    /// Fully offline set: the given chat model + HashEmbedder(256), no speech.
    pub fn offline(chat: Arc<dyn ChatModel>) -> Self {
        Self {
            chat,
            embedder: Arc::new(HashEmbedder::new(256)),
            stt: None,
            tts: None,
        }
    }

    /// In regulated mode every provider must be self-hosted or covered by an agreement.
    pub fn validate(&self, regulated: bool) -> Result<(), ModelError> {
        if !regulated {
            return Ok(());
        }
        let mut infos: Vec<(&str, ProviderInfo)> = vec![
            ("chat", self.chat.info()),
            ("embedder", self.embedder.info()),
        ];
        if let Some(s) = &self.stt {
            infos.push(("stt", s.info()));
        }
        if let Some(t) = &self.tts {
            infos.push(("tts", t.info()));
        }
        for (slot, i) in infos {
            if !i.self_hosted && !i.covered_by_agreement {
                return Err(ModelError::NotPermitted(format!(
                    "{slot} provider `{}` (model `{}`) is neither self-hosted nor covered by an agreement",
                    i.name, i.model
                )));
            }
        }
        Ok(())
    }
}
