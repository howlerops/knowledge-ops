use crate::http;
use crate::{Embedder, ModelError, ProviderInfo};
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt;

/// OpenAI-compatible `/v1/embeddings` endpoint.
pub struct OpenAiCompatEmbedder {
    base_url: String,
    api_key: Option<String>,
    model: String,
    dimensions: usize,
    self_hosted: bool,
    covered: bool,
    client: reqwest::Client,
}

impl fmt::Debug for OpenAiCompatEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatEmbedder")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("dimensions", &self.dimensions)
            .field("self_hosted", &self.self_hosted)
            .field("covered_by_agreement", &self.covered)
            .finish()
    }
}

impl OpenAiCompatEmbedder {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        dimensions: usize,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key,
            model: model.into(),
            dimensions,
            self_hosted: false,
            covered: false,
            client: http::client(),
        }
    }

    pub fn self_hosted(mut self, yes: bool) -> Self {
        self.self_hosted = yes;
        self
    }

    pub fn covered_by_agreement(mut self, yes: bool) -> Self {
        self.covered = yes;
        self
    }
}

#[async_trait]
impl Embedder for OpenAiCompatEmbedder {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "openai-compat".into(),
            model: self.model.clone(),
            self_hosted: self.self_hosted,
            covered_by_agreement: self.covered,
        }
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        let body = json!({"model": self.model, "input": texts});
        let mut rb = self
            .client
            .post(http::join(&self.base_url, "/v1/embeddings"))
            .header("content-type", "application/json")
            .body(body.to_string());
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let v = http::send(rb, self.api_key.as_deref()).await?;
        let data = v
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| ModelError::InvalidResponse("missing `data` array".into()))?;
        let mut rows: Vec<(u64, Vec<f32>)> = Vec::with_capacity(data.len());
        for (pos, item) in data.iter().enumerate() {
            let idx = item
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or(pos as u64);
            let emb = item
                .get("embedding")
                .and_then(Value::as_array)
                .ok_or_else(|| ModelError::InvalidResponse("missing embedding".into()))?;
            let vec: Option<Vec<f32>> = emb.iter().map(|x| x.as_f64().map(|f| f as f32)).collect();
            let vec =
                vec.ok_or_else(|| ModelError::InvalidResponse("non-numeric embedding".into()))?;
            if vec.len() != self.dimensions {
                return Err(ModelError::InvalidResponse(format!(
                    "expected {} dimensions, got {}",
                    self.dimensions,
                    vec.len()
                )));
            }
            rows.push((idx, vec));
        }
        if rows.len() != texts.len() {
            return Err(ModelError::InvalidResponse(format!(
                "expected {} embeddings, got {}",
                texts.len(),
                rows.len()
            )));
        }
        rows.sort_by_key(|(i, _)| *i);
        Ok(rows.into_iter().map(|(_, v)| v).collect())
    }
}

/// Deterministic local embedder: hashed bag of words, L2-normalised.
#[derive(Debug, Clone)]
pub struct HashEmbedder {
    dimensions: usize,
}

impl HashEmbedder {
    pub fn new(dimensions: usize) -> Self {
        Self { dimensions }
    }

    fn embed_one(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0f32; self.dimensions];
        if self.dimensions == 0 {
            return v;
        }
        for word in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let digest = Sha256::digest(word.to_lowercase().as_bytes());
            let mut b = [0u8; 8];
            b.copy_from_slice(&digest[..8]);
            let slot = (u64::from_le_bytes(b) % self.dimensions as u64) as usize;
            if let Some(x) = v.get_mut(slot) {
                *x += 1.0;
            }
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for x in &mut v {
                *x /= norm;
            }
        }
        v
    }
}

#[async_trait]
impl Embedder for HashEmbedder {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "hash".into(),
            model: format!("hash-bow-{}", self.dimensions),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Ok(texts.iter().map(|t| self.embed_one(t)).collect())
    }
}

/// Cosine similarity; 0.0 for mismatched lengths or zero vectors.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}
