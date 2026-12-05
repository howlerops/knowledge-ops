# 0100: Canary UI bundles, the CI callback, and erasing customisations

- **Wave:** 47
- **Crates:** `ko-api`
- **Depends on:** 0097, 0098, 0099
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (decision 2 and addendum)

## Goal

Close the loop on the server: CI reports what happened to a change request; a
dev-access person can switch their own session to that branch's UI build; and erasing a
person also erases their customisations.

## Files you own

`crates/api/src/dev.rs`, `crates/api/src/dev/**`, `crates/api/src/ui.rs`,
`crates/api/src/admin.rs` (the `erase_person` handler only), `crates/api/src/custom.rs`
(only what erasure needs), `crates/api/src/config.rs` (new variables only),
`crates/api/src/lib.rs` (additive), `crates/api/tests/dev_canary.rs` (new),
`crates/api/tests/customisation_erase.rs` (new), `crates/api/AGENTS.md`.

## Behaviour

1. **Callback from CI.** `POST /v1/dev/requests/{id}/result` with the body shape of
   `scripts/dev/write_result.py`'s `result.json` (read it; do not change it):
   branch, pull request URL, outcome, and optionally `canary_id`. Authenticated by an
   HMAC-SHA256 signature header over the raw body with the shared secret
   `KO_DEV_CALLBACK_SECRET` (constant-time compare; a timestamp in the signed payload,
   refused if older than 10 minutes by the injectable clock; replay of the same body is
   idempotent). Unset secret: the route is 404. It moves the request to `opened`,
   `check_failed`, `refused` or `failed`, fills the optional fields, and writes a ledger
   event. The pull request URL must be on the configured repository
   (`https://github.com/<KO_DEV_REPO>/pull/<n>`); anything else is refused.
2. **Canary bundles.** `KO_UI_CANARY_DIR` is a directory with one built UI per
   sub-directory named by canary id (`^[a-z0-9]{8,40}$`). `POST /v1/dev/canary`
   `{ "canary_id" }` (dev access only; the id must exist on disk and belong to one of the
   caller's own requests) sets a
   cookie `ko_canary` (HttpOnly, Secure when the request is https, SameSite=Lax, 8 hours)
   and writes a ledger event; `DELETE /v1/dev/canary` clears it. The UI file handler
   serves from the canary directory when the request carries a valid session of a person
   who has dev access now and the cookie names an existing bundle; otherwise it serves
   the normal UI and ignores the cookie (a person who loses dev access loses the canary
   at once). `/v1/**` is never served from a bundle. Responses for a canary carry
   `Cache-Control: no-store` and a header `X-KO-Canary: <id>`; `GET /v1/me` gains
   `canary: <id>|null`. Path handling must resist traversal (the id pattern, no
   symlinks out of the directory).
   How bundles get into that directory (the CI build and an upload) is a later spec.
3. **Erasure.** `erase_person` calls `erase_person_customisation`, includes its commits
   in the set the purge rewrites, and reports the counts as the other parts do. After the
   purge, the person's personal item names and content are not readable at any old
   commit (follow how the existing erase parts are tested in `tests/erase_person_*.rs`).

## Acceptance tests

- Callback: good signature moves the state and fills fields; bad signature, stale
  timestamp, unset secret (404), foreign pull request URL, unknown id are refused; a
  replay changes nothing; the secret never appears in logs or errors.
- Canary: a dev person switches and gets the canary's `index.html` and assets with the
  headers; a non-dev person with the same cookie value gets the normal UI; removing the
  person from `KO_DEV_ACCESS` (rebuild the settings) returns them to normal; another
  dev person cannot select a canary of a request that is not theirs; traversal ids and
  a symlinked bundle are refused; API routes are unaffected.
- Erasure: after erase and purge, a search of every commit's content for the item name
  and a sentinel value finds nothing; shared copies remain without the author.

## Out of scope

Building and uploading bundles in CI, the UI panel, Postgres storage of requests.
