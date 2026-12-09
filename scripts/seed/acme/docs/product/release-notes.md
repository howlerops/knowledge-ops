# Acme Close release notes

The six most recent feature releases, newest first. Patch releases are not listed.

## 4.5, 2026-11-03

- **NetSuite connector v2** in beta: webhooks instead of polling. Close tasks that wait for a
  NetSuite posting now react within seconds instead of the 5-minute poll.
- **Audit trail export**, first version: download a CSV of approvals and edits for a period from
  the settings page. Bucket delivery is not in this release.
- Approvers can leave a comment when rejecting a journal entry and the preparer is notified.
- Fixed: a checklist task assigned to a deactivated user stayed "in progress" for ever. It now
  moves to "unassigned" and shows on the controller's overview.
- Known issue: the PDF export of a close summary truncates account names longer than 60 characters.

## 4.4, 2026-08-18

- **Accrual Autopilot** beta widened from 8 to 14 customers.
- Close dashboard totals are now cached for 30 seconds (the cache that later caused the
  27 August stale totals incident; see the postmortem).
- Intercompany matching handles three-way matches (two subsidiaries and the parent).
- Reduced the p95 latency of the approval inbox from 1.9 s to 0.7 s for tenants with more than
  50,000 open tasks.
- Removed the 2024 "classic" checklist screen.

## 4.3, 2026-06-10

- **Reconciliation matching** now explains why two lines were matched ("same amount, same date,
  reference contains invoice number").
- Added Sage Intacct connector in beta (read-only).
- Bulk reassign: a controller can move all open tasks of a person on leave to another person.
- SSO sessions can be limited to 8 hours (Scale and Enterprise).
- Fixed: the May outage follow-ups, including the database failover runbook (see the postmortem).

## 4.2, 2026-03-10

- **New pricing page and plan limits** enforced in the product: active workflow counts and user
  counts are shown in settings and a banner appears at 90% of a limit.
- **Approval delegation** (manual): delegate your approvals to a colleague for a date range.
- Close calendar view with business-day offsets, in the Dublin and Austin time zones.
- Security: session cookies are now SameSite=Strict and tokens rotate every 12 hours.

## 4.1, 2025-12-02

- **Reconciliation matching** first release (exact and amount-only matching).
- Task templates for five standard closes (month-end, quarter-end, year-end, intercompany,
  payroll accrual).
- QuickBooks Online connector now supports multi-currency books.
- API: workflow runs can be started with `POST /v1/runs` and a client-supplied idempotency key.

## 4.0, 2025-09-09

- **Acme Close 4**: new web application built on the same workflow engine, with a new design
  system and the approval inbox as the home screen.
- The engine now stores every state change as an event, which makes the audit trail complete
  and makes workflow runs replayable.
- Dropped the legacy v1 REST API (turned off 2025-12-31).
- Dark mode.
