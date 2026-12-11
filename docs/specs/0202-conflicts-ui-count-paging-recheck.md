# 0202 (code): Conflicts screen uses the count, pages, and can start a re-check

- **Wave:** 110
- **Crates:** none (`apps/ui`)
- **Depends on:** 0199, 0201

## Files you own

`apps/ui/**`.

## What to build

1. The tab-bar and sidebar badge read `GET /v1/conflicts?count=1` (`{ "open": n }`)
   instead of loading the whole list. Refresh it when a conflict is resolved and when
   the Conflicts screen loads.
2. The Conflicts list requests `GET /v1/conflicts?limit=50` and loads further pages with
   `&cursor=<next_cursor>` while `next_cursor` is present ("Show more" at the end of the
   list, and automatically when the end scrolls into view). Same for the closed list
   (`include=closed`). Pages are concatenated in order.
3. For admins, a "Check saved statements again" action on the Conflicts screen:
   `POST /v1/conflicts/recheck` (`{}` or `{ "full": true }` behind a secondary "Check
   everything again" choice with a plain warning that it costs model calls). Show
   progress from `GET /v1/conflicts/recheck` (statements checked of total, conflicts
   found), poll every 3 s only while `running` and the screen is visible, and show the
   end state in words: done, stopped at the limit (with how many statements were not
   reached), failed. 409 `recheck_running` shows the running pass instead of an error.
   Non-admins do not see the action. Read `crates/api/AGENTS.md` for the exact fields.
4. Mock API support and tests for all three (badge uses the count route and never the
   list; paging with 120 conflicts; re-check idle → running → done, stopped at cap,
   409, non-admin hidden), phone and desktop; screenshots of the re-check states.

## Acceptance

`npx tsc -p .` clean, web build ok, `node apps/ui/tests/run.mjs` and
`node apps/ui/tests/run-real.mjs` pass, `scripts/adlc lane 0202 --owned-only`.
