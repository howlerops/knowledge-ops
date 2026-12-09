# Postmortem: database failover outage (SEV1), 2026-05-14

Author: Arjun Patel. Reviewed 2026-05-21 with Ravi Menon, Tomasz Kowalski and Lucia Ferreira.
Sent to affected Enterprise customers on 2026-05-22.

## Summary

On Thursday 2026-05-14 the Acme Close web application and API were unavailable for **38 minutes**,
from 09:12 to 09:50 US Central, and degraded for another 20 minutes while queues drained. This is
our only SEV1 of 2026. May availability was 99.91%, below the Enterprise commitment of 99.95%
and just above the Growth and Scale commitment of 99.9%. Service credits for Enterprise
customers were issued on request (10% of the month's fee).

## Timeline (US Central)

- 09:05 AWS schedules a maintenance reboot of the primary Postgres instance. Not announced to us
  as urgent.
- 09:12 The primary reboots; the standby is promoted, as designed.
- 09:13 The application cannot connect: connections go to the old primary's address.
- 09:17 Alert fires. Arjun Patel (on call) declares SEV1.
- 09:24 Status page updated; Enterprise customers messaged.
- 09:31 The engine cannot start: a replication slot left by the analytics export is stuck on the
  new primary and blocks WAL recycling, so the disk fills.
- 09:42 Slot dropped manually, disk cleared.
- 09:50 Application healthy. Queues drain until 10:10.

## Cause

Two problems. The connection string pointed at the instance address, not the cluster endpoint.
And the analytics export created a logical replication slot that is not carried across a
failover, and it left a stale one on the standby.

## What went well

The standby promoted in under a minute. The runbook for slots existed in a draft that Arjun found.

## What did not

38 minutes of downtime: the decision to drop the slot waited on a second opinion for 11 minutes.
The runbook was not tested. Customers were told by e-mail, not the status page first.

## Follow-ups

1. Use the cluster endpoint everywhere. Done 2026-05-15 (Ingrid Solheim).
2. Remove the analytics slot; use a read replica instead. Done 2026-05-29 (Yusuf Demir).
3. Failover drill every quarter. First drill on 2026-06-19. Owner: Arjun Patel.
4. Status page updated before e-mail in the incident process. Done (June revision).
5. Release 4.3 includes the runbook and the tooling to drop slots safely.
