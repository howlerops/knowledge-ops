# 0036: Resilient model calls, and saying why a question went unanswered

- **Wave:** 16
- **Crates:** `ko-models`, `ko-worker`, `ko-answer`, `ko-conflict`, `ko-packs`
- **Depends on:** 0034

## What the evals showed

Four eval runs against a real model (`evals/RESULTS.md`, 2026-12-02): 21/22, 20/22, 21/23,
19/22. Each run failed different checks. Causes visible in the server logs:

- `job failed ... schema violation: missing field 'results'` (conflict check) and
  `missing field 'summary'` (pack summary): the model sometimes returns a structured reply
  without a required field. One bad reply fails the whole ingest job.
- One request failed with a provider error (HTTP 502 to the client). Nothing retries.
- A question about facts that had just been captured came back `unanswered` in two of three
  runs, with nothing in the log saying why (not answerable, no citations, or low confidence).

## Files you own

- `crates/models/**`; `crates/worker/src/**`, `crates/worker/tests/**`;
  `crates/answer/src/**`, `crates/answer/tests/**`; `crates/conflict/src/**`,
  `crates/conflict/tests/**`; `crates/packs/src/**`, `crates/packs/tests/**`

## Changes

1. **`ko-models`: `ResilientChat`**, a `ChatModel` wrapper.
   ```rust
   pub struct RetryPolicy { pub max_attempts: u32 /* 3 */, pub base_delay: Duration /* 500 ms */,
                            pub max_delay: Duration /* 8 s */ }
   pub struct ResilientChat;
   impl ResilientChat {
       pub fn new(inner: Arc<dyn ChatModel>, policy: RetryPolicy) -> Self;
       /// Sleep function injection for tests (no wall-clock sleeps in tests).
       pub fn with_sleeper(self, sleep: Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>) -> Self;
   }
   ```
   It retries, with exponential backoff and full jitter from a seedable source:
   - transport errors and provider statuses 408, 409, 429 and 5xx (honouring a
     `retry_after` when the error carries one; add an optional field to
     `ModelError::Status` only if that can be done without breaking callers, otherwise
     skip `retry-after`);
   - **structured-output violations**: when the request has a `json_schema` and the reply is
     not a JSON object containing every key in the schema's top-level `required`, or a
     required key's value has the wrong JSON type for a simple declared `type`. On such a
     retry it appends one user message: "Your previous reply did not match the required
     JSON schema (missing or invalid: <keys>). Reply again with a single JSON object that
     has every required field." Content of the bad reply is never logged.
   It never retries 400, 401, 403, 404 or `NotPermitted`. After the last attempt it returns
   the last error (a violation as `SchemaViolation` naming the keys). `info()` is the
   inner model's. Each retry logs one `warn` with purpose, attempt and error kind.
2. **`ko-worker`**: every tenant's chat model is `MeteredChat(ResilientChat(provider))`, so
   retried calls are metered (they cost money).
3. **Tolerant parsing where an empty value is a safe meaning** (in addition to retries):
   the conflict check's `results` defaults to an empty list (nothing found) when absent
   after retries; a pack summary with no `summary` is an error for that pack only: the
   pack is skipped and logged, and the rest of the refresh continues. An ingest job must
   not fail because one pack could not be summarised.
4. **`ko-answer`: say why.** When the outcome is `Unanswered`, log one `info` line with the
   reason kind (`no_candidates`, `model_said_not_answerable`, `no_valid_citations`,
   `low_confidence`) and, for `low_confidence`, the two numbers. Add the same reason as an
   optional `reason` field on `Outcome::Unanswered` / `Step::Unanswered` (serde default, so
   existing JSON still parses) so the API and evals can show it.
5. **`ko-answer`: confidence must not punish fresh knowledge.** Investigate with a test
   whether a claim that has just been extracted (belief recomputed from one interview
   assertion, probability about 0.70) can produce a confidence below `min_confidence`
   (0.35) or lose to `model_said_not_answerable`; if the engine's own arithmetic can cause
   `unanswered` for a directly relevant claim, fix it and say what it was. If it cannot,
   say so: then the cause is the model's reply and the `reason` field will show it.

## Acceptance

- `ko-models` tests with a scripted inner model and an injected sleeper: retries on each
  retryable kind; no retry on each non-retryable kind; schema violation retried with the
  reminder appended and the second reply accepted; gives up after `max_attempts` with
  `SchemaViolation`; backoff grows and is capped; a request without a schema is never
  schema-checked; `info()` passthrough.
- `ko-worker`: `retried_calls_are_metered`; `ingest_survives_one_unsummarisable_pack`.
- `ko-conflict`: `missing_results_means_no_findings`. `ko-packs`: the skip-and-continue test.
- `ko-answer`: one test per `reason` kind; the investigation test from change 5.
- Workspace fmt, clippy `-D warnings`, tests green (three demos), `scripts/check.sh` passes,
  `backends/omnigraph` builds and passes.
- Do not call a real model provider. The lead reruns the evals.

## Out of scope

Circuit breaking, provider failover, streaming, prompt changes.
