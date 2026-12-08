# ADR 0018: Packs are refreshed on a short delay, not inside the save's job

- **Status:** accepted 2026-12-08 by the owner ("Do your recommendation": option B, a 60 second bound)
- **Date:** 2026-12-08

## Context

A pack is the stored summary of what is known about a subject, a type, the tenant or a
goal. Today the worker's ingest group rebuilds every pack its saves made stale before
the group ends: about 28 packs and 28 model calls for a group of 14 saves (spikes 0154,
0159). After specs 0155 to 0162 it is the largest cost left per save, and with a model
that takes time it is most of a group. ADR 0016's target is 50 saves a second for one
tenant, each stored within 60 seconds.

Answers do not need the pack to see a new fact: the answer path searches claims and
walks the graph at the head, and uses packs as background (`crates/answer/AGENTS.md`).
What a late pack delays is the summary.

Options put to the owner: (A) keep the rebuild inside the group; (B) rebuild on a
delay, bounded; (C) rebuild only when someone asks.

## Decision

B. A save's job no longer rebuilds packs. It records that packs are due for the tenant;
a refresh runs after a short delay and rebuilds every pack made stale since the last
refresh, once, whatever number of saves touched it.

- **Bound.** A pack made stale by a save is rebuilt within 60 seconds of that save when
  the worker is not behind: the refresh is due 30 seconds after the first save it
  covers, which leaves the rest for the run. The delay is a setting.
- **What a reader sees.** New claims are searchable and answerable at once, as now. A
  pack may be up to the bound behind. An answer that loads a pack and has found a claim
  about the pack's target that the pack was built before treats the pack as behind:
  the claims win, and the answer does not present the pack's summary as current. This
  is decided at read time from what the answer already holds; no write per save.
- **What is not delayed.** Erasure, retraction and anything else that removes text: the
  packs that cite it are rebuilt at once, as today. A pack must never keep erased text
  for the length of the delay.
- **Durable.** The pending refresh survives a restart (it is a queued job, one per
  tenant, not a timer in memory).
- **A due refresh goes first** (added after spike 0166, spec 0168). Taken in queue
  order the refresh waited behind every job queued before it, and a pack was as late as
  the queue was long. A refresh whose time has come is the tenant's next job, ahead of
  older ordinary jobs; it never passes an erasure job queued before it. Refreshes of a
  tenant are at least one delay apart, so they take a small share of the lane.
- **A pack the model will not summarise.** When the model gives no summary for a pack,
  the refresh is retried with a doubling back-off (at least 30 seconds, at most an hour)
  for up to six tries of three attempts each, then given up on and left dead-lettered
  with an error log; those packs stay stale until a later save or tick touches them, as
  the inline path left them. A save made during a back-off still gets its own refresh at
  its own due time. Failures that are not a model skip (store or queue trouble) are
  retried without limit.
- **Tests and small installs.** A delay of 0 keeps today's behaviour (packs rebuilt in
  the save's job). The library default stays 0; the server's default is 30 seconds.

## Consequences

- A burst of saves on one subject costs one pack rebuild, not one per group: fewer
  model calls and lower model spend.
- For up to the bound, a pack summary can omit a just-saved fact. Screens that show a
  pack show when it was built.
- The freshness promise in `crates/packs/AGENTS.md` changes from "rebuilt by the job
  that made it stale" to "rebuilt within the bound"; tests that pin the first are run
  at delay 0 and stay.
- If the worker is behind by more than the bound, packs are behind by as much. The
  queue's depth already shows that.
- Not measured when this was decided. Spec 0164 builds it; a load rerun measures it.
