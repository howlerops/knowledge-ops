# 0098: Customisation as data: personal, team and organisation (server side)

- **Wave:** 46
- **Crates:** `ko-api`
- **Depends on:** 0097
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (layer 1, decision 4, addendum)

## Goal

Everyone can shape the app with data: settings, keys, themes and layouts. A person keeps
their own, can share one with a team they belong to, and a tenant admin can set
organisation defaults, some of them mandatory. No code runs. The UI that applies and
edits these is a later spec; this is the API it will use.

## Files you own

`crates/api/src/custom.rs` and `crates/api/src/custom/**` (new),
`crates/api/tests/customisation.rs` (new), `crates/api/AGENTS.md`, and additive edits to
`crates/api/src/lib.rs` (module, routes). Anything else: report, do not edit.

## Behaviour

1. **Items.** A customisation item has `kind` (`settings`, `keys`, `theme`, `layout`),
   `name`, `scope` (`personal`, `team:<team id>`, `org`), `author`, `version` (integer,
   starts at 1), `content` (JSON), `content_sha256`, `mandatory` (org scope only),
   `updated_at`. Content is at most 64 KiB.
2. **Validation is strict and by kind.** Define a schema per kind in code (document it in
   the crate guide; it becomes the `AGENTS.md` a person's agent reads): a theme is a map
   of known token names to colours, lengths or font stacks; keys map known command ids to
   key chords; settings are known keys with typed values; a layout is a tree of known
   panel and screen ids with sizes. Unknown fields, unknown ids, URLs, and any string
   that could be markup or script (`<`, `javascript:`, `url(` in a theme value) are
   refused with 422 and a pointer to the offending path. Nothing here is ever evaluated.
3. **Routes** (all signed in; all tenant-scoped through `TenantCtx`):
   - `GET /v1/custom/effective` -> what applies to the caller, per kind, with where each
     part came from. Order: mandatory org items win; then personal; then team items the
     caller has turned on; then non-mandatory org defaults; then the built-in default.
     State the merge rule per kind (settings, keys and theme merge by key; a layout is
     taken whole from the highest source).
   - `GET /v1/custom/items?scope=&kind=`, `GET /v1/custom/items/{id}`.
   - `PUT /v1/custom/items/{id}` (create or new version; `If-Match: <version>` required
     on update, 412 on mismatch), `DELETE /v1/custom/items/{id}`.
   - `POST /v1/custom/items/{id}/share` `{ "team": "<team id>" }`: makes a team-scoped
     copy pinned to this version. Only the author, only to a team they are in.
   - `POST /v1/custom/items/{id}/enable` / `disable`: a member's own choice for a
     team-shared item (off until they turn it on). Mandatory org items cannot be disabled.
4. **Who may write.** Personal: the person. Team: the author of the shared copy (a new
   version is shared again); a team lead or tenant admin may remove it. Org: tenant
   admins only (use the existing authorizer's admin action), including `mandatory`.
   A person never sees another person's personal items or a team's items they are not in:
   404, not 403.
5. **Storage.** Tenant data: every read and write takes `&TenantCtx`. Store through the
   tenant graph or the tenant's existing settings store, whichever fits without editing
   another crate; it must survive a restart on the persistent server. Say which and why.
   Erasing a person removes their personal items and their authorship of shared copies
   (report what the erase path needs if it is outside your lane).
6. **Audit.** Sharing, org changes and mandatory changes write ledger events (who, item
   id, version, hash, scope); not the content.
7. **A bad item never breaks the app.** `effective` skips an item that no longer
   validates (after a schema change) and lists it under `skipped` with the reason.

## Acceptance tests (`crates/api/tests/customisation.rs`)

- The precedence order, per kind, with all four sources present; `effective` names each source.
- Validation refusals: unknown field, unknown id, oversized, markup, `javascript:`,
  `url(`; each returns the offending path.
- Privacy: another person's personal item and another team's item are 404; another
  tenant's items are unreachable with the same ids.
- Sharing: only the author, only to their team; the copy is pinned (editing the personal
  item does not change it); enable and disable are per member; mandatory org cannot be
  disabled; a non-admin cannot write org items.
- `If-Match` conflicts; version increments; hash matches content.
- Ledger events without content. A skipped invalid item does not fail `effective`.

## Out of scope

Code mods (layer 2), the UI, desktop app-home files, dev access.
