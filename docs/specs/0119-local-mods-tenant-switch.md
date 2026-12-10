# 0119: A tenant admin can turn local code mods off

- **Wave:** 56
- **Crates:** `ko-api`
- **Depends on:** 0098
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (Decisions on local code mods, 2)

## Files you own

`crates/api/src/**`, `crates/api/tests/**`, `crates/api/AGENTS.md`. If a lower crate must
change (for example where tenant settings are stored), stop and report the exact change.

## Behaviour

1. A tenant setting `local_mods`: `allowed` (default) or `off`. Only a tenant admin may
   change it; reading it needs only a signed-in member of the tenant. Find how the
   existing tenant-level settings and organisation defaults of spec 0098 (customisation)
   and the model settings are stored, authorised and audited, and follow that pattern;
   name the routes you add in your report (expected shape: `GET` and `PUT
   /v1/admin/local-mods`, and the value included wherever the client already loads its
   session or customisation so the UI needs no extra request).
2. Every change writes an audit entry (who, old value, new value) with the bounded retry
   of `audit::commit_retrying`.
3. A client reports the local mods it has loaded: `POST /v1/me/local-mods/loaded` with
   name, version and declared capabilities (no code, no paths). While the setting is
   `off` the report is refused with `403 local_mods_off` and audited; while `allowed` it
   is stored as an audit entry so an admin can see which mods run in the organisation
   (`GET /v1/admin/local-mods/loaded`, admin only, tenant-scoped). Bound the sizes of all
   fields and state the limits.
4. The setting is a policy the client obeys, not a guarantee. Say so in `AGENTS.md` and
   in the route's documentation text; do not claim enforcement.
5. Tenancy: every read and write takes the `TenantCtx`; one tenant's setting and reports
   are never visible to another (test it).

## Acceptance tests

- Default is `allowed`; a member reads it; a non-admin cannot change it (403); an admin
  changes it and an audit entry exists with old and new value.
- With `off`: the load report is 403 `local_mods_off` and audited. With `allowed`: stored,
  listed for the admin, not listed for another tenant's admin.
- Oversized or malformed reports are 400 and store nothing.
- All existing `ko-api` tests pass unchanged.

## Out of scope

The UI; the loader; any enforcement on other routes.
