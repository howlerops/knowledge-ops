# 0183: better filters on the Files screen

- **Wave:** 105
- **Crates:** `ko-api` (and `apps/ui`)
- **Depends on:** none open
- **Plan reference:** owner feedback 2026-12-09 on the deployed app, phone screenshot: "We need better filters than this"

## Files you own

`apps/ui/src/screens/Vault.tsx`, `apps/ui/src/state/vault.ts`, `apps/ui/src/ui/Filter.tsx`
(new), `apps/ui/src/api/client.ts`, `apps/ui/src/api/types.ts`, `apps/ui/tests/mock-api.mjs`,
`apps/ui/tests/ui.test.mjs`, `apps/ui/tests/real.test.mjs`, `apps/ui/docs/**`,
`apps/ui/README.md`, `crates/api/src/files.rs`, `crates/api/tests/files_filters.rs` (new),
`crates/api/AGENTS.md`.

## Problem

The Files screen's filters today (see `Filters()` in `Vault.tsx`): a search box that only
searches when Enter or a separate "Search" button is pressed; five chips ("All files", "Mine",
"Shared with me", "Company", "Team") that mix two different questions (whose file, and where
it is kept); a second row of five type chips; and the "Search" button sitting in the chip
row like a sixth type. On a phone this is three wrapped rows of ten pills before the first
file, with no way to sort, no way to filter by date or by whether the file has been read,
no count of results, and nothing that says which filters are on. Reloading loses them.

## What to build

### Screen (phone first: 390 px wide; also 1280 px)

1. **Search as you type.** The search box filters after a short pause in typing (about
   300 ms, through a timer the tests can drive: no wall-clock sleep in tests), shows a clear
   (x) control when it has text, and has no "Search" button. Enter still searches at once.
   A newer search replaces an older one in flight; a late answer to an old search is never
   shown.
2. **One filter bar, one row, never wraps.** Under the search box a single row of compact
   controls, scrolling sideways on a narrow screen if it must: **Where**, **Type**, **Added**,
   **Status**, and at the right end **Sort**. Each is a pill that shows its current value
   ("Type: PDF") and opens a menu of choices; a pill with a non-default value is drawn as
   selected. Build one reusable `ui/Filter.tsx` menu-pill component for this (keyboard and
   screen-reader usable: role, label, Escape closes, arrow keys or Tab move, the choice
   is announced). Use nsh's own overlay or menu primitive if it has one; check its types in
   `.nsh/types` before inventing one.
   - **Where** (one choice): Anywhere; My files; Shared with me; Company; Team. (This
     replaces the five mixed chips: "My files" is owner mine; "Shared with me" is owner
     others; Company and Team are placements.)
   - **Type** (several may be on at once): PDF, Documents (Word, text, Markdown),
     Spreadsheets (Excel, CSV), Images, Audio, Other. Use the MIME types and extensions the
     upload path already recognises (`kindLabel` in `state/vault.ts`).
   - **Added** (one choice): Any time; Today; Last 7 days; Last 30 days; This year.
   - **Status** (one choice): Any; Ready; Still being read; Could not be read. From the
     item's `extraction` state, the same one `ReadingChip` shows.
   - **Sort** (one choice): Newest first (default); Oldest first; Name A to Z; Largest first.
3. **What is on, and how many.** Under the bar: the result count ("12 files", "No files
   match"), and one removable chip per active filter ("PDF x", "Last 7 days x", "\"budget\"
   x") with "Clear all" when two or more are on. The empty state for "no match" keeps its
   "Clear filters" action.
4. **Filters live in the URL** (`/files?q=budget&type=pdf,images&added=7d&sort=name`), through
   the router the screen already uses, so a reload, the back button and a shared link keep
   them. Unknown or malformed values are dropped, never an error screen.
5. Keep everything else on the screen as it is (upload, the list rows, paging, the detail
   panel). Keep the visual language of spec 0031 (tokens, radii, `FOCUS`); no new colours.

### API (`GET /v1/files`)

6. New optional query parameters, each validated (a bad value is a 400 with a plain
   message, as `owner` is today): `type` accepts a comma-separated list of the groups above
   (`pdf,documents,spreadsheets,images,audio,other`) and matches any of them (the existing
   single `mime` prefix parameter keeps working); `since` and `until` (RFC 3339) bound
   `uploaded_at`; `status` (`ready`, `reading`, `failed`); `sort` (`newest`, `oldest`,
   `name`, `size`). The response gains `total`: the number of items that match the filters,
   before paging. Paging must stay correct for every sort (the cursor must carry what the
   sort needs; an old-format cursor with the default sort keeps working). Permission
   filtering is unchanged: every filter applies only to items the caller can read, and
   `total` counts only those.
   The date choices are computed in the client from the person's clock and sent as
   `since`; the server does not guess a time zone.
7. Do it in `crates/api/src/files.rs` over what `files.list` returns (as `owner=others` is
   done today). Do not change `ko-files`. Say in the report what that costs for a tenant
   with many files and what a pushed-down filter would need.

## Tests

- `crates/api/tests/files_filters.rs` (offline, in-memory runtime as `crates/api/tests/files.rs`
  does): each parameter alone and combined; several types at once; `total` with paging;
  paging through every sort without a repeat or a gap, including equal names and equal
  sizes; bad values are 400; a file another person kept private never appears or counts.
- `apps/ui/tests/mock-api.mjs` serves the new parameters and `total` with the same
  semantics; `ui.test.mjs` covers: typing searches without a button and a stale answer is
  dropped; each pill's menu by mouse and by keyboard; several types; chips remove; "Clear
  all"; the count; the URL round trip (set filters, reload, same list); phone width: the
  bar is one row and nothing overflows the page sideways (assert `scrollWidth` of the page
  equals its width). `real.test.mjs`: one pass against the real server (upload three files
  of different types, filter by type and by search, sort by name).
- Screenshots (deviceScaleFactor 2) written to `apps/ui/docs/`: phone and desktop, with no
  filters, with a menu open, and with three filters on.

## Toolchain

The UI is built with nsh 0.8.0 (see `apps/ui/README.md`, `docs/adr/0008-ui-build-notes.md`).
It is not installed here any more and the released binary cannot fetch its web component
through this sandbox's proxy: build the CLI from source at tag `v0.8.0` into
`/var/tmp/nsh-0.8.0` (not in the repository, not under `target/`; about 25 minutes; it
survives a container restart) exactly as ADR 0008 describes, including the `.cargo-lock`
marker. If the source cannot be fetched, stop and report: do not land UI code that was never
built and run.

## Acceptance

`scripts/adlc verify 0183` passes; `node apps/ui/tests/run.mjs` and
`node apps/ui/tests/run-real.mjs` pass (report the tails); `tsc -p apps/ui` is clean; the
screenshots exist and you have looked at them (say what you saw, including anything that
looks wrong).
