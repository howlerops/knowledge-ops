# 0186 (code): Files on a phone, and the tenant name in settings

- **Wave:** 106
- **Crates:** none (`apps/ui`)
- **Depends on:** 0183; codes against 0185's route

## Files you own

`apps/ui/` only. Commit no screenshot you did not mean to change: if the test run rewrites
unrelated screenshots, restore them (`git checkout -- <file>` is NOT allowed for workers;
list them in your report and the lead restores them).

## Problem

Spec 0183 left these on a phone-width Files screen: the upload card fills the first
screen and pushes search and filters below it; the Status and Sort pills are off-screen
until the bar is swiped, with nothing showing that it scrolls; a file with no readable
text matches no Status value and shows no explanation. Separately, the tenant's display
name can now be changed (0185) but the UI has no field for it.

## What to build

1. **Phone layout of Files**: search and the filter bar are on the first screen. The
   upload card collapses to one compact row or button on narrow widths (the full drop
   area stays on desktop); uploading still works from it. Sort is reachable without
   swiping (for example a fixed sort control at the end of the bar, or a single
   "Filters" entry that opens all of them in one sheet with a count badge: choose what
   reads best and say why). Show that the bar scrolls if it still does.
2. **Files with no readable text**: decide and implement a visible state (a label on the
   row, and say in the report which Status value it falls under or that it has its own).
   UI-only; do not change the server.
3. **Tenant name**: in the admin settings area, a "Workspace name" field that calls
   `PATCH /v1/tenant` with `{"name": "..."}` (admin only: 200 `{"slug","name"}`, 403 for
   others, a validation error for a bad name), shows the error text on failure, and
   updates the header at once. Hidden or read-only for non-admins. Add the route to the
   mock API used by the UI tests.
4. Tests in the existing UI suites (mock suite; real-server suite only for parts whose
   server side exists today: not the rename), new phone and desktop screenshots for the
   Files screen, `tsc -p apps/ui` clean. One mock test
   (`ui_customise_edit_previews_before_saving_and_reverts_to_the_last_saved`) fails
   before this change; do not touch it, report its state.

Build with the nsh 0.8.0 CLI at `/var/tmp/nsh-0.8.0/src/target/release/nsh` as
`apps/ui/AGENTS.md` (or the README) describes.
