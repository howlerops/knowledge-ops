# 0205 (code): Vault documents written in the app: create, edit, versions

- **Wave:** 111
- **Crates:** `ko-files`, `ko-api`
- **Depends on:** 0194, 0196

## Files you own

`crates/files/**`, `crates/api/src/files.rs`, `crates/api/src/lib.rs` (routes only),
`crates/api/tests/files_documents.rs`, `crates/api/AGENTS.md` (your section),
`docs/adr/0021-vault-documents-and-versions.md`.

## Why

The owner: "allow generation of vault items directly from chats etc. they should be
editable versioned too like Claude does". Today a Vault item only comes from an upload,
and no route changes its text (the block editor of spec 0198 is read-only on files for
that reason).

## What to build

Write ADR 0021 first (short): how a document's versions are stored so that the rules in
`crates/files/AGENTS.md` still hold. Requirements the design must meet:

- A written document is an ordinary Vault item (`FileItem` beside a `Document`, sealed
  text, labels, scopes, placement, sharing, search, ingest rules) with a `kind`:
  `markdown`, `table` (CSV text) or `chart` (the JSON chart block of spec 0206: treat it
  as opaque JSON here, validate only that it is a JSON object under the size limit).
- Every save makes a new version: number (1, 2, …), author, time, optional short note,
  size. Earlier versions stay readable. Restoring version n makes a new version with
  n's text (history is never rewritten).
- Saves are guarded: `base_version` must be the current version, else 409
  `version_conflict` with the current number (two people editing must not silently
  overwrite each other).
- Only someone who may read the item and is its owner, or a member of a team it is
  shared with for editing if such a right exists today (if it does not, owner and admins
  only: say so in the ADR), may save. Labels: the `LabelNotHeld` rule applies.
- Erasing the item erases every version's text (purge included, spec 0068/0193);
  erasing a person removes their authorship as other erasures do. Add tests for both.
- Ingest (statements extracted from the text) follows the current version only: a save
  re-reads the document the way a replaced upload would; statements from superseded
  text must not stay asserted. Personal and thread items are still never ingested.
- A document made from a chat records where it came from (thread id and message id),
  shown as provenance; it must be readable only by people who may read the item (never
  leak a private thread's id to others: decide and state the rule).
- Limits: text size as for extracted text; at most 200 versions kept readable per
  document (older ones: decide, state, test).
- Uploaded files of a text type (Markdown, plain text, CSV) can be edited the same way:
  the first edit makes version 2 with the upload as version 1. Binary types cannot (422).

Routes (JSON, same auth and error shape as the other file routes):

    POST /v1/files/documents      { name, kind, text, placement?, labels?, note?, origin?: { thread, message } } -> 201 item (version 1)
    PUT  /v1/files/{id}/text      { text, base_version, note? } -> 200 item | 409 version_conflict
    GET  /v1/files/{id}/versions  -> { versions: [{ n, author, at, note, size, current }] }
    GET  /v1/files/{id}/versions/{n} -> { n, text, ... }
    POST /v1/files/{id}/versions/{n}/restore { base_version } -> 200 item
    GET  /v1/files/{id} and /text gain `kind`, `version`, `editable`, `origin`

Document the routes and fields in `crates/api/AGENTS.md`.

## Acceptance

fmt, clippy `-D warnings` and tests for `ko-files` and `ko-api` (with
`KO_TEST_DATABASE_URL`), new tests for every bullet above including the 409, erasure of
all versions, re-ingest on save, and the read count of the versions list (it must not
read every version's text), `scripts/adlc lane 0205 --owned-only`. If another crate must
change (graph, worker, index), do not edit it: write the patch to
`/var/tmp/0205.patch`, say what it does, and mark the tests that need it.
