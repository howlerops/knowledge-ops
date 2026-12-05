# 0085: The blocked purge, tested through the API and checked before the job runs

- **Wave:** 37
- **Crates:** `ko-api`, `ko-worker`
- **Depends on:** 0082

## Goal

Spec 0082 left two things outside its lane: no test shows the `blocked` field through the
HTTP routes, and the purge job relies on the store answering `Unsupported` instead of
asking `purge_block` first.

## Files you own

`crates/api/tests/**`, `crates/api/src/admin.rs` (erasure handlers), `crates/worker/src/tenant.rs`
(`purge_erased` only), `crates/worker/src/tenant/erasures.rs`, `crates/worker/tests/**`,
the AGENTS.md of both crates.

## Behaviour

1. The API test world can be built over a store supplied by the test (an additive option;
   existing tests unchanged).
2. Through HTTP with a store that refuses the purge as unsafe: the erase response and
   `GET /v1/admin/erasures` carry `blocked`, the state is `pending` then `overdue`, and no
   path or bucket appears; when the store stops refusing, the next tick purges and
   `blocked` is gone.
3. The purge job asks `purge_block` first; when blocked it does nothing else (no index
   forget, no store purge call) and completes without a failure or a retry.

## Acceptance tests

- `the_erase_response_and_the_listing_say_blocked_over_http`
- `a_blocked_purge_job_touches_nothing`

## Out of scope

UI.
