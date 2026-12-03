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
  one user message naming the keys; reply content is never logged or echoed. `Status` has no
  `retry_after` field (adding one would break every `Status { status, body }` pattern), so
  `Retry-After` is ignored. Callers whose request has a schema get `SchemaViolation` after the
  last attempt, so schema `required` lists must be what the code really needs.
- `ModelError::Truncated { purpose, max_tokens }`: every provider returns it when the reply hit the
  output limit (OpenAI-compatible `finish_reason == "length"`, Anthropic `stop_reason ==
  "max_tokens"`), checked before the content is parsed. `ResilientChat` never retries it and logs one
  `warn`. `MockChat::push_truncated` scripts it. `ChatResponse` has NO `finish` field (adding one
  breaks every struct literal in other crates; successful replies are always complete).
