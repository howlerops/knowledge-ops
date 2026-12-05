# 0097: Dev access flag and change requests (server side)

- **Wave:** 45
- **Crates:** `ko-api`
- **Depends on:** 0035, 0093
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (layer 3, decisions 1 and 3)

## Goal

Operator staff flagged with dev access can, from the live app, file a change request
that a coding agent in the repository's CI carries out on a branch and turns into a
pull request. This spec is the server side: the flag, the request API, and the dispatch
to CI. The panel in the UI, the CI workflow and the canary switch are later specs.

## Files you own

`crates/api/src/dev.rs` (new), `crates/api/src/dev/**` (new), `crates/api/tests/dev_access.rs`
(new), `crates/api/AGENTS.md`, and the smallest possible edits to `crates/api/src/lib.rs`
(routes, module), `crates/api/src/routes.rs` (`me` only), `crates/api/src/config.rs` and
`crates/api/src/state.rs` or wherever `ApiState` and its builder live (new fields only),
`crates/api/Cargo.toml`. Anything else: report, do not edit.

## Behaviour

1. **The flag is the operator's.** `KO_DEV_ACCESS` is a comma-separated list of
   `tenant-slug:email` entries read at start (emails normalised as sign-in does). No API,
   tenant admin, SCIM group or role can grant it. Empty or unset: nobody has it and every
   route below answers 404 (the feature does not reveal that it exists). A malformed
   entry stops the server at start with an error naming the entry's position, not its value.
2. `GET /v1/me` gains `"dev_access": true|false`.
3. **Change requests** (all require dev access; others get 404):
   - `POST /v1/dev/requests` `{ "title", "description", "route"?, "screenshot_png_base64"? }`
     (title up to 120 characters, description up to 8,000, screenshot up to 2 MiB)
     -> `201 { "id", "status": "queued" }`. The id is random and unguessable
     (`cr_` + 128 bits).
   - `GET /v1/dev/requests` (the caller's own, newest first), `GET /v1/dev/requests/{id}`.
   - `POST /v1/dev/requests/{id}/cancel`.
   - Status: `queued`, `dispatched`, `failed` (with a reason safe to show), `cancelled`.
     Later specs add what CI reports back (branch, pull request URL, canary id); leave
     optional fields `branch`, `pull_request_url`, `canary_id` in the record now.
4. **Dispatch.** A `ChangeDispatcher` trait with one method that receives the request id,
   title, description, route and the requester's person id (never an email, never tenant
   data). Implementations:
   - `GithubWorkflowDispatcher`: `POST {api}/repos/{owner}/{repo}/actions/workflows/{file}/dispatches`
     with `ref` and `inputs { request_id, title, description, route }`, configured by
     `KO_DEV_REPO` (`owner/name`), `KO_DEV_WORKFLOW` (default `dev-request.yml`),
     `KO_DEV_REF` (default `main`), `KO_DEV_GITHUB_API` (default `https://api.github.com`),
     and the token from `KO_DEV_DISPATCH_TOKEN` (held as a secret type: never logged,
     never in `Debug`, never in an error). Uses the workspace's HTTP client and proxy rules.
   - `NoDispatcher` when `KO_DEV_REPO` is unset: requests stay `queued` and the response
     says dispatch is not configured.
   - Tests use a recording dispatcher and, for the GitHub one, a local stub server.
   The screenshot is stored with the request and is not sent in the dispatch (workflow
   inputs are small); CI fetches it later (later spec).
5. **Untrusted text.** Title and description are written by a person and will be read by
   an agent. The server passes them as data only, never interpolated into a ref, a path, a
   workflow file name or a URL. State this in the code where it is sent.
6. **Audit.** Filing, dispatching, failing and cancelling a request each write a ledger
   event (who, request id, status; not the description). Use the existing audit ledger
   API; if it cannot take a new event kind from this crate, report what is missing.
7. **Storage.** Requests are operator data, not tenant knowledge: keep them out of the
   tenant graph. Use an in-process store behind a small trait (`ChangeRequests`) with a
   memory implementation now; say what the Postgres implementation needs (the
   `control-pg` crate is not yours).
8. **Limits.** At most 20 requests per person per hour (injectable clock), 429 past it.

## Acceptance tests (`crates/api/tests/dev_access.rs`)

- A person not listed gets 404 on every dev route and `dev_access: false`; a tenant admin
  not listed also gets 404; a listed member gets `dev_access: true`.
- The same email listed for tenant A does not have dev access in tenant B.
- File, list, get, cancel; another dev person cannot read or cancel someone else's request.
- Dispatch: recorded inputs are exactly the declared fields; a dispatch failure gives
  `failed` with a reason that contains neither the token nor the response body.
- The GitHub dispatcher against a local stub: correct path, method, `Authorization`
  header present, body as specified; a title containing shell and YAML metacharacters,
  newlines and `../` arrives byte-for-byte as an input value.
- The token never appears in logs (capture them), `Debug` output or error messages.
- Size limits (413/422), rate limit (429), malformed `KO_DEV_ACCESS` refuses to start.
- Each state change writes one ledger event without the description.

## Out of scope

The UI panel, the CI workflow and its agent, the canary bundle and switch, preview
deployments, callbacks from CI.
