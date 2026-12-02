# ko-worker

Background job runner.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-worker
    cargo clippy -p ko-worker --all-targets -- -D warnings

## Invariants

- `Runtime` owns the process-wide handles (store, registry, meter, authorizer, model source,
  queue); `TenantRuntime` is rebuilt per call and holds one `Graph` shared by all its engines.
  Never cache a `TenantRuntime` across a status change: `Runtime::tenant` is the active gate.
- `ModelSet::chat` in a `TenantRuntime` is always wrapped in `MeteredChat` for that tenant, and
  `Runtime::tenant` runs `ModelSet::validate(tenant.regulated)`. Build engines only from
  `TenantRuntime.models`, never from the raw `ModelSource` set.
- `provision` registers as `Provisioning`, bootstraps as the system actor, then sets `Active`;
  a bootstrap failure leaves the tenant `Provisioning`.
- Job handlers run with the tenant's system ctx and must be idempotent (queue retries them).
  Usage is metered only after a handler's engine call succeeds, so a retry never double counts.
- `MemoryQueue`: `QueuedJob.attempts` counts failures; the third failure dead-letters. A leased
  job is neither in `pending()` nor returned by `next()` until `failed` requeues it.
- `complete_interview` queues and meters nothing when the session has no reply sources.
  `ask` meters `Questions` for every returned outcome, not for errors.
- `propose_ontology` checks `ManageOntology` through the graph's authorizer before any read
  or model call.
- Tests share `tests/common/mod.rs` (MockChat handler keyed on `Purpose`, scripted extraction
  queue, fixed token usage of 10 in / 5 out per call).
