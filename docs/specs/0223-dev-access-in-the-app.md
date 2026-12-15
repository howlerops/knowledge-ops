# 0223 (code): who may use the dev panel, edited in the app

- **Wave:** 116
- **Crates:** `ko-api`, `ko-control-pg`; `apps/ui`
- **Depends on:** 0220 (shared contract C1, C5, C6, C9)
- **Plan reference:** `findings-and-design.md`, "Shape it", step 1 and gap 9; ADR 0015 decision 1
  (dev access is granted by the platform operator, not by a tenant admin)

## Goal

Letting a product manager or a designer shape changes no longer needs an engineer, a Fly secret and
a restart. The platform operator opens the dev panel, adds a person by workspace and email as a
Shaper or an Engineer, sets how many builds a month they get, and every change is kept in a list of
who changed what. `KO_DEV_ACCESS` keeps working as the bootstrap list of engineers.

## Files you own

As 0220's "Files you own". Nothing new.

## Public API (contract)

0220's shared contract: C1 (roles and the operator), C5 (`runs_limit` from the table), C6 (R16 to R20,
`dev_role` and `dev_operator` in `/v1/me`), C9.

## Behaviour

### Server [server]

1. **Table.** Migration 11 (`0011_dev_access.sql`): `dev_access (id text PRIMARY KEY, tenant_slug
   text NOT NULL, email text NOT NULL, role text NOT NULL CHECK (role IN ('shaper','engineer')),
   monthly_runs integer CHECK (monthly_runs IS NULL OR monthly_runs BETWEEN 0 AND 1000), added_at
   timestamptz NOT NULL, updated_at timestamptz NOT NULL, UNIQUE (tenant_slug, email))` and
   `dev_access_changes (id text PRIMARY KEY, at timestamptz, by_email text, by_tenant_slug text,
   action text, tenant_slug text, email text, role_before text, role text, monthly_runs_before
   integer, monthly_runs integer)` with an index on `(at DESC)`. Email is stored normalised
   (`ko_auth::normalize_email`). A memory implementation backs tests and a server without
   `KO_DATABASE_URL` (there, the in-app list is lost on restart, and the panel says so, rule 9).
