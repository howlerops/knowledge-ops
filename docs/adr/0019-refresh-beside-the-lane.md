# ADR 0019: A pack refresh runs beside the tenant's lane, not in it

- **Status:** accepted by the owner 2026-12-10. Proposed 2026-12-09 by the lead and built
  under the owner's standing instruction ("the most performant option regardless of the
  refactor required").
- **Date:** 2026-12-09

## Context

A tenant's jobs run one at a time, in its lane (spec 0093), so that two jobs never write
against each other's head. A pack refresh (ADR 0018) is a job like any other and holds the
lane while it runs. Spikes 0174 and 0177: with a model that takes 0.2 s a refresh rebuilds
200 to 360 packs every 30 s and holds the lane 10 to 19 s, 23 to 36 percent of the lane
from 5 saves a second up. Almost all of that is waiting for summary calls. The refresh is
also what ADR 0018's 60 second bound is made of: the bound is the 30 s delay plus the time
to get the lane plus the refresh itself.

Since spec 0170 a refresh no longer needs the lane for correctness: it plans at a head,
commits pinned to it, and when the head moved it reads the log between, re-plans only the
packs whose own inputs changed and commits again. That is what lets it survive the API's
save commits, which never took the lane.

## Decision

A `PackRefresh` does not take the tenant's lane. At most one refresh runs for a tenant at a
time. Ingest, Remember and the other lane jobs run while it runs. Jobs that erase or purge
knowledge still exclude a refresh in both directions (a refresh does not start while one
runs or is queued ahead of it, spec 0168; one does not start while a refresh runs).

A refresh's commit changes only `Pack` nodes (it writes no edges). Lane jobs that lose the
head to such a commit treat it as harmless under the re-pin rule of specs 0172 and 0176:
extraction, detection and belief scoring were read and do not read packs. (With a refresh
delay of 0 a save's job builds packs itself, in its own pinned step outside that rule.)

The jobs that erase are `Settle` and `PurgeErased` (spec 0168's list). A connector `Sync`
also erases deleted items inside its run and is not on the list; its erasure is followed by
a `Settle`, which is. The queue gets two leases for this (spec 0180): one for the lane that
never hands out a refresh, one for a due refresh whatever the lane is doing; on Postgres
both rules are checked in SQL, so they hold across processes.

## Consequences

- The lane is no longer spent on refreshes: by the lane accounts of spike 0177, 38 to 49 ms
  a save save-only and 131 to 152 ms a save in mixed load at 0.2 s. To be measured.
- A refresh and an ingest group now share the model limiter's background places, so each
  can take longer than alone. Asks keep their priority (spec 0108).
- A refresh commits while ingest commits: both sides re-pin more often. The bounds
  (`MAX_REPIN_ATTEMPTS`, `MAX_REPINS`) stay; a refresh that cannot commit fails to the
  queue's back-off as now.
- The same idea applies to the model calls of Remember and of extraction (hold the lane
  only to write). Not decided here; measured first.
