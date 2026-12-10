# 0194 (code): Files: content search, and filters answered by the store

- **Wave:** 108
- **Crates:** `ko-files`, `ko-api`, `ko-index` as needed
- **Depends on:** 0183

## Files you own

`crates/files/**`, `crates/api/src/files.rs`, `crates/api/tests/files_*.rs`,
`crates/index/**`, `crates/control/src/file*`, `crates/control-pg/src/file*`. Not
`crates/store-pg` or `crates/worker` (other workers): describe needed changes exactly.

## Problem

`GET /v1/files` (0183) filters and sorts in memory over every file the caller can read,
and its search matches file names only.

## What to build

1. **Content search**: `GET /v1/files?q=...` also matches the extracted text of files
   the caller may read (the text index of ADR 0017 if file text is in it; say what you
   found), returns for each hit whether the name or the content matched and a short
   snippet for content hits (`match: {in: "name"|"content", snippet}`), never leaks text
   of a file the caller cannot read, and never returns erased text. A parameter
   (`in=name|content|all`, default `all`) selects. Existing response fields unchanged.
2. **Filters in the store**: type, since/until, status, sort and paging are answered
   without loading every file: push them down as far as the storage of file records
   allows (say where file records live and what index or query you added), keep the
   permission check correct, keep `total`, keep cursor compatibility where possible
   (say if old cursors stop working). Show with a test that a page of 50 from 5,000
   files reads a bounded number of records.
3. Tests for both, including permissions and erasure; the 0183 tests keep passing.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test` for each crate changed, with and without
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
