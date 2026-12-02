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
