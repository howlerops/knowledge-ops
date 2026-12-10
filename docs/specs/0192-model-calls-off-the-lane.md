# 0192 (code): detection and extraction model calls run outside the lane

- **Wave:** 108
- **Crates:** `ko-worker`, `ko-conflict`, `ko-belief`, `ko-control-pg` (queue only)
- **Depends on:** 0190
- **Plan reference:** ADR 0016 (50 saves a second, each stored within 60 s), ADR 0019,
  `docs/spikes/0181-refresh-beside-lane-measured.md` (ranked next steps: this is the first)

## Files you own

`docs/adr/0020-model-calls-off-the-lane.md` (new: write it first), `crates/worker/src/**`
except `crates/worker/src/tenant/erasures.rs` (another worker changes the purge/scrub path:
do not edit it), `crates/worker/tests/**`, `crates/worker/AGENTS.md`, `crates/conflict/**`,
`crates/belief/**`, `crates/control-pg/src/queue*`, `crates/control-pg/tests/**`,
`docs/spikes/0192-model-calls-off-the-lane.md` (new), `scripts/load/**` (additive),
`spikes/0192-load/**`. `crates/api` and `crates/graph` are not yours: describe needed
changes exactly (a patch file under `spikes/0192-load/` is welcome).

## Problem

Spike 0181: with a 0.2 s model one tenant lane spends about 167 ms a save (detection
82.5 ms, extraction 35, beliefs 10, re-pin rewrites 19.4), most of it waiting on model
calls while holding the lane. One lane is 8 to 13 times short of 50 saves a second.

## What to build

1. **ADR 0020 first** (short): model calls for extraction and for conflict detection are
   made beside the lane, with the lane held only to read a pinned head and to commit.
   State the correctness rule: a result computed against head H is committed at head H'
   only if what it read is unchanged between them (the read-set rule of
   `ko_conflict::repin` and 0182's `unrelated_since` are the precedents), otherwise it is
   recomputed (bounded) or falls back to running on the lane. Cover: ordering of a
   tenant's saves, erasure (a result for an erased source is dropped: 0187 already
   refuses it at commit), per-tenant and global concurrency limits toward the model
   provider (429s), fairness between tenants, crash recovery (a job is leased; a lost
   model result is recomputed), Postgres and memory queues, two server processes.
2. **Build it** in the worker: the model phase of ingest and of `Detect` runs outside
   the lane under a concurrency limiter; the commit phase takes the lane briefly. Keep
   job semantics (retries, dead jobs, the pass clock of 0179, refresh rules of ADR 0019,
   erasure exclusions).
3. **Measure** in one session (machine speed varies up to 2.2 times between sessions;
   always include a control row on the build before your change): saves a second one
   tenant sustains with every save stored within 60 s, at model latency 0.2 s (stub
   model), on Postgres; lane time a save; and a mixed run with asks. Use and extend the
   0181 tooling. Report honestly where the new knee is and what holds the lane now.
4. Tests offline and deterministic for each correctness case in the ADR (explicit
   interleavings), on memory and Postgres queues.

Disk is limited (about 25 GB free): keep load data modest, drop your databases, empty
`/var/tmp/ko-pg/log` when done. No temporary patch left in `crates/`.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test` for each crate changed, also with
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
