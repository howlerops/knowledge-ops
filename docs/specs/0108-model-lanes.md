# 0108: Interactive and background model calls do not starve each other

- **Wave:** 44
- **Crates:** `ko-models`
- **Depends on:** 0095
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 1)

## Files you own

`crates/models/src/**`, `crates/models/tests/**`, `crates/models/AGENTS.md`

## Goal

Spike 0095 (bottleneck 2): a tenant's asks and its background jobs wait in one FIFO in the
model limiter (`crates/models/src/resilient.rs`, `acquire`). With 256 asks in flight the
stub saw 1,171 router calls and 3 extraction calls: saved facts were not stored while asks
were served. The cause is a hypothesis from call counts; prove or disprove it first.

## Behaviour

1. **Reproduce first** with the limiter alone: many interactive waiters, one background
   waiter, show how long the background call waits today.
2. Two lanes, `Interactive` (default) and `Background`. Under contention each lane is
   guaranteed a share of the slots (state the rule; background at least one slot and about
   a quarter, interactive the rest; an idle lane's share is usable by the other). Fairness
   between tenants is unchanged within each lane.
3. How a call is marked: a builder method on `ResilientChat` and a task-local scope helper
   (for example `ko_models::background(future)`) so that a caller can mark a whole job
   without threading a parameter. Additive public API only; unmarked code behaves as today
   when only one lane is in use.
4. The existing cap, rate-limit backoff and per-tenant fairness tests pass unchanged.
5. Do not wire callers: `ko-worker` is another agent's lane. Report the one line it needs.

## Acceptance tests

- With the cap at 8 and 256 interactive waiters, 20 background calls all complete within a
  bounded number of interactive completions (counted, injectable clock, no sleeps).
- With only background work, all 8 slots are used. With only interactive work, all 8.
- The task-local marker reaches a call made inside nested futures and does not leak to a
  sibling task.

## Out of scope

Callers, embeddings and speech limits, the cap's default.
