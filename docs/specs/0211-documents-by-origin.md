# 0211 (code): documents by the answer they came from, list fields, blocks in the scripted server

- **Wave:** 113
- **Crates:** `ko-files`, `ko-api`
- **Depends on:** 0205, 0206

## Files you own

`crates/files/**`, `crates/api/src/files.rs`, `crates/api/src/lib.rs` (routes only),
`crates/api/examples/**`, `crates/api/tests/files_documents.rs`,
`crates/api/tests/files_origin.rs`, `crates/api/AGENTS.md` (the documents section).

## Why

Gaps left by 0205 to 0207 that the owner asked to close: "Saved" chips do not survive a
reload because no route lists documents by the answer they came from; list rows lack
the document fields; the scripted server the UI's real tests run against never writes a
block, so blocks were only ever tested against a mock.

## What to build

1. `GET /v1/files?origin_thread=<thread id>` (combinable with the existing filters and
   paging): the Vault items made from that thread that the caller may read, each with
   `origin: { thread, message }`. The origin rule of ADR 0021 holds (a caller who cannot
   read the thread gets nothing for it, with no difference from "no such documents").
   It must not read every item: use the catalog of spec 0194 (add the origin to the
   catalog entry) and prove the read count with the counting store as
   `tests/search.rs` does.
2. Every row of `GET /v1/files` carries `kind`, `version`, `editable` and `origin` (same
   meaning as on `GET /v1/files/{id}`), without an extra read per row.
3. Save and restore responses always carry `version` (the UI found it missing
   sometimes: find where and fix, with a test).
4. `crates/api/examples/ko-server-scripted` (the server `apps/ui/tests/run-real.mjs`
   runs): its scripted model writes answers with blocks when asked. Keep every existing
   scripted answer byte for byte; add questions that produce a valid `ko:table`,
   `ko:chart` (one bar, one pie), `ko:figures` and `ko:steps` answer over statements the
   script also saves, so that the server's real `sanitize_blocks` keeps them (numbers
   present in the cited statements), plus one that writes a block with a number not in
   its sources (so the app shows the lead sentence only) and one with a third block (so
   the fallback Markdown shows). Document the trigger questions in the example's header
   comment for the UI worker.
5. One test in `crates/api/tests` was seen failing once in a full run and not rechecked:
   `postgres_store::an_erasure_stays_pending_while_a_snapshot_holds_the_text_and_finishes_after`
   (panic at `crates/api/tests/postgres_store.rs:782`). Run it 10 times alone and 3 times
   with the whole `ko-api` suite. If it fails, find out why (the document or sign-in work
   of this wave may have changed erasure or purge timing) and report the cause; fix it
   only if the cause is in your files, otherwise write the patch to `/var/tmp/0211.patch`.

## Acceptance

fmt, clippy `-D warnings`, tests for `ko-files` and `ko-api` (with
`KO_TEST_DATABASE_URL`), `scripts/adlc lane 0211 --owned-only`.
