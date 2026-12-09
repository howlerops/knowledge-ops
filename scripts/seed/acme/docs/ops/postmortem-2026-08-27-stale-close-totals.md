# Postmortem: stale close dashboard totals (SEV2), 2026-08-27

Author: Chloe Park. Reviewed 2026-09-02 with Priya Nair, Tomasz Kowalski and Sam Adeyemi.

## Summary

Between 2026-08-27 08:40 and 2026-08-28 03:10 US Central the close dashboard showed
totals that were up to **6 hours** old for 63 tenants. It was month-end week: controllers made
sign-off decisions from numbers that did not include entries posted in the last hours. Individual
task lists and the audit trail were correct. Two customers (Northfield Credit Union and Orchard &
Pine Hospitality) reported wrong totals; Northfield held a sign-off for a day.

## Cause

Release 4.4 added a 30-second cache for the dashboard totals, invalidated on a timer. A change in
the event projection job on 2026-08-26 made the invalidation message arrive after the cache had
refilled. Under month-end load the projection lagged, and the cache kept the old totals.

## Timeline (US Central)

- 08:40 First stale totals (customer report at 11:25).
- 11:25 Ticket from Orchard & Pine. Support suspects a browser cache.
- 13:00 Second ticket from Northfield; engineering engaged.
- 14:10 SEV2 declared by Ingrid Solheim.
- 16:30 Cache disabled by a feature flag; totals correct again for new requests.
- 03:10 (next day) Last tenant recomputed.

## Impact

Sixty-three tenants, 6 hours of stale numbers, one delayed sign-off. No wrong data was stored.

## Follow-ups

1. Event-sourced totals instead of a timed cache: "close dashboard 2.0", planned for March 2027
   (Arjun Patel and Chloe Park). Until then the cache is off for month-end days (last 3 and
   first 5 business days).
2. Alert on projection lag above 60 seconds. Done 2026-09-04.
3. Add a "last updated" timestamp to the dashboard. Shipped in 4.5.
4. A customer note was sent to all affected tenants on 2026-09-03.
