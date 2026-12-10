# Incident process

Owner: Arjun Patel (Site Reliability lead). Revised 2026-06-02, after the May failover outage.

## Severities

| Level | Meaning | Examples |
|---|---|---|
| SEV1 | Acme Close is down or unusable for many customers, or customer data is at risk | Database failover, authentication outage |
| SEV2 | A major function is broken or degraded for some customers, with no workaround | Approval e-mails delayed for hours; stale dashboard totals |
| SEV3 | Minor impact or a workaround exists | One connector slow for one customer |

A support P1 (customer-facing) is usually a SEV1 or SEV2 on our side. Whoever notices an incident
may declare one; the on-call engineer confirms the level.

## Roles

- **Incident commander (IC):** the on-call engineer until someone more senior takes over. Makes
  the decisions and keeps a timeline in the incident channel.
- **Communications lead:** from Support (Marcus Bell's team). Updates the status page within 15
  minutes of a confirmed SEV1 and every 30 minutes after, and messages Enterprise customers.
- **Operations lead:** hands on the fix; at most two people in the system at once.
- **Scribe:** keeps the timeline. For a SEV1 the VP Engineering (Tomasz Kowalski) joins and the
  CTO is informed.

## Steps

1. Declare in `#incident` with `/incident declare` (creates the channel and the PagerDuty incident).
2. Assess and set the level in 10 minutes.
3. Communicate: status page, then customers.
4. Mitigate first, fix later: roll back, fail over, turn off the feature flag.
5. Resolve when the customer-facing symptom is gone for 30 minutes.
6. Postmortem within 5 business days for every SEV1 and any incident that cost a customer a
   credit. Blameless; follow-up items get an owner and a date in Linear.

## On-call

The on-call engineer takes a **two-week rotation**, with a secondary for the second week. The
rota is described in the on-call rules.

## Rules we learned the hard way

- If the incident lasts longer than 30 minutes, someone else writes the customer updates.
- Never test a recovery step for the first time during an incident (the replication slot lesson).
- The status page says what customers see, not what we think the cause is.
- Do not deploy during a SEV1 unless the deploy is the fix.

## Metrics

Mean time to acknowledge: 4 minutes in Q3. Mean time to resolve for SEV1: 41 minutes. SEV1
incidents in 2026 so far: 1. SEV2: 4.
