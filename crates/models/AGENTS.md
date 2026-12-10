# ko-models

ModelProvider trait and implementations (Anthropic, OpenAI-compatible, recorded).

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-models
    cargo clippy -p ko-models --all-targets -- -D warnings

## Invariants

- API keys are never printed: `Debug` is hand-written (key shown as `<redacted>`), and HTTP
  error bodies/messages have the key replaced before being returned (`src/http.rs`).
- Structured output: with `json_schema` set a reply has `json: Some` and empty `text`, else
  `InvalidResponse`. The schema is forwarded, never validated here.
- `ChatRequest::fingerprint` hashes canonical JSON (object keys sorted recursively); it is the
  `RecordedChat` fixture file name, so changing request fields invalidates fixtures.
- HTTP clients use reqwest defaults, so they honour `HTTPS_PROXY`/`NO_PROXY`. Tests talk only to
  `wiremock` on 127.0.0.1; never add a test that reaches a real host.
- `ModelSet::validate(true)` checks chat, embedder, stt and tts; each must be `self_hosted` or
  `covered_by_agreement`. Offline impls (`MockChat`, `RecordedChat::replay`, `HashEmbedder`)
  report `self_hosted: true`.
- `ko-kernel` is a declared dependency (per spec) but currently unused.
- `ResilientChat` (`src/resilient.rs`) wraps any `ChatModel`. It retries `Http` errors, statuses
  408/409/429/5xx and, when the request has a `json_schema`, replies that are not a JSON object
  with every top-level `required` key of the declared simple `type`. It never retries anything
  else (400/401/403/404/`NotPermitted`/`InvalidResponse`/...). Backoff is exponential with full
  jitter (`RetryPolicy::ceiling`), the sleeper and the jitter seed are injectable
  (`with_sleeper`, `with_seed`): tests must inject both and never sleep. A violation retry adds
  one user message naming the keys; reply content is never logged or echoed. Callers whose
  request has a schema get `SchemaViolation` after the last attempt, so schema `required` lists
  must be what the code really needs.
- Rate limits (spec 0058). Calls in flight are capped by a `RateLimiter` (`RetryPolicy::
  max_concurrency`, default 8, `KO_MODEL_MAX_CONCURRENCY` 1 to 32 read in `ko-api`'s
  `config.rs`). A 429 halves the limit (not below 1; a burst from one generation halves once);
  `limit` consecutive successes raise it by one up to the maximum. Waiters queue FIFO; the place
  is given back before any retry wait, and a cancelled waiter holds nothing. `ResilientChat::new`
  takes the limiter from a process-wide map keyed by provider name, model and max, because the
  worker builds a new `ResilientChat` for every request; `with_limiter` replaces it (tests must,
  so they do not share state). A 429 has its own budget (`rate_limit_attempts`, default 6),
  separate from `max_attempts` (every other failure). Its wait is the provider's `Retry-After`
  (seconds form only, cut to 120 s) or full jitter on `rate_limit_base_delay` (2 s) doubling to
  `rate_limit_max_delay` (30 s). `ModelError::Status` has no `retry_after` field (a field would
  break every `Status { status, body }` literal and pattern in other crates), so the HTTP
  clients append a `\n[retry-after-ms: N]` line to the body and `ModelError::retry_after()`
  reads it; build such errors with `ModelError::status_with_retry_after`.
- `ModelError::Truncated { purpose, max_tokens }`: every provider returns it when the reply hit the
  output limit (OpenAI-compatible `finish_reason == "length"`, Anthropic `stop_reason ==
  "max_tokens"`), checked before the content is parsed. `ResilientChat` never retries it and logs one
  `warn`. `MockChat::push_truncated` scripts it. `ChatResponse` has NO `finish` field (adding one
  breaks every struct literal in other crates; successful replies are always complete).
- Credential scope and fairness (spec 0064). The limiter map key is (scope, provider name, model,
  max); `ResilientChat::with_limit_scope` picks the scope (empty = the platform's shared one; the
  worker passes `tenant:<id>` for a tenant with its own provider settings; never a key or anything
  derived from one). The map holds `Weak` limiters; a lowered limiter is also kept (at most 256)
  after its last wrapper drops, because the runtime builds a wrapper per request. `RateLimiter` has
  its own queue (no semaphore): free places go round-robin by `with_tenant` name, FIFO within one
  tenant; `ChatRequest` carries no tenant, so the wrapper (built per tenant) names it. A dated
  `Retry-After` (IMF-fixdate) is stored in the error body as an instant and read with
  `ModelError::retry_after_at(now)`; `ResilientChat::with_clock` injects the clock.
- Pinned calls (spec 0071). `ChatModel::chat_pinned(request, addrs)` has a refusing default;
  `OpenAiCompatChat` implements it with a client built for the address set (`resolve_to_addrs` for
  the URL's host, `redirect(none)`, `no_proxy`), kept per sorted address set (at most 8) so unchanged
  addresses reuse connections; `pinned_client_count()` is for tests. A 3xx on a pinned call is
  `NotPermitted`. `chat` (the platform's own providers) is untouched: one client, default
  redirects and proxy, no extra lookup. `MockChat` and replaying `RecordedChat` pass through.
- Egress proxy (spec 0076). `ChatModel::chat_via_proxy(request, &EgressProxy)` (refusing default;
  `OpenAiCompatChat` implements it, `MockChat` and replaying `RecordedChat` pass through). The
  pinned design through a proxy (CONNECT to the checked address) is NOT possible with reqwest
  0.12.28: a proxied request puts the host NAME in CONNECT, so the proxy resolves it again and
  the pin does not hold. `tests/egress_proxy.rs` records what a loopback proxy receives; do not
  claim a pin through a proxy unless that test is changed by a client that can do it. The call
  uses only the given proxy (`no_proxy()` then `proxy()`), no redirects, https only;
  `EgressProxy::applies_to` evaluates `NO_PROXY` (names, suffixes, addresses, CIDR, `*`).
- Lanes (spec 0108, spike 0095 bottleneck 2: one FIFO let 256 asks starve the extraction jobs).
  `Lane::{Interactive (default), Background}`; the `RateLimiter` queues each lane apart (tenant
  round-robin and FIFO within a tenant are unchanged inside a lane). Rule: while both lanes have
  waiters, background is guaranteed `max(1, limit / 4)` places (never more than `limit - 1`,
  recomputed from the current limit after a 429), interactive the rest; with a limit of 1 every
  fourth grant goes to background. A lane with no waiters leaves its places to the other, so one
  lane alone uses all of them. It is a grant rule: a background call already running is not
  cut off. A call is marked with `ResilientChat::with_lane(Lane::Background)` or by running the
  job inside `ko_models::background(future)` (task-local; reaches nested futures on the same
  task, NOT `tokio::spawn`ed tasks: wrap those too; `interactive(future)` undoes it inside).
  `with_lane` wins over the task marker. Unmarked code is all interactive and behaves as before.
  Tests (`resilient.rs` unit tests, `tests/lanes.rs`) are counted on a current-thread runtime;
  the first one reproduces the starvation with both kinds in one lane (256 interactive
  completions before the last background call).