2. **Who has access.** At request time, as today: the signed-in person's email in their tenant's
   graph and the tenant's slug. In `KO_DEV_ACCESS`: engineer (C1), whatever the table says. Else in
   the table: that role. Else none: 404 everywhere, as today. Removing a row takes effect on the next
   request; a canary in use falls back to the normal app at once (0100's rule, unchanged).
3. **Operators.** `KO_DEV_OPERATORS` (same format and parser as `KO_DEV_ACCESS`; a malformed entry
   stops the server naming its position, never its value). Nothing in the app can make someone an
   operator. Operator routes answer 404 to everyone else, signed in or not.
4. **Routes.** R16 lists `KO_DEV_ACCESS` entries first as `source: "server_settings"`, `role:
   "engineer"`, `id: "env:<position>"`, `monthly_runs: null`, times null; then the table. Each entry has
   `runs_this_month` (builds counted this calendar month for the person or people with that
   address in that workspace). R17 validates the slug (the registry's rule and an existing workspace,
   else 422 `unknown_workspace`), the email (the access parser's rule, else 422 `invalid_request`
   naming the field), the role and `monthly_runs`; a pair already in the table or in `KO_DEV_ACCESS`
   is 409 `already_listed`. R18 changes role and/or `monthly_runs` (`null` sets the default). R18 and
   R19 on an `env:` id are 409 `wrong_state` with "This person is listed in the server settings.
   Change them there." Requests a person already filed stay theirs after removal, and nobody can open
   them until access is given back.
5. **Audit.** R17, R18 and R19 each write one `dev_access_changes` row (before and after values; the
   operator's email and workspace) in the same transaction as the change, and one ledger event in the
   operator's own workspace (`dev_access.added`, `.changed`, `.removed`) holding the change id, the
   action and the role, never an address. A change that writes nothing (same values) writes no row.
6. **Budgets.** `runs_limit` (C5) is the person's `monthly_runs` when set, else
   `KO_DEV_RUNS_PER_PERSON_MONTH`. 0 blocks builds; filing and shaping still work.
7. **Shaper limits.** A shaper's requests are always on the `ui` lane; R9 stays engineer-only; R2
   `scope=all` gives a shaper their own. An engineer's own requests also start on `ui` and they may
   widen them.
8. **`/v1/me`.** `dev_role` is `engineer`, `shaper` or null by rule 2; `dev_operator` by rule 3;
   `dev_access` is `dev_role != null`.

### Panel [ui]

9. **People tab.** When `dev_operator` is true the panel has two tabs, "Requests" and "People" (an
   operator without a role sees only "People"). "People" lists each entry: email, workspace, a role
   chip ("Shaper" or "Engineer"), "Builds this month: {runs_this_month} of {limit}" (limit = the
   entry's or the default; "Builds are off" for 0), and for `server_settings` entries the line "Set in
   the server settings. Change it there." with no controls. Above the list: "Everyone has used
   {everyone_used} of {everyone_monthly_runs} builds this month."
10. **Add, change, remove.** "Add a person": fields Workspace, Email, Role (Shaper or Engineer, with
    one line each: "Shapers describe changes and try them. Only the app's screens can change." and
    "Engineers can also allow bigger changes and review everyone's requests."), Monthly builds (empty
    means the default, shown as a hint). Errors in plain words: "That workspace does not exist.",
    "That email address does not look right.", "This person is already on the list." Each table entry
    has "Change" (role and monthly builds) and "Remove" with a confirm "Remove {email}? They will no
    longer see the dev panel." Lists refresh after each change.
11. **Changes.** A "Changes" list under People, newest first, from R20: "{when}: {by} added {email}
    ({workspace}) as Shaper", "changed {email} from Shaper to Engineer", "changed {email}'s monthly
    builds from default to 20", "removed {email}".

## Acceptance tests

**[server]** `crates/api/tests/dev_people.rs`:
- `a_person_added_in_the_app_gets_access_without_a_restart` (1, 2)
- `removing_a_person_ends_access_and_their_canary_at_once` (2)
- `server_settings_people_are_engineers_and_cannot_be_changed_in_the_app` (2, 4)
- `only_operators_reach_the_access_routes_and_everyone_else_gets_404` (3)
- `an_operator_cannot_be_made_in_the_app` (3)
- `a_malformed_operator_list_stops_the_server_naming_the_position` (3)
- `unknown_workspace_bad_email_and_duplicates_are_refused` (4)
- `each_change_writes_one_audit_row_and_one_ledger_event_without_an_address` (5)
- `a_change_to_the_same_values_writes_nothing` (5)
- `a_persons_monthly_builds_override_the_default_and_zero_blocks` (6)
- `a_shaper_cannot_widen_or_list_everyone` (7)
- `me_carries_role_and_operator` (8)
- `the_access_list_survives_a_restart_on_postgres` (1; skips without `KO_TEST_DATABASE_URL`)

**[server]** `crates/control-pg/tests/dev_access.rs`: `access_round_trip_and_unique_pair`,
`a_change_and_its_audit_row_commit_together`.

**[ui]** `apps/ui/tests/dev.test.mjs`:
- `dev_people_tab_only_for_an_operator` (9)
- `dev_people_list_shows_roles_budgets_and_server_settings_entries` (9)
- `dev_add_a_shaper_with_a_monthly_budget` (10)
- `dev_add_refusals_are_plain` (10)
- `dev_change_role_and_remove_with_confirm` (10)
- `dev_changes_list_in_plain_words` (11)

## Out of scope

Letting a tenant admin grant dev access (ADR 0015 forbids it). Inviting someone who has no account
in that workspace yet. Reviewer-only seats. Erasing access rows when a person is erased. An ADR 0015
addendum recording that the operator's list now lives in a table edited in the app (the lead's call).
