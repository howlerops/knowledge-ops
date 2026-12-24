# 0235: Shared entries, a change list and the personal token for them

- **Wave:** 123
- **Crates:** `ko-files`, `ko-worker`, `ko-api`, `ko-auth` (words only)
- **Depends on:** 0205 (documents and versions), 0217 (personal tokens)
- **Plan reference:** `docs/adr/0025-shared-entries-and-a-second-workspace.md`

## Goal

A person's own token lets another product (Laelaps) save, change, retire and list decisions, plans and
ideas as documents of the workspace, and follow every change to them with a cursor. No model reads
them by itself.

## Files you own

`crates/files/src/entries.rs` (new), `crates/files/src/{docs,files,item,types,uploads,error,lib}.rs`,
`crates/worker/src/{tenant,worker,error}.rs`, `crates/api/src/entries.rs` (new),
`crates/api/src/{auth,error,files,lib}.rs`, `crates/api/tests/entries.rs` (new),
`crates/auth/src/limits.rs`, the `AGENTS.md` of `files` and `api`, the ADR, this spec, the work item.

## Public API (contract)

`Authorization: Bearer ko_mcp_...` (or a session). The token names the person and the workspace; no
request does.

An entry:

    { "id": uuid, "rev": 42, "state": "active" | "retired" | "replaced",
      "kind": "decision" | "plan" | "idea", "project": string, "title": string, "text": markdown,
      "date": "2026-12-24", "source_url": string | null, "author": {"id","name"} | null,
      "created_at", "updated_at": RFC 3339 UTC, "updated_by": {"id","name"} | null,
      "version": 3, "replaces": uuid | null, "replaced_by": uuid | null, "can_edit": bool }

An erased one, in the change list only: `{ "id", "rev", "state": "erased" }`.

| Route | Body or query | Answer |
|---|---|---|
| `POST /v1/entries` | `{ id?, kind, project, title, text, date?, source_url?, replaces? }` | 201 the entry; 200 the stored one when the caller already saved `id` |
| `PATCH /v1/entries/{id}` | `{ base_rev, title?, text?, kind?, project?, date?, source_url? }` | 200 the entry |
| `POST /v1/entries/{id}/retire` | `{ base_rev }` | 200 the entry, also when already retired |
| `GET /v1/entries/{id}` | | 200 the entry |
| `GET /v1/entries` | `project, kind, state (active), limit (1-100, 50), before` | `{ entries, next }`, last changed first |
| `GET /v1/entries/changes` | `since (0), limit (1-100, 100)` | `{ workspace: {slug,name}, me: {id,name}, entries, next, more }`, oldest change first |

Limits: title and project one line of 1 to 200 characters; text 64 KiB; `source_url` http(s), 2000
characters, no user name or password; a page at most 2 MiB of text (always at least one entry).

Errors `{ error, code, details? }`: 400 `bad_request`; 401 `unauthorized`; 403 `not_uploader`,
`forbidden`, `person_erased`; 404 `not_found`; 409 `rev_conflict` and `entry_not_active` (each with
`current`, the whole entry), `id_taken`, `cursor_ahead`; 413 `payload_too_large`; 429
`quota_exceeded`, `rate_limited`; 503 `write_busy`, `starting`.

## Behaviour

1. An entry is a Markdown document in the company placement. Its author is the caller; no field names
   an author, a place or a label, and unknown fields are refused.
2. `rev` comes from one counter per workspace, taken in the commit that makes the change: a save, an
   update, a retire, being replaced, an edit or restore in the Vault, an erase, and the erasure of the
   person it names.
3. A change names the `rev` it was made from. Another one: 409 `rev_conflict` with the entry as it is,
   and nothing is written. A change that would change nothing writes nothing.
4. `replaces` names an active entry the caller may change; it becomes `replaced` in the same commit.
   A retired or replaced entry cannot be changed, replaced or retired again here (a second retire is
   200). The Vault can still edit its text, which is a change like any other; its state stays.
5. Only its author or an admin changes an entry (as a document, ADR 0021).
6. The change list gives each entry once, as it is now, in every state, ordered by `rev`. `next` is the
   cursor to keep. A `since` above the counter is 409 `cursor_ahead`.
7. No model reads an entry by itself: not on save, not on a new version, not by crash repair, not
   through an interview it is attached to.
8. A label on an entry is refused (409 `entry_labels`); the Vault keeps its text to 64 KiB.
9. The storage quota counts entries. The ledger has ids, sizes, `rev` and state, never words.
10. A personal token opens `/mcp`, `/v1/entries` and what is under it, with its owner's rights now.
11. Another workspace's entry answers like one that never was.

## Acceptance tests

`crates/api/tests/entries.rs`: every rule above; the life of an entry runs on the in-memory store and
on Postgres (`the_same_on_postgres`).

## Out of scope

Private entries, sharing with people outside the workspace, contradiction checks, MCP tools for
entries, un-retiring, a screen to make an entry in the app, tokens for entries only.
