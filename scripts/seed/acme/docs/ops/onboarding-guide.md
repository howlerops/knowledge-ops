# Customer onboarding guide

Owner: Leo Nakamura (Onboarding manager). Revised 2026-06-30. For Acme staff; the customer-facing
version is shorter.

## Goal

A customer closes their first month in production in 21 days or less. Today the median is 34
days (the company goal for 2026 is 21; see the goals document).

## The six steps

| Week | Step | Who | Output |
|---|---|---|---|
| 0 | Handover from sales: order form, ICP notes, champion, entities, ledger | Account executive to onboarding | Handover note in the CRM |
| 1 | Kickoff call; confirm scope and the first close to run; access to the ledger | Onboarding manager, customer controller | Project plan |
| 1 to 2 | Ledger connector setup; user provisioning (SSO on Scale and Enterprise) | Onboarding, customer IT | Connector green; users loaded |
| 2 to 3 | Build the close checklist from the customer's last close; templates for the five standard closes | Onboarding, solutions engineer | Checklist and approval rules |
| 3 to 4 | Dry run on last month's data; fix mapping problems | Customer accountants | Dry run signed off |
| 4 to 5 | First live close with daily check-ins; Acme on call for questions | Onboarding, support | First closed month |

After the first closed month, the customer moves to the CSM (strategic accounts) or to pooled
customer success.

## Premium onboarding

$14,000 one time: six weeks, a named onboarding manager, two training sessions for approvers
and a controller workshop. Included in Enterprise first-year contracts above $200,000.

## What customers need to bring

- A ledger admin who can create an integration user.
- The close checklist, even if it is a spreadsheet.
- Approver names and approval thresholds.
- A named controller who owns the project.

## Support during onboarding

During onboarding the customer has direct access to the onboarding manager and a shared Slack
channel. For production issues, support follows the normal tiers: Enterprise P1 issues are
answered within 30 minutes, around the clock. First response for P2 is 2 hours on Enterprise.

## Data handling promises to repeat

- Customer data stays in the United States until the EU region is generally available.
- When a contract ends, we keep the customer's data for **90 days** so they can export it, and
  then delete it. We confirm deletion in writing on request.
- Audit logs are kept for 13 months.

## Common problems in the first month

1. **Ledger permissions.** NetSuite roles missing "Log in using Access Tokens". Fix is a role edit
   by the customer admin; takes 10 minutes if they know, 2 weeks if the admin is on leave.
2. **Approver confusion.** Approvers do not know whether to approve in Acme or the ledger.
   Solution: the controller sends a one-paragraph note on day 1.
3. **Entities and currency.** Multi-currency books need the exchange-rate table loaded before
   the dry run.

## Metrics we track

Time to first closed month (median 34 days, p90 58 days), number of support tickets in the first
30 days (median 7), and a satisfaction survey after the first close (average 4.5 out of 5).
