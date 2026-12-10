# 0199 (code): re-check already-saved statements for contradictions

- **Wave:** 110
- **Crates:** `ko-conflict`, `ko-worker`, `ko-api`
- **Depends on:** 0188, 0192
- **Plan reference:** `docs/evals/0188-missed-contradictions.md`

## Files you own

`crates/conflict/**`, `crates/worker/**`, `crates/api/src/recheck*` (new),
`crates/api/src/lib.rs` and `crates/api/src/serve.rs` (route registration and wiring only),
`crates/api/tests/recheck.rs` (new), `crates/api/AGENTS.md` (your section),
`docs/evals/0199-recheck.md` (new).

## Problem

Contradictions are looked for only when a statement is saved. When detection improves
(as in 0188) or a check failed at the time (model error, budget), statements already in a
workspace are never looked at again. On the deployed Acme data, 11 of 19 planted
contradictions were found and nothing short of saving everything again could find the
rest.

## What to build

1. A re-check pass for one tenant: walk its current statements in a stable order and run
   the same detection the save path runs (`Job::Detect` / the staged plan and apply from
   0192), in bounded batches, as ordinary queue jobs so that it yields to live saves, is
   metered like any other model use, and survives a restart (a stored cursor; a rerun
   continues, a finished pass is a no-op until asked again).
2. No duplicates: a pair already recorded as a conflict (open, resolved or dismissed as
   "both can be true") is not recorded or re-opened again. Erased sources and erased
   people's statements are skipped. Access labels are respected exactly as on the save
   path.
3. A cap: an admin starts a pass with a ceiling on model calls (default from the
   tenant's budget; state the default). The pass stops at the ceiling and says so.
4. API, admin only: `POST /v1/conflicts/recheck` `{ "max_model_calls"?: n }` → 202 with a
   pass id, 409 if one is running; `GET /v1/conflicts/recheck` → status (`idle`,
   `running`, `done`, `stopped_at_cap`, `failed`), statements checked and total, model
   calls used, conflicts found, started and finished times. Audit both.
5. Tests (mock model, offline): finds a contradiction the save path missed because the
   model failed at save time; no duplicate for a known pair in each of its three states;
   resumes after a dropped worker from the cursor; stops at the cap; live saves made
   during a pass are not starved (lane order test); erased source skipped; another
   tenant untouched. Memory and Postgres queue.
6. `docs/evals/0199-recheck.md`: run the 0188 fixture with detection off at save time,
   then the pass, with the recorded provider; report found before and after and the
   number of model calls. No live model calls in tests.

Do not change the meaning of the existing save path. If the staged apply from 0192 is not
usable for a batch, say why and use `Job::Detect`.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test -p ko-conflict -p ko-worker -p ko-api`,
with and without `KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
