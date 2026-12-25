# 0237: The sample admin gets another address

- **Wave:** 124
- **Crates:** `ko-api`, `ko-control-pg`
- **Depends on:** 0236 (a second workspace from the environment)
- **Plan reference:** `docs/adr/0025-shared-entries-and-a-second-workspace.md` point 7

## Goal

The owner wants the real workspace under his normal address and the sample workspace under a
plus-address. His normal address is the sample admin's. Nothing could change a member's address: the
bootstrap setting does nothing once the workspace has an admin, an invitation makes a second person
and leaves the first with everything, and SCIM refuses a new `userName`. This adds one way, for the
operator of the server only.

## Files you own

`crates/api/src/{workspace,directory,members,serve,config,lib}.rs`,
`crates/api/src/dev/{access,store,pg}.rs`, `crates/control-pg/src/dev.rs`,
`crates/control-pg/tests/{dev_access,dev_requests}.rs`, `crates/api/tests/entries.rs` (its section),
`.github/workflows/deploy-fly.yml`, `scripts/dev/stage_workspace_admin.sh`,
`scripts/dev/tests/test_dev.py`, `deploy/compose.yaml`, `deploy/helm/knowledge-ops/`,
`docs/DEPLOY.md`, `docs/DEPLOY-FLY.md`, ADR 0025 (point 7), this spec, the work item.

## Public API (contract)

- `KO_BOOTSTRAP_ADMIN_MOVE_TO` (secret-like, never logged), read only with `KO_WORKSPACE_ADMIN_EMAIL`.
- `ko_api::move_bootstrap_admin`, `WorkspaceSettings::{bootstrap_slug, move_to}`,
  `Bootstrap::AddressElsewhere`, `ChangeRequests::move_address`, `PgDevRequests::move_address`,
  `DevAccess::with_moved`.
- `KO_DATA_DIR/last-workspace.json`: `at`, `workspace`, `bootstrap_admin_moved`, `outcome`
  (`created`, `existing` or an error code).

## Behaviour

1. At a start with both settings, before the second workspace is made: the member of `KO_DEV_TENANT`
   who has the address of `KO_WORKSPACE_ADMIN_EMAIL` gets the new one, in one commit that changes
   nothing else. The person id stays, and with it the role, chats, files, entries, tokens and sessions.
2. Nobody there has the address (every later start): nothing changes.
3. The new address belongs to any member of any workspace, or to another workspace's mail domain:
   refused as `move_address_in_use`. SCIM manages the workspace: refused as `managed_by_scim`. A refusal
   changes nothing, the second workspace is not made either, and the server serves on.
4. What the dev panel keeps by address follows, in that workspace only: requests, notifications and
   the in-app access entry. It is done before the address, so a start cut off in between does both again.
   Entries of `KO_DEV_ACCESS` and `KO_DEV_OPERATORS` for the old address count for the new one too.
   The access list's change log is history and keeps the old address.
5. An audit entry `member_email_changed` names the person, not the address.
6. `KO_BOOTSTRAP_ADMIN_EMAIL` may keep the old address: if the sample ever has no active admin, an
   address that belongs to another workspace is not added again.
7. The Fly deploy copies the new address like the other one; a value that is not one address copies
   neither.

## Acceptance tests

`the_sample_admin_moves_to_another_address_and_keeps_everything`, the same on Postgres,
`the_move_setting_is_an_address_of_its_own` (`crates/api/tests/entries.rs`);
`an_entry_follows_a_changed_address`, the round trip in `dev_requests.rs` (`ko-control-pg`);
`who_is_listed_stays_listed_under_a_changed_address`; `StageWorkspaceAdmin`.

## Out of scope

A screen or route that changes an address, moving a person to another workspace, erasing the old
address from the graph's history (it stays there as for any changed name).
