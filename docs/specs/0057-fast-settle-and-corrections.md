# 0057: Interview completion that fits a request, and corrections that hold

Wave 25. Depends on 0056. Evidence: `evals/results/20261203T07*`–`T08*` (gpt-6.2-astra and
glm-5.4 fail only on timed-out interview steps and one check since corrected) and the 0056
worker's measurements.

## Part A: the model calls after an interview run one at a time

Measured on gpt-6.2-astra for one `POST /v1/interviews/{id}/complete` of a 15-customer
interview: 2 extraction calls (39 s), 44 conflict checks, one per new claim, 4 to 9 s each
(247 s), 34 pack summaries (102 s). About 390 s, all sequential, against a 300 s request
limit. On the in-memory server the work runs inside the request (`worker_inline`); with a
real queue the same calls make ingest slow for everyone.

Required:

- `crates/conflict/src/detect.rs`: the per-claim judgments are independent model calls. Run
  them concurrently with a bounded limit (default 8, a constant), then apply the results and
  commit **serially and in the original claim order**, so the outcome is identical to the
  sequential one. A failed call affects only its own claim, as today.
- `crates/packs`: the same for pack summaries: model calls concurrent and bounded, writes
  serial and in a fixed order.
- No new third-party crate unless the workspace has none that does this; `futures` or
  tokio's `JoinSet` if already available. No wall-clock sleeps in tests.
- Tests (scripted model): results equal the sequential results for the same input,
  including with one failing call in the middle; a model that records its peak number of
  calls in flight shows more than one and never more than the limit.
- Verify on a real model: one `many_entities_precision` run on `gpt-6.2-astra` with the
  default 300 s request timeout; report the time of the `complete` request before and after.

## Part B: a speaker's own correction within one interview

`long_interview`: the speaker says a customer renews in Q2 and later corrects it to Q3. The
check "the superseded Q2 renewal is not asserted as current" failed in 1 of 11 runs before
0056 and 4 of 8 after, on gpt-5.4-mini. Captured replies show the model recording both
claims with different predicates and `supersedes: null`, so the pipeline has nothing to act
on. Whether 0056 made it worse is not known.

Reproduce first (at least 8 real runs of `long_interview` on gpt-5.4-mini on the current
build, captured), find what differs between passing and failing replies, then fix. The
rule that must keep holding: only the same speaker's own correction supersedes; another
person's statement never does (`same_voice`, tests in `ingest_second_side.rs`). If a prompt
change alone does not hold in at least 8 of 8 runs, say so; do not add a keyword rule that
guesses corrections from words like "actually".

## Files you own

`crates/conflict/**`, `crates/packs/**`, `crates/interview/src/ingest.rs`,
`crates/interview/tests/ingest_*.rs`.

## Acceptance

Workspace fmt, clippy and tests pass. Report with captured evidence, before and after
numbers from real runs, and anything not fixed, said plainly.
