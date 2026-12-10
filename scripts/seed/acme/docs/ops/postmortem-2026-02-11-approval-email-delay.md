# Postmortem: delayed approval e-mails (SEV2), 2026-02-11

Author: Chloe Park. Reviewed 2026-02-17 by Tomasz Kowalski, Arjun Patel and Marcus Bell.

## Summary

On Wednesday 2026-02-11, approval request e-mails and in-app notifications were delayed by up
to **3 hours 10 minutes**, between 13:20 and 16:30 US Central. No data was lost. Approvals in the
web application were not affected; people who relied on the e-mail did not see their tasks.
Forty-one tenants were affected; two (Brightwater Logistics and Kestrel Medical Supplies) opened
tickets.

## Timeline (US Central)

- 12:55 Deploy of the notification service, build 2026.02.11-3, with a new consumer group name.
- 13:20 The old consumer group stops processing; the new one cannot read from the offset.
- 14:35 Brightwater opens a ticket: "approval emails are not arriving".
- 14:50 Support escalates; the on-call engineer (Ingrid Solheim) declares SEV2.
- 15:40 Cause found: the consumer group change reset offsets to "latest" in staging but "none" in
  production, so the consumer was waiting.
- 16:05 Offsets set manually; the queue starts draining.
- 16:30 Backlog cleared. 1,880 e-mails sent late.

## Cause

A configuration default differed between staging and production. Our alerting watched the
consumer's error rate, not its lag, so a consumer that did nothing was invisible.

## What went well

Support noticed within 15 minutes of the first ticket; the fix was a one-line change once found.

## What did not

Detection by customer. Nobody was paged. It took 80 minutes from the first ticket to the right
person.

## Follow-ups

1. Alert on consumer lag, paging at 10 minutes. Owner: Arjun Patel. Done 2026-02-24.
2. Production and staging use the same offset reset policy. Owner: Chloe Park. Done 2026-03-03.
3. A status page note for any notification delay over 15 minutes. Owner: Marcus Bell. Done.
