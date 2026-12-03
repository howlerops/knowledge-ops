//! `TenantModels`: a `ModelSource` that builds a tenant's `ModelSet` from the provider the
//! tenant's admin chose (`TenantModelSettings`) and the tenant's own key, falling back to a
//! configured default source when the tenant has no setting.
//!
//! - A base URL is checked as written when saved and tested, and again against what its host
//!   resolves to before every call (`ko_control::GuardedChat`).
//! - Regulated mode goes through `ko_control::build_tenant_models` (`ModelSet::validate`).
//! - The built set is cached per tenant until the setting, the key or the tenant's
//!   `regulated` flag changes (the next call compares them).
//! - Keys are read from the `SecretStore` only to build; they are never logged, returned or
//!   put in an error.
//! - `test_connection` makes one small structured call with a candidate configuration and
//!   stores nothing; it is limited to one call per five seconds per tenant.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_control::{
    CHAT_API_KEY, ControlError, HostPolicy, ProviderConfig, SecretStore, Tenant,
    TenantModelSettings, TenantRegistry, build_tenant_models,
};
use ko_kernel::{PersonId, TenantId};
use ko_models::{ChatRequest, ModelError, ModelSet, Purpose};
use serde_json::json;

use crate::error::RuntimeError;
use crate::runtime::ModelSource;

/// Minimum time between two connection tests of one tenant.
pub const TEST_INTERVAL: Duration = Duration::from_secs(5);
/// A connection test that takes longer than this is reported as unreachable.
const TEST_TIMEOUT: Duration = Duration::from_secs(30);

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

struct Cached {
    regulated: bool,
    settings: TenantModelSettings,
    key: Option<String>,
    models: ModelSet,
}

/// Why a provider call failed, as a kind. Never a raw provider body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderErrorKind {
    Unauthorized,
    NotFound,
    RateLimited,
    Unreachable,
    BadResponse,
}

impl ProviderErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderErrorKind::Unauthorized => "unauthorized",
            ProviderErrorKind::NotFound => "not_found",
            ProviderErrorKind::RateLimited => "rate_limited",
            ProviderErrorKind::Unreachable => "unreachable",
            ProviderErrorKind::BadResponse => "bad_response",
        }
    }

    /// The kind of a model error. `NotPermitted` (the host check) reads as unreachable.
    pub fn of(e: &ModelError) -> Self {
        match e {
            ModelError::Status { status, .. } => match status {
                401 | 403 => Self::Unauthorized,
                404 => Self::NotFound,
                429 => Self::RateLimited,
                _ => Self::BadResponse,
            },
            ModelError::Http(_) | ModelError::NotPermitted(_) => Self::Unreachable,
            ModelError::InvalidResponse(_)
            | ModelError::SchemaViolation(_)
            | ModelError::NoFixture(_)
            | ModelError::Truncated { .. }
            | ModelError::Scripted(_) => Self::BadResponse,
        }
    }
}

/// What one connection test found.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionReport {
    /// The provider answered with a structured reply.
    pub ok: bool,
    pub latency_ms: u64,
    /// The model name in the provider's reply.
    pub model_reported: Option<String>,
    /// The reply was a JSON object with the requested field.
    pub structured_output: bool,
    pub error_kind: Option<ProviderErrorKind>,
}

/// The result of asking for a connection test.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionTest {
    /// Too soon after the last test of this tenant.
    RateLimited {
        retry_after: Duration,
    },
    Done(ConnectionReport),
}

/// A candidate configuration to test or save: the key is optional (the saved one is used).
pub struct Candidate {
    pub provider: ProviderConfig,
    pub preset: Option<String>,
    pub api_key: Option<String>,
}

