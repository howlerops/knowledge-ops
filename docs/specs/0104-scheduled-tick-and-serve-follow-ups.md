# 0104: Schedule the tick; server follow-ups from 0097 to 0103

- **Wave:** 49
- **Crates:** `ko-api`, the persistent server binary
- **Depends on:** 0103
- **Plan reference:** `docs/DEPLOY-FLY.md`, reports of 0097, 0100 and 0103

## Goal

Spec 0103 found that nothing ever enqueues `Job::Tick`: connector syncs, scheduled
skills, scheduled interviews and the daily pack refresh run on no timer, although
`docs/DEPLOY.md` says a periodic tick exists. Make scheduled work run, and close the
small server gaps the last specs reported.

## Files you own

`crates/api/src/serve.rs`, `crates/api/src/idle.rs`, `crates/api/src/config.rs`,
`crates/api/src/main.rs`, `crates/api/tests/tick.rs` (new), `crates/api/AGENTS.md`,
`backends/omnigraph/src/bin/**`, `docs/DEPLOY.md`, `docs/DEPLOY-FLY.md`,
`deploy/helm/knowledge-ops/**`, `deploy/compose.yaml`.

## Behaviour

1. **Tick.** First establish, from the worker crate, exactly what `Job::Tick` does per
   tenant and what interval its duties assume. Then enqueue one per served tenant every
   `KO_TICK_SECS` (default from that reading; 0 turns it off), at most one queued or
   leased tick per tenant at a time (no pile-up when a tick is slow or the process was
   stopped), with an injectable clock. With several processes on a shared queue, a tick
   is enqueued only by a process that serves the tenant. Say what a tick costs when
   nothing is due (model calls must be zero).
2. **Idle exit knows the tick.** The next tick is a duty: it does not keep the process
   up by itself when a scheduled wake will come before work is due, and `/healthz`'s
   `next_due_at` reflects the earliest scheduled work the tick would do (a connector
   sync due, a scheduled skill), not just the timer. If that cannot be known cheaply,
   say what is reported instead and why.
3. **Persistent server binary:** hold `ko_api::background_work()` across its start-up
   reindex and bound the runtime's shutdown, as `ko-server` does.
4. **`KO_JOB_LEASE_SECS`** reaches the Postgres queue.
5. **Docs and deploy files:** `docs/DEPLOY.md` section 6, the chart values and
   templates, and the compose file gain every variable added by 0097, 0100 and 0103
   (`KO_DEV_*`, `KO_UI_CANARY_DIR`, `KO_SHUTDOWN_GRACE_SECONDS`,
   `KO_EXIT_WHEN_IDLE_SECONDS`, `KO_WAKE_INTERVAL_SECONDS`, `KO_TICK_SECS`); secrets go
   through the existing secret mechanism, never plain values. The chart's
   `terminationGracePeriodSeconds` exceeds the shutdown grace. Correct the sentence
   about the periodic tick. `crates/api/AGENTS.md` serve and shutdown notes match the code.

## Acceptance tests

- `crates/api/tests/tick.rs`: a tick is enqueued per served tenant on the interval; not
  twice while one is pending; not for a tenant this process does not serve; off at 0; a
  scheduled skill (or connector sync) that is due runs through the real worker after a
  tick, and one that is not due costs no model call.
- Existing `idle_exit` tests pass unchanged and gain: a due scheduled item blocks exit
  when no wake would come in time.
- `helm template` is not available here: check the chart by the repository's existing
  render test if there is one, otherwise by a YAML parse and say so.
- `cargo test -p ko-api`, and the persistent backend builds and its tests pass.
