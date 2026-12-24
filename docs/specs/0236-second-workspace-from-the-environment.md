# 0236: A real workspace beside the sample one, made from the environment

- **Wave:** 123
- **Crates:** `ko-api`
- **Depends on:** 0208 (members, emailed links)
- **Plan reference:** `docs/adr/0025-shared-entries-and-a-second-workspace.md` points 6 and 7

## Goal

One setting makes a second, empty workspace on the same server, with its own admin, separate from the
sample workspace. While the setting is unset nothing changes.

## Files you own

`crates/api/src/workspace.rs` (new), `crates/api/src/{serve,members,lib}.rs`,
`crates/api/tests/entries.rs` (its section), `deploy/fly/fly.toml`, `.github/workflows/deploy-fly.yml`,
`scripts/dev/stage_workspace_admin.sh`, `scripts/dev/tests/test_dev.py`, `deploy/compose.yaml`,
`deploy/helm/knowledge-ops/`, `docs/DEPLOY.md`, `docs/DEPLOY-FLY.md`, this spec, the work item.

## Public API (contract)

- `KO_WORKSPACE_ADMIN_EMAIL` (secret-like, never logged): the switch, and the admin's address.
- `KO_WORKSPACE_SLUG` (default `main`), `KO_WORKSPACE_NAME` (default the slug).
- `ko_api::{WorkspaceSettings, WorkspaceOutcome, ensure_workspace}`.

## Behaviour

1. Unset or blank `KO_WORKSPACE_ADMIN_EMAIL`: nothing is read, made or logged.
2. Set, and no workspace has the slug: it is made, empty, with that address as its admin and no mail
   domain, so nobody else joins by signing in. The admin then signs in by emailed link.
3. Later starts find it and change nothing; a new name given in Settings is kept. If it has no active
   admin left, the address becomes one (as `KO_BOOTSTRAP_ADMIN_EMAIL` does).
4. An address that belongs to another workspace, or whose mail domain does, is refused.
5. A bad value or a failure is one error line that names the setting and never the address. The server
   starts and serves the other workspace all the same.
6. It runs beside the start, so a start after a sleep is no slower, and the process stays up until it
   is done.
7. The Fly deploy copies the address from the repository secret of the same name when it exists, by
   standard input, and never on a rollback.

## Acceptance tests

`the_workspace_settings_are_off_until_an_address_is_given`,
`a_second_workspace_is_made_once_beside_the_first` (`crates/api/tests/entries.rs`);
`StageWorkspaceAdmin` (`scripts/dev/tests/test_dev.py`).

## Out of scope

A screen to make workspaces, one address in several workspaces, removing a workspace.
