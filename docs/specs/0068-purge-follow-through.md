# 0068: Erasure purge, followed through (file erasure, retry, state in the API and UI, the image's health check)

Wave 31. Depends on 0066. Read ADR 0014, spec 0066 and its land note in `work/done/0066.toml`,
`crates/graph/AGENTS.md` and `crates/files/AGENTS.md`.

1. **File erasure is purged too.** `erase_file` writes its own commit message, so
   `Graph::purge_erased` (which finds erasures by the "erase source <id>;" message) never
   sees it. Find every path that erases (source, person, file, connector deletion, Slack)
   and make each one visible to the purge by one shared, typed marker on the erasure commit
   rather than by parsing messages; keep recognising the old message so existing data
   still purges. Test each path: after erase and purge, a scan of everything the store can
   return finds no text of the erased item, including perceptions and claims derived only
   from the file.
2. **A pending purge is retried.** Today `Job::PurgeErased` is queued once, when the
   erasure settles; if it fails for good, or the store answered `Unsupported`, nothing
   queues it again until the next erasure. The worker's periodic tick queues a purge for a
   tenant that has a pending erasure older than an hour and no purge job waiting (not for
   `Unsupported`: that is logged once per tick at warn with the tenant id, no text).
3. **The deadline is visible.** `KO_ERASURE_PURGE_DAYS` (1 to 365, default 30) read with
   the other settings. An erasure whose purge is pending past the deadline is "overdue".
4. **API.** The response of each erase route gains `purge: {state: "pending"|"done"|"overdue",
   erased_at, purged_at, due_at, reason}` (reason only when the store cannot purge), and
   `GET /v1/admin/erasures` (admins; the same policy check as the audit export) lists
   erasures with that object, newest first, ids and times only, never text. Added fields
   only.
5. **UI.** The admin area gets an Erasures view: a table of the above with a plain
   sentence for each state ("Removed from stored history on …", "Waiting to be removed
   from stored history; due by …", "Overdue: …", "This storage cannot remove it from
   history yet"). The confirmation shown after erasing says that stored history is purged
   within N days and that backups older than that must be allowed to expire. Mock and
   real UI tests.
6. **The image's health check follows `KO_BIND`.** `deploy/docker/Dockerfile.server` and
   `Dockerfile.server-omnigraph` probe `127.0.0.1:8080` whatever the server binds. Probe
   the port of `KO_BIND` (a small script in `deploy/docker/`, no proxy variables honoured
   for the probe). You cannot build images here; test the script itself with `sh`.
7. `docs/DEPLOY.md`: document `KO_ERASURE_PURGE_DAYS` and the backup-retention duty in the
   settings table and in a short "Erasure" section.

## Files you own

`crates/graph/**`, `crates/files/**`, `crates/worker/**`, `crates/api/**`, `crates/slack/**`
and `crates/connectors/**` only where an erase path lives, `apps/ui/**`, `deploy/docker/**`,
`docs/DEPLOY.md`. Not `backends/omnigraph` (worker67 is in it), not `crates/store`.

## Acceptance

`./scripts/check.sh` passes apart from the ledger line; both UI suites pass. Report per
item, with the list of erase paths you found.
