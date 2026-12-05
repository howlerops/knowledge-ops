# 0038: Model providers as a tenant setting, with evaluated examples in the UI

- **Wave:** 18
- **Crates:** `ko-control`, `ko-worker`, `ko-api`; `apps/ui`; `evals/`
- **Depends on:** 0035, 0036; ADR 0009; owner direction of 2026-12-02 ("we can support
  multiple provider examples in the UX/UI too")

## Goal

Three providers now work through one interface (OpenAI, Z.ai, and Anthropic in code), but
the choice is made by environment variables when the server starts. This spec makes the
model provider a setting a tenant admin controls in the product: pick from ready-made
provider examples or define an OpenAI-compatible endpoint, enter a key, test it, and switch.
The examples carry the evidence from our own evals, so an admin sees which models we have
actually proven and how they did. Every answer says which model produced it.

## Two agents, disjoint lanes

- **A (server):** `crates/control/**`, `crates/worker/**`, `crates/api/**`, `evals/compare.py`
  (only to emit the summary file below), `evals/summary.json`
- **B (UI):** `apps/ui/**`

## A. Server

### Presets with evidence

`evals/compare.py` additionally writes `evals/summary.json` (deterministic, checked by
`--check` like `MODELS.md`): for each evaluated (label, model): runs, fully green runs,
checks passed and total, mean seconds, last run date. `ko-api` embeds it at build time
(`include_str!`) and serves provider **presets**:

| Preset id | Provider | Base URL | Suggested model | Notes shown to the admin |
|---|---|---|---|---|
| `anthropic` | Anthropic | fixed | `claude-fable-5-2` | The default (ADR 0009). |
| `openai` | OpenAI-compatible | `https://api.openai.com` | `gpt-6.2-astra` | |
| `zai` | OpenAI-compatible | `https://api.z.ai/api/coding/paas/v4` | `glm-5.4` | |
| `self-hosted` | OpenAI-compatible | entered by the admin | entered | Runs in your own infrastructure; counts as self-hosted for regulated mode. |
| `custom` | OpenAI-compatible | entered by the admin | entered | Any other compatible service. |

Each preset is returned with `evaluation`: the matching entry of `summary.json` for its
suggested model (or `null`, rendered as "Not evaluated by us yet"). A model the admin types
that has an entry also gets its evaluation. Presets are data in one module, easy to extend.

### Storage

- `ko-control`: `TenantModelSettings { provider: ProviderConfig, updated_at, updated_by }`
  stored with the tenant in the registry (both `MemoryRegistry` and `FileRegistry`; a
  registry file written before this spec loads with no settings).
- Secrets never go in the registry or the graph. New trait in `ko-control`:
  ```rust
  #[async_trait] pub trait SecretStore: Send + Sync {
      async fn put(&self, tenant: TenantId, name: &str, value: &str) -> Result<(), ControlError>;
      async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<String>, ControlError>;
      async fn delete(&self, tenant: TenantId, name: &str) -> Result<(), ControlError>;
      async fn exists(&self, tenant: TenantId, name: &str) -> Result<bool, ControlError>;
  }
  pub struct MemorySecrets;                     // dev and tests
  pub struct EnvSecrets;                        // read-only: process environment (dev servers)
  ```
  No `Debug`, `Serialize` or logging of values anywhere; tenant-scoped by construction (a
  tenant can never read another's). A production store (KMS-backed) is a later spec; say so
  in `AGENTS.md`.

### Runtime

- `ko-worker`: `TenantModels`, a `ModelSource` that builds a tenant's `ModelSet` from its
  `TenantModelSettings` and its secret (`chat_api_key`), falling back to a configured
  default source when the tenant has no settings (so today's env-configured servers behave
  as before). It enforces regulated mode through the existing `build_models` validation and
  caches the built set per tenant until settings or the secret change.
- A model call's provider and model are already in `ChatResponse.model` and
  `ChatModel::info()`: carry `{ provider, model }` on `Answered` (and the other terminal
  outcomes) as `model: Option<ModelUsed>`, set by the answer engine from the chat model's
  `info()`, serde-defaulted so stored turns still parse.

### API (`/v1`, admin only unless stated; same error rules as before)

| Method and path | Does |
|---|---|
| `GET /v1/settings/models` | current provider settings (never the key: `key_set: bool`), whether the tenant is regulated, where the active configuration comes from (`tenant` or `server_default`), and the presets with their evaluations |
| `PUT /v1/settings/models` `{preset, base_url?, model, covered_by_agreement?, api_key?}` | validates (regulated mode, URL is https unless self-hosted on a private host, model non-empty), stores settings and, when given, the key; an omitted `api_key` keeps the existing one |
| `DELETE /v1/settings/models` | back to the server default; deletes the tenant's key |
| `POST /v1/settings/models/test` `{preset, base_url?, model, api_key?}` | makes one small structured call with the given (unsaved) configuration, or the saved key when none is given, and returns `{ok, latency_ms, model_reported, structured_output: bool, error_kind?}`; never stores anything; rate-limited to one call per five seconds per tenant |
| `GET /v1/models/current` (any member) | `{provider, model, evaluation}` for the model that will answer them |

Rules: a key is write-only (no endpoint or log ever returns it, including in errors);
errors from the provider are returned as a kind (`unauthorized`, `not_found`, `rate_limited`,
`unreachable`, `bad_response`), never a raw body; changing settings is recorded in the
ledger as an admin action with the provider and model but not the key; a regulated tenant
gets `400 not_permitted_in_regulated_mode` naming the rule, for a provider that is neither
self-hosted nor covered by an agreement. Base URLs are restricted to prevent using the
server to reach internal addresses: reject loopback, link-local and private ranges unless
the preset is `self-hosted` **and** the server was started with
`KO_ALLOW_PRIVATE_MODEL_HOSTS=1`; resolve and check at call time as well as at save time.

### Tests

Registry and secret-store unit tests (isolation, round trip, old file loads); `TenantModels`
(default fallback, per-tenant selection, cache invalidated on change, regulated refusal);
API tests for each route including: the key never appears in any response, log or ledger
entry; non-admin gets 403; the test endpoint against an in-process fake provider reports
success and each error kind; private-address rejection; two tenants with different
providers each answer with their own (assert via the `model` on the answer); the scripted
server and both demo tests unaffected.

## B. UI

A **Settings** entry in the sidebar's account menu, visible to admins (`/v1/me` `can`
includes `admin`), with a **Models** page inside the existing design system (spec 0031:
page title and one-line description, cards, tokens; no new visual language):

- **Current model** card: provider, model, where the setting comes from, and its evaluation
  as a compact line ("Evaluated by us: 3 of 3 runs fully passed, 33 checks, about 5 minutes
  per run, 2 Dec 2026") or "Not evaluated by us yet" in secondary text. For a regulated
  tenant, a neutral line explaining what is allowed.
- **Provider examples** as a list of selectable cards, one per preset: name, the suggested
  model, the evaluation line, and a "Recommended" tag on the default. Choosing one opens
  its form in place: model (prefilled, editable), base URL where the preset allows it, an
  API key field (password type, never prefilled; shows "A key is saved" with a "Replace"
  action when `key_set`), the agreement checkbox with a one-line explanation, then
  **Test connection** and **Save**. Test shows a result row: a check and "Responded in
  820 ms with structured output" or a plain sentence per error kind. Save is disabled until
  a test of the current form values has succeeded, with a text link "Save without testing"
  for the case where the server cannot reach the provider from where it runs.
- **Reset to default** as a quiet action with a confirm step.
- Under every answer's footer line, next to the confidence, the model that answered in
  secondary text ("Answered with gpt-6.2-astra"), from the outcome's `model`; absent for
  older turns.
- Members never see Settings; visiting its URL shows the standard "not available" state.

Mock API support for all of it, Playwright checks (`ui_settings_models_*`: presets with
evaluations render; choose, test (success and each failure sentence), save; key field never
shows a saved key; regulated tenant sees the rule and a refused save; reset; member cannot
see it; answer footer shows the model), the same checks in the real-server suite against
`ko-server-scripted` (which gets a fake provider endpoint for the test call), and
screenshots `settings-models.png`, `settings-models-form.png`, `settings-models-dark.png`,
`answer-model-attribution.png`, each looked at and iterated on.

## Acceptance

Root workspace fmt, clippy, tests (three demos), `scripts/check.sh` (which now also checks
`evals/summary.json`); both UI suites; `tsc`; `backends/omnigraph` builds and passes.
No real provider is called by either agent.

## Out of scope

A production secret store, per-purpose model selection (ADR 0009 says one best model),
billing, embeddings and speech providers in the UI.