pub struct TenantModels {
    default: Arc<dyn ModelSource>,
    registry: Arc<dyn TenantRegistry>,
    secrets: Arc<dyn SecretStore>,
    policy: HostPolicy,
    clock: Clock,
    cache: Mutex<BTreeMap<TenantId, Cached>>,
    last_test: Mutex<BTreeMap<TenantId, Instant>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl TenantModels {
    /// `default` serves tenants with no setting of their own (for example today's
    /// environment-configured `FixedModels`). `registry` is the one the runtime uses.
    pub fn new(
        default: Arc<dyn ModelSource>,
        registry: Arc<dyn TenantRegistry>,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self {
            default,
            registry,
            secrets,
            policy: HostPolicy::default(),
            clock: Arc::new(Instant::now),
            cache: Mutex::default(),
            last_test: Mutex::default(),
        }
    }

    /// What the operator allows for base URLs (see `ko_control::HostPolicy`).
    pub fn with_host_policy(mut self, policy: HostPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Replaces the clock the test rate limit reads (tests).
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    pub fn host_policy(&self) -> HostPolicy {
        self.policy
    }

    /// The tenant's own setting, if it has one.
    pub async fn settings(
        &self,
        tenant: TenantId,
    ) -> Result<Option<TenantModelSettings>, ControlError> {
        self.registry.model_settings(tenant).await
    }

    /// Whether the tenant has a key stored. The key itself is never returned.
    pub async fn key_set(&self, tenant: TenantId) -> Result<bool, ControlError> {
        self.secrets.exists(tenant, CHAT_API_KEY).await
    }

    /// Validates (regulated mode, base URL as written and as resolved, key present when the
    /// provider needs one), then stores the setting and, when given, the key; a key left out
    /// keeps the existing one. Nothing is stored when validation fails.
    pub async fn save(
        &self,
        tenant: &Tenant,
        candidate: Candidate,
        updated_by: PersonId,
        now: DateTime<Utc>,
    ) -> Result<TenantModelSettings, ControlError> {
        let settings = TenantModelSettings {
            provider: candidate.provider,
            preset: candidate.preset,
            updated_at: now,
            updated_by,
        };
        let key = match &candidate.api_key {
            Some(k) => Some(k.clone()),
            None => self.secrets.get(tenant.id, CHAT_API_KEY).await?,
        };
        self.validate(tenant, &settings, key)?;
        if let Some(k) = &candidate.api_key {
            self.secrets.put(tenant.id, CHAT_API_KEY, k).await?;
        }
        self.registry
            .set_model_settings(tenant.id, Some(settings.clone()))
            .await?;
        lock(&self.cache).remove(&tenant.id);
        Ok(settings)
    }

    /// Back to the server default: removes the setting and the tenant's key.
    pub async fn clear(&self, tenant: TenantId) -> Result<(), ControlError> {
        self.registry.set_model_settings(tenant, None).await?;
        self.secrets.delete(tenant, CHAT_API_KEY).await?;
        lock(&self.cache).remove(&tenant);
        Ok(())
    }

    fn validate(
        &self,
        tenant: &Tenant,
        settings: &TenantModelSettings,
        key: Option<String>,
    ) -> Result<(), ControlError> {
        // The address as written. What it resolves to is checked on every call (a name can
        // be pointed elsewhere between saving and calling, and saving must not need DNS).
        build_tenant_models(tenant, settings, key, self.policy)?;
        Ok(())
    }

    /// One small structured call with the candidate configuration (and the saved key when it
    /// carries none). Stores nothing. A configuration that fails validation is an `Err`; a
    /// provider that fails is `Done` with an `error_kind`.
    pub async fn test_connection(
        &self,
        tenant: &Tenant,
        candidate: Candidate,
        now: DateTime<Utc>,
    ) -> Result<ConnectionTest, ControlError> {
        let settings = TenantModelSettings {
            provider: candidate.provider,
            preset: candidate.preset,
            updated_at: now,
            updated_by: PersonId::new(),
        };
        let key = match candidate.api_key {
            Some(k) => Some(k),
            None => self.secrets.get(tenant.id, CHAT_API_KEY).await?,
        };
        self.validate(tenant, &settings, key.clone())?;
        {
            let at = (self.clock)();
            let mut last = lock(&self.last_test);
            if let Some(prev) = last.get(&tenant.id).copied() {
                let since = at.saturating_duration_since(prev);
                if since < TEST_INTERVAL {
                    return Ok(ConnectionTest::RateLimited {
                        retry_after: TEST_INTERVAL - since,
                    });
                }
            }
            last.insert(tenant.id, at);
        }
        let models = build_tenant_models(tenant, &settings, key, self.policy)?;
        let request = ChatRequest::new(
            Purpose::Summary,
            "Reply with a JSON object that has the boolean field \"ok\" set to true.",
        )
        .with_schema(json!({
            "type": "object",
            "properties": { "ok": { "type": "boolean" } },
            "required": ["ok"],
        }))
        .with_max_tokens(256);
        let started = Instant::now();
        let result = tokio::time::timeout(TEST_TIMEOUT, models.chat.chat(request)).await;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let report = match result {
            Err(_) => ConnectionReport {
                ok: false,
                latency_ms,
                model_reported: None,
                structured_output: false,
                error_kind: Some(ProviderErrorKind::Unreachable),
            },
            Ok(Err(e)) => ConnectionReport {
                ok: false,
                latency_ms,
                model_reported: None,
                structured_output: false,
                error_kind: Some(ProviderErrorKind::of(&e)),
            },
            Ok(Ok(reply)) => {
                let structured = reply
                    .json
                    .as_ref()
                    .and_then(|v| v.get("ok"))
                    .is_some_and(|v| v.as_bool() == Some(true));
                ConnectionReport {
                    ok: true,
                    latency_ms,
                    model_reported: Some(reply.model).filter(|m| !m.is_empty()),
                    structured_output: structured,
                    error_kind: None,
                }
            }
        };
        Ok(ConnectionTest::Done(report))
    }
}

#[async_trait]
impl ModelSource for TenantModels {
    async fn models_for(&self, tenant: &Tenant) -> Result<ModelSet, RuntimeError> {
        let Some(settings) = self.registry.model_settings(tenant.id).await? else {
            lock(&self.cache).remove(&tenant.id);
            return self.default.models_for(tenant).await;
        };
        let key = self.secrets.get(tenant.id, CHAT_API_KEY).await?;
        if let Some(c) = lock(&self.cache).get(&tenant.id)
            && c.regulated == tenant.regulated
            && c.settings == settings
            && c.key == key
        {
            return Ok(c.models.clone());
        }
        let models = build_tenant_models(tenant, &settings, key.clone(), self.policy)?;
        lock(&self.cache).insert(
            tenant.id,
            Cached {
                regulated: tenant.regulated,
                settings,
                key,
                models: models.clone(),
            },
        );
        Ok(models)
    }

    fn tenant_models(&self) -> Option<&TenantModels> {
        Some(self)
    }

    /// A tenant with its own provider settings calls with its own key: its own limit. Every other
    /// tenant gets whatever scope the default source says (the platform's, unless it differs).
    async fn limit_scope(&self, tenant: &Tenant) -> Result<String, RuntimeError> {
        if self.registry.model_settings(tenant.id).await?.is_some() {
            Ok(format!("tenant:{}", tenant.id))
        } else {
            self.default.limit_scope(tenant).await
        }
    }
}
