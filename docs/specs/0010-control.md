# 0010: Control plane: tenant registry, model configuration, metering

- **Wave:** 2
- **Crate:** `ko-control` (closed)
- **Depends on:** 0001, 0006 (models)
- **Plan reference:** `docs/PLAN.md` sections 3, 7, 8

## Goal

Everything about a tenant that is not knowledge: who the tenants are, which region and mode
they run in, which models they use, and how much they consume. Storage is behind traits with
in-memory implementations; Postgres implementations come later.

## Files you own

- `crates/control/**`

Dependencies: `ko-kernel`, `ko-models`, `serde`, `serde_json`, `thiserror`, `chrono`,
`async-trait`, `tokio` (workspace).

## Public API (contract)

```rust
pub enum TenantStatus { Provisioning, Active, Suspended, Deleted }
pub struct Tenant {
    pub id: TenantId,
    pub slug: String,              // ^[a-z0-9][a-z0-9-]{1,62}$, unique
    pub name: String,
    pub region: Region,
    pub domains: Vec<String>,      // lowercase email domains that map to this tenant
    pub regulated: bool,
    pub status: TenantStatus,
    pub created_at: DateTime<Utc>,
}

#[async_trait] pub trait TenantRegistry: Send + Sync {
    async fn create(&self, tenant: Tenant) -> Result<(), ControlError>;
    async fn get(&self, id: TenantId) -> Result<Option<Tenant>, ControlError>;
    async fn by_slug(&self, slug: &str) -> Result<Option<Tenant>, ControlError>;
    /// Tenant for an email address, by its domain (case-insensitive). Only `Active` tenants.
    async fn by_email(&self, email: &str) -> Result<Option<Tenant>, ControlError>;
    async fn set_status(&self, id: TenantId, status: TenantStatus) -> Result<(), ControlError>;
    async fn list(&self) -> Result<Vec<Tenant>, ControlError>;   // sorted by slug
}
pub struct MemoryRegistry;   // new(), Default, Clone (shared state)

/// Builds the request context for an authenticated person. Refuses non-active tenants.
pub fn tenant_ctx(tenant: &Tenant, actor: Actor) -> Result<TenantCtx, ControlError>;

// --- model configuration ---
pub enum ProviderConfig {
    Anthropic { model: String, covered_by_agreement: bool },
    OpenAiCompat { base_url: String, model: String, self_hosted: bool, covered_by_agreement: bool },
}
pub struct ModelConfig { pub chat: ProviderConfig,
                         pub embeddings: Option<EmbeddingConfig> }   // None -> HashEmbedder(256)
pub struct EmbeddingConfig { pub base_url: String, pub model: String, pub dimensions: usize,
                             pub self_hosted: bool, pub covered_by_agreement: bool }
/// Secrets are passed separately and never stored in `ModelConfig`.
pub struct ModelSecrets { pub chat_api_key: Option<String>, pub embeddings_api_key: Option<String> }
impl ModelConfig { pub fn default_hosted() -> Self; }   // Anthropic, model "claude-sonnet-5-5"
/// Builds the tenant's ModelSet and enforces regulated mode (`ModelSet::validate`).
pub fn build_models(tenant: &Tenant, config: &ModelConfig, secrets: &ModelSecrets)
    -> Result<ModelSet, ControlError>;

// --- metering ---
pub enum Metric { InterviewTurns, SourcesIngested, InputTokens, OutputTokens, Questions,
                  SkillRuns, StorageBytes }
pub struct UsageEvent { pub tenant: TenantId, pub metric: Metric, pub quantity: u64,
                        pub at: DateTime<Utc> }
#[async_trait] pub trait Meter: Send + Sync {
    async fn record(&self, event: UsageEvent);
    /// Total per metric for a tenant in `[from, to)`.
    async fn totals(&self, tenant: TenantId, from: DateTime<Utc>, to: DateTime<Utc>)
        -> BTreeMap<Metric, u64>;
}
pub struct MemoryMeter;      // new(), Default, Clone (shared state)

/// Wraps a ChatModel and records InputTokens/OutputTokens for one tenant after each call.
pub struct MeteredChat;
impl MeteredChat { pub fn new(inner: Arc<dyn ChatModel>, meter: Arc<dyn Meter>, tenant: TenantId) -> Self; }
impl ChatModel for MeteredChat { .. }

#[derive(Debug, thiserror::Error)]
pub enum ControlError { SlugTaken(String), DomainTaken(String), BadSlug(String), NotFound,
                        TenantNotActive(TenantStatus), MissingSecret(&'static str),
                        Model(#[from] ModelError), Backend(String) }
```

Data types derive `Debug, Clone, PartialEq, Serialize, Deserialize`; `Metric` also
`Copy, Eq, Ord, Hash`. `ModelSecrets` must not derive `Debug` or `Serialize` (implement
`Debug` by hand, redacted).

## Behaviour

1. `create` rejects a bad slug (`BadSlug`), a duplicate slug (`SlugTaken`) and any domain
   already mapped to another tenant (`DomainTaken`). Domains are stored lowercase.
2. `by_email` uses the text after the last `@`, lowercased; unknown domain or a non-active
   tenant gives `None`. A malformed address gives `None`.
3. `set_status` on an unknown id is `NotFound`.
4. `tenant_ctx` carries the tenant's id and region; `TenantNotActive` unless `Active`.
5. `build_models`: `Anthropic` needs `chat_api_key` (`MissingSecret("chat_api_key")`);
   `OpenAiCompat` works without one. Applies the `self_hosted`/`covered_by_agreement` flags
   to the built providers, then `validate(tenant.regulated)`; a failure is `Model(NotPermitted)`.
6. A regulated tenant with `ModelConfig::default_hosted()` (not covered) is refused; the same
   config with `covered_by_agreement: true`, or a self-hosted `OpenAiCompat`, is accepted.
7. `MeteredChat` forwards `info()` unchanged, records two events per successful call (input
   and output tokens, from `ChatResponse::usage`), and records nothing for a failed call.
8. `totals` sums by metric within the half-open interval and never mixes tenants.
9. No secret appears in any `Debug` output or error message.

## Acceptance tests

In `crates/control/tests/`:

- `registry_create_and_lookup`, `registry_rejects_bad_slug_duplicate_slug_and_domain` (1)
- `by_email_case_insensitive_and_active_only` (2), `set_status_unknown` (3)
- `tenant_ctx_requires_active` (4)
- `build_models_missing_secret`, `build_models_regulated_mode` (5, 6)
- `metered_chat_records_tokens_only_on_success` (7; uses `MockChat`)
- `meter_totals_interval_and_tenant_isolation` (8)
- `secrets_redacted` (9)

## Out of scope

Provisioning the tenant graph (composed in the API layer from this crate and `ko-graph`),
Postgres, billing, quotas, SSO.
