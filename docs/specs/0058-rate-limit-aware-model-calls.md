# 0058: Model calls that respect a provider's rate limit

Wave 26. Depends on 0057. Evidence: glm-5.4 run 1 on the 0057 build
(`evals/results/20261203T10*-zai-glm-5.4-run1.json`): 217 retries and 8 failed jobs in one
run. The server log shows them all as `status_429` on `ConflictCheck` and `Summary`
("Rate limit reached for requests", code 1302), 153 on conflict checks alone, and three
interview requests still timed out. OpenAI's models ran the same build with 0 to 3 retries.
Spec 0057 made eight calls at a time; Z.ai's limit is lower than that, and three attempts
with short jittered waits then exhaust.

## Required (`crates/models`, in or beside `ResilientChat`)

1. **A limit on calls in flight per wrapped model**, shared by every caller of that
   `ResilientChat`. It starts at `RetryPolicy::max_concurrency` (default 8).
2. **It adapts.** A 429 halves the limit (never below 1); every N consecutive successes at
   the current limit (N = the limit) raise it by one, up to the configured maximum. Callers
   above the limit wait their turn; nothing is dropped.
3. **A 429 waits for the provider.** Honour `Retry-After` when the provider sends it (the
   HTTP client must surface it; add a field to `ModelError::Status` only by adding, never
   by changing existing fields' meaning, and keep every existing constructor compiling).
   Otherwise back off from a rate-limit base delay (default 2 s, doubling, capped at 30 s,
   full jitter). Rate-limit retries have their own budget (default 6 attempts), separate
   from the budget for other errors, so that a burst of 429s does not fail a job that
   would succeed twenty seconds later.
4. **Configuration.** `KO_MODEL_MAX_CONCURRENCY` (1 to 32) read where the servers assemble
   their models (`crates/api/src/config.rs`), passed through `RetryPolicy`. Document it in
   `crates/models/AGENTS.md` and wherever the other `KO_*` variables are listed.
5. No wall-clock sleeps in tests: use the existing `with_sleeper`. Tests: the limit is
   never exceeded (a model that records peak in-flight calls); a 429 halves it and
   successes restore it; `Retry-After` is the wait used; rate-limit attempts and other
   attempts are budgeted separately; with a limit of 1 the order of completion is the
   order of arrival; cancellation of a waiting caller releases nothing it does not hold.

`ko_conflict::MAX_CONCURRENT_CHECKS` and `ko_packs::MAX_CONCURRENT_SUMMARIES` stay: they
bound fan-out; this bounds what reaches the provider.

## Verify on the real provider

One `many_entities_precision` run and one `long_interview` run against glm-5.4
(`KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4`), default 300 s
request timeout. Report retries, failed jobs and the time of each `complete` request,
against the same on the 0057 build. If the provider's limit makes a 300 s completion
impossible at any concurrency, say so with the numbers; that then needs queued completion,
which is a separate decision.

## Files you own

`crates/models/**`, `crates/api/src/config.rs`, `deploy/**` only for documenting the
variable.

## Acceptance

Workspace fmt, clippy and tests pass. Report as usual, with real numbers.
