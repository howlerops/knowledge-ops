# 0187 (fix): erasure gaps left by 0182

- **Wave:** 106
- **Crates:** `ko-graph`, `ko-worker`, `ko-files` (`ko-store` only if unavoidable, additive)
- **Depends on:** 0182
- **Plan reference:** `docs/HANDOFF.md` (0182 entry), `crates/graph/AGENTS.md`

## Files you own

`crates/graph/`, `crates/worker/`, `crates/files/src/`, `crates/store/src/` (additive
only; say why). Not `crates/api`: if the API needs a change, describe it exactly in your
report and the lead makes it.

## Problems

1. **Late ingest from an erased source.** A source is saved, its ingest job (extraction,
   beliefs, detection) is queued or running, and the source is erased before the job
   commits. The job can then add an active claim derived from the erased source. Find
   every writer that derives knowledge from a source (worker ingest and follow-up jobs,
   files, interviews, chat memories as applicable) and make each one refuse or drop its
   write when the source is erased (tombstoned, or key shredded) at the head it commits
   on, in the same commit check that pins the head, so there is no window. A job that
   finds its source erased finishes as done (nothing to do), not as a failure that
   retries for ever.
2. **Sources saved during a person's erase.** `Graph::erase_person` lists the person's
   sources, then erases them one by one. A source the person saves (or that is ingested
   for them) after the list was taken survives until the next call. Close it: loop until
   a listing at the head just committed finds nothing left (bounded; typed error after
   the bound that says the erase is safe to repeat), and say in the report what stops new
   saves by an erased person, if anything does, and what does not.
3. **`record_principal_reads` mirrors `Graph::principal` by hand** (0182). Fold them so
   one function produces both the principal and the read set, and the mirror cannot
   drift. No behaviour change.

## Rules

Do not change what a landed erase writes or any public signature (additions are fine).
Tests are offline and deterministic; build the races with explicit interleavings (the
0182 tests show how), not with sleeps. Add tests for each problem, including a real
ingest job racing an erase in `ko-worker`.

## Acceptance

`cargo fmt`, clippy with `-D warnings` and `cargo test` for `ko-graph`, `ko-worker`,
`ko-files` (also with `KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`).
Update the crates' `AGENTS.md`.
