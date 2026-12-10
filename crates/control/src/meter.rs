//! Usage metering: events, the `Meter` trait, an in-memory meter and a metered chat wrapper.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_kernel::TenantId;
use ko_models::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    InterviewTurns,
    SourcesIngested,
    InputTokens,
    OutputTokens,
    Questions,
    SkillRuns,
    StorageBytes,
    /// Seconds of audio sent to a speech-to-text provider (uploaded audio files). Recorded by
    /// the part of the upload vault that calls the provider; additive, so older rows still parse.
    TranscriptionSeconds,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub tenant: TenantId,
    pub metric: Metric,
    pub quantity: u64,
    pub at: DateTime<Utc>,
}

#[async_trait]
pub trait Meter: Send + Sync {
    async fn record(&self, event: UsageEvent);
    /// Total per metric for a tenant in `[from, to)`.
    async fn totals(
        &self,
        tenant: TenantId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> BTreeMap<Metric, u64>;
}

/// In-memory meter. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemoryMeter {
    events: Arc<Mutex<Vec<UsageEvent>>>,
}

impl MemoryMeter {
    pub fn new() -> Self {
        Self::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[async_trait]
impl Meter for MemoryMeter {
    async fn record(&self, event: UsageEvent) {
        lock(&self.events).push(event);
    }

    async fn totals(
        &self,
        tenant: TenantId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> BTreeMap<Metric, u64> {
        let mut out: BTreeMap<Metric, u64> = BTreeMap::new();
        for e in lock(&self.events)
            .iter()
            .filter(|e| e.tenant == tenant && e.at >= from && e.at < to)
        {
            let slot = out.entry(e.metric).or_insert(0);
            *slot = slot.saturating_add(e.quantity);
        }
        out
    }
}

/// Wraps a ChatModel and records token usage for one tenant after each successful call.
pub struct MeteredChat {
    inner: Arc<dyn ChatModel>,
    meter: Arc<dyn Meter>,
    tenant: TenantId,
}

impl MeteredChat {
    pub fn new(inner: Arc<dyn ChatModel>, meter: Arc<dyn Meter>, tenant: TenantId) -> Self {
        Self {
            inner,
            meter,
            tenant,
        }
    }
}

#[async_trait]
impl ChatModel for MeteredChat {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let response = self.inner.chat(request).await?;
        let at = Utc::now();
        self.meter
            .record(UsageEvent {
                tenant: self.tenant,
                metric: Metric::InputTokens,
                quantity: response.usage.input_tokens,
                at,
            })
            .await;
        self.meter
            .record(UsageEvent {
                tenant: self.tenant,
                metric: Metric::OutputTokens,
                quantity: response.usage.output_tokens,
                at,
            })
            .await;
        Ok(response)
    }
}
