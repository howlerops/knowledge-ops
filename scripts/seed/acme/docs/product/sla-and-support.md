# Service level agreement and support tiers

Version 3.2, effective 2026-03-01. Owner: Marcus Bell (Director of Support) with Lucia Ferreira.
This is the text customers get as Schedule B of the order form. A different number in a sales
deck is wrong; tell Marcus.

## 1. Availability

Availability is the share of minutes in a calendar month in which the Acme Close web application
and public API respond to a health probe from at least two of our three probe locations.
Scheduled maintenance (announced 5 business days ahead, at most 4 hours a month, outside 06:00
to 20:00 US Central on business days) does not count against availability.

| Plan | Monthly availability commitment |
|---|---|
| Starter | no commitment (best effort; the same target is measured) |
| Growth | **99.9%** |
| Scale | **99.9%** |
| Enterprise | **99.95%** |

99.9% allows 43 minutes of downtime in a 30-day month. 99.95% allows 21 minutes.

## 2. Service credits

If availability in a month is lower than the commitment, the customer may request a credit
within 30 days on their next invoice:

| Availability in the month | Credit (share of that month's fee) |
|---|---|
| below the commitment, 99.0% or higher | 10% |
| below 99.0%, 95.0% or higher | 25% |
| below 95.0% | 50% |

Credits are the sole remedy for downtime. They are capped at 50% of the month's fee.

## 3. Support tiers and first response targets

Severities: P1 means production is down or a close deadline is at risk with no workaround;
P2 means a major function is degraded; P3 means a question or minor issue.

| | Standard (Starter, Growth) | Premium (Scale) | Enterprise |
|---|---|---|---|
| Hours | 08:00 to 18:00 US Central, business days | 24 hours a day, 5 days a week | 24 hours a day, 7 days a week |
| Channels | E-mail and in-app chat | plus phone | plus a shared Slack channel |
| P1 first response | 4 business hours | 1 hour | **30 minutes** |
| P2 first response | 1 business day | 4 hours | 2 hours |
| P3 first response | 2 business days | 1 business day | 1 business day |
| Named contact | none | pooled CSM | named CSM and a technical account manager |

Dublin covers 08:00 to 18:00 Irish time for EMEA customers on every tier that has business-hours
support. Support hours for Standard moved from 09:00 to 17:00 to 08:00 to 18:00 US Central on
2026-07-01.

## 4. Maintenance and incident communication

A status page (status.acme.example) is updated within 15 minutes of a confirmed P1. Enterprise
customers also get a message in their shared channel. A written postmortem follows every P1
and every incident that cost a customer a credit, within 5 business days.

## 5. Exclusions

Third-party ledger outages (for example NetSuite being unavailable), customer-caused issues,
beta features and force majeure are excluded from availability and credits.

## 6. Reporting

Availability for the previous month is published on the status page on the 3rd business day.
The measured figures for 2026: January 99.98%, February 99.97%, March 99.99%, April 99.98%,
May 99.91% (the failover outage), June 99.98%, July 99.99%, August 99.95%, September 99.97%.
