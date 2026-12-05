# ko-connectors

Connector trait and Slack/Drive/Notion/Jira/Linear/GitHub. CLOSED.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-connectors
    cargo clippy -p ko-connectors --all-targets -- -D warnings

Spec: `docs/specs/0020-connectors-core.md`.

## Layout

- `src/item.rs`: `ExternalItem`, `Page`, `Connector`, `ConnectorError`.
- `src/sync.rs`: `SyncEngine`, `SyncConfig`, `SyncReport`, `chunk`, `restricted_label`.
- `src/http.rs`: crate-private reqwest helpers (`client`, `join`, `redact`, `send`, `Reply`).
- `src/github.rs`: the GitHub connector. One file per connector.
- `tests/common/mod.rs`: tenant setup and a scripted in-test `Connector`.

## Invariants

- The engine needs a system ctx (`Graph::system_store` gives `NotSystem` otherwise) and
  writes only to `main` with `Cause::Connector { name }`. Tenant data is never reached
  without a `TenantCtx`.
- Ids are deterministic: Document = UUID v5 of `"<connector>:<external_id>"`; Source = UUID v5
  (namespace = document id) of `"<index>:<sha256 of chunk>"`; cursor node =
  UUID v5 of `"connector-state:<name>"`. Do not change the namespace constant in `sync.rs`.
- Idempotent: an item is unchanged when the Document matches (title, uri, connector, labels,
  scopes), every chunk exists with the same text and labels, and no other inline chunk remains.
  Unchanged items write nothing; a page that changes nothing (cursor included) makes no commit.
- Re-sync never duplicates `derived_from` edges: they are added only for chunk ids that did
  not exist yet. A shredded chunk whose text returns is rewritten in place and reported as new.
- Shredding replaces `content` with `Shredded { at: now }` and keeps the node, its labels,
  scopes and edges. Deleted items keep their Document as a tombstone.
- The cursor lives in a `ConnectorState` node (label `internal`) written in the same commit as
  the page, so a crash resumes from the last committed page. A page without `next_cursor`
  keeps the stored cursor and ends the run.
- Restricted content carries `restricted:<connector>` on Document and Sources; clearance is
  granted to roles in the graph. `restricted_label` sanitises the name so it is total.
- Secrets never reach `Debug` or errors: connectors implement `Debug` by hand and pass the
  secret to `http::send` / `Reply::status_error` / `http::redact`.
- Tests never contact external hosts: use `wiremock` on 127.0.0.1.

## How to add a connector

1. Create `src/<name>.rs` with a struct holding credentials, a `reqwest::Client`
   (`http::client()`) and a hand-written `Debug` that redacts credentials.
2. `impl Connector`: `name()` returns a lowercase constant; `pull(cursor)` fetches one page
   oldest first and maps entries to `ExternalItem` (stable `external_id`, `restricted` from the
   source ACL, `deleted: true` for tombstones, `language: "und"` when unknown). Use
   `http::send(req, Some(secret))`, then `reply.rate_limited()` / `reply.status_error(secret)`.
   Return `next_cursor` as an opaque string and `done` when the source has nothing more.
3. In `src/lib.rs` add `pub mod <name>;` and `pub use <name>::<Type>;`.
4. Add `tests/<name>.rs` with wiremock covering request shape, mapping, pagination, rate
   limits and token redaction. The sync engine needs no change.

- Deletion at the source (spec 0068): a `deleted` item is erased with `Graph::erase_source_for(..,
  ErasureOrigin::Connector)` (claims retracted and redacted, key shredded); `SyncReport.erasures` lists
  them so the worker settles them and queues the purge. A changed item only shreds its stale chunks.
