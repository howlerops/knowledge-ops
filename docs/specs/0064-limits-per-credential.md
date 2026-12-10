# 0064: Model limits follow the credential, and a dated Retry-After is honoured

Wave 29. Depends on 0058.

## Problem

`shared_limiter` in `crates/models/src/resilient.rs` keys the adaptive limiter by provider,
model name and maximum, process-wide. A provider's rate limit belongs to an API key. So a
tenant that brings its own key (`tenant_model_settings`) is slowed by 429s that another
tenant's key earned, and lowers the limit for everyone when its own key is rate limited.
Tenants on the platform's key rightly share one limiter. Also `Retry-After` given as an
HTTP date is ignored (0058 parses seconds only).

## Required

1. The limiter key includes a **credential scope**: an opaque string the assembler of the
   model supplies. Add it without changing existing signatures (for example
   `ResilientChat::with_limit_scope(impl Into<String>)`, default empty = today's shared
   behaviour). Read `crates/worker/src/tenant.rs`, `crates/worker/src/runtime.rs` and
   `crates/control/src/config.rs` to find where a tenant's own model is wrapped, and pass
   the tenant id there as the scope. The platform model keeps the shared scope. Never put
   a key, or anything derived from a key, in the scope, a log line or a metric.
2. Limiters of scopes that are no longer used are dropped (the map must not grow with
   every tenant ever seen): hold them weakly or evict when the last `ResilientChat` using
   one is dropped. Test it.
3. **Fairness on the shared scope.** With several tenants waiting on the platform limiter,
   one tenant's burst of 200 calls must not make another tenant's single call wait behind
   all 200. Waiting callers are served round-robin by tenant (the request already knows
   its tenant? read `ChatRequest`; if it does not carry one, add an optional field by
   adding, with a default, and set it where requests are built in `crates/worker` and
   `crates/api` only if that is inside your lane; otherwise report what is needed). Within
   one tenant, order of arrival is kept.
4. `Retry-After` as an HTTP date (IMF-fixdate) is converted to a wait using the clock the
   retry code already uses for tests; a date in the past is a zero wait; nonsense is
   ignored as now.

## Tests

No wall-clock sleeps (`with_sleeper`). Two scopes do not affect each other's limit; one
scope shared by two wrappers does; an unused scope's limiter is dropped; round-robin
between two tenants on one scope with a limit of 1; arrival order within a tenant; the
dated header.

## Files you own

`crates/models/**`, `crates/worker/src/tenant.rs`, `crates/worker/src/runtime.rs`,
`crates/control/src/config.rs`.

## Acceptance

fmt, clippy, tests for `ko-models`, `ko-control`, `ko-worker`, `ko-api`. No real-model
run is needed. Report as usual.
