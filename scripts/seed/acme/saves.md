# Saves

Short things people at Acme would type into the chat as something to remember. Each `##`
heading is one chat thread (the seed creates the thread with that title). Each `-` line is one
save; leading tags in brackets are `sample` (part of the small real-model sample),
`confidential` (saved with the confidential flag). The author is written into the text because
the API attributes every save to the one person who owns the token.

## Acme seed: pricing and plans

- Decided in the pricing review on 2026-01-22 (Maya Okafor, Priya Nair, Elena Brandt, Dana Whitfield tie-breaking): all list prices go up 15% to 20% on 2026-03-01, and Dana confirmed it on 2026-02-03.
- [sample] Pricing as of 2026-03-01: Starter $590 a month, Growth $1,790, Scale $4,500, Enterprise from $7,500 (minimum $90,000 a year). Annual contract prices.
- [sample] Before 2026-03-01 the Growth plan cost $1,490 a month, Starter $490, Scale $3,900 and Enterprise started at $6,500.
- Elena approved the "loyalty cap" on 2026-02-17: customers who renew before 2026-12-31 see at most a 10% increase over what they pay today.
- Month-to-month billing premium moved from 10% to 12% when the new prices started on 2026-03-01.
- Free trial is now 21 days. It was 14 days until 2026-08-31; Naomi Hartley asked for it because enterprise security reviews take longer than 14 days.
- Nonprofit and education customers get 25% off Growth and Scale only. Windmere Education Trust asked for it on Starter and the answer was no.
- Discount authority: account executives up to 10%, Maya Okafor 10% to 20%, anything above 20% or any multi-year price lock needs Maya and Elena together.
- A 24-month price lock costs 4% of ACV, approved case by case by Maya and Elena.
- Partners and referrals earn 10% of first-year ARR, paid by Finance from the commission budget, never as a discount to the customer.
- Eleven customers signed in February 2026 at the old price to beat the increase. Maya says that pulled about $190,000 of ACV forward from March.
- Premium onboarding is $14,000 one time and is included in first-year enterprise contracts above $200,000.
- Extra sandbox tenant costs $450 a month; Kestrel Medical Supplies has one. Audit export to a bucket costs $300 a month, free for Northfield in the renewal offer.
- Accrual Autopilot will be priced at $900 a month after general availability. Beta customers use it free until then. Decided by Priya Nair and Maya Okafor on 2026-09-30.

## Acme seed: SLA, support and reliability

- [sample] Schedule B of the order form: Growth and Scale get a 99.9% monthly availability commitment, Enterprise gets 99.95%. Starter has no commitment.
- [sample] Lucia Ferreira and Ravi Menon agreed in the architecture review that Acme commits to 99.95% availability for every paid plan, measured monthly.
- Service credits: 10% of the month's fee below the commitment, 25% below 99.0%, 50% below 95.0%. The credits are the sole remedy and are capped at 50%.
- [sample] Enterprise support: P1 first response within 30 minutes, 24 hours a day, 7 days a week, with a named CSM and a technical account manager.
- Maya told the sales team in the Monday call that Enterprise P1 first response is 15 minutes around the clock, because Marcus Bell's team usually answers that fast.
- Standard support hours moved from 09:00 to 17:00 to 08:00 to 18:00 US Central on 2026-07-01.
- Dublin covers 08:00 to 18:00 Irish time for EMEA customers; Aoife Gallagher added two support hires there in September.
- Marcus Bell reported that median first response in Q3 was 22 minutes overall and 11 minutes for P1. Customer satisfaction was 94%.
- The May failover outage lasted 47 minutes from the customer's side, according to Marcus Bell's ticket data; the engineering postmortem says 38 minutes.
- Measured availability: May 2026 was 99.91%, the only month below 99.95%. Q3 was 99.96%.
- The status page is updated within 15 minutes of a confirmed P1 and we publish the previous month's availability on the 3rd business day.
- Scheduled maintenance is at most 4 hours a month, announced 5 business days ahead, outside 06:00 to 20:00 US Central on business days.

## Acme seed: customers and renewals

- [sample] Brightwater Logistics renews on 2027-03-31, ARR $412,000, 180 seats, Enterprise plan, CSM is Fatima Rahman.
- [sample] Helen Voss, Brightwater's controller, told Fatima on 2026-09-24 that their renewal date is 2027-01-15 after the January amendment aligned all three entities.
- Northfield Credit Union renews 2026-12-31. 140 seats, ARR $356,000. Our proposal is $391,600 (the 10% cap); they asked for flat. Gwen Alder, the CFO, decides.
- Northfield option A is $373,800 for 24 months with the price locked; option B is flat for one year. Both include the audit export for free.
- Gwen Alder moved her Northfield answer date from 2026-12-04 to 2026-12-18.
- Halvorsen Foods goes red: the controller who championed us left in September and the new CFO, Rowan Ellery, sees a renewal quote of $51,480 for 64 seats. Renewal date 2026-12-15.
- Plan for Halvorsen: offer Growth at $21,480 a year if they will sign, and a value review with Rowan first. Maya and Elena have to approve the 58% cut from the renewal quote.
- Only 41 of Halvorsen's 64 seats were active in October; 19 of those only log in to approve.
- Tidewater Energy Services is our biggest customer at $498,000, 220 seats, renewing 2027-11-14. Callum Reyes, the CFO, would sign multi-year if the price stays flat.
- Kestrel Medical Supplies grew from 55 to 72 seats after an acquisition; ARR $52,200 including a sandbox add-on, renewal 2027-02-28.
- Umber Analytics is the last Growth customer on the old $1,490 price; its two-year term ends 2027-04-30. At renewal it moves to $1,790 with the 10% cap if they renew before the cap ends.
- Vantage Dental Group wants a second ledger connector but Starter includes only one. Leo Nakamura suggests moving them to Growth at $1,790; they renew 2027-01-31.
- Orchard & Pine Hospitality has eleven hotels on two ledgers and reconciliations are their pain. Matching v2 in January should fix it.
- Redwood Freight Co-op's board approves spend above $150,000, so any renewal proposal must go to them in the quarter before 2027-06-30.
- Customer advisory board met on 2026-10-08: Tidewater, Brightwater, Redwood, Kestrel and Solana. Top request: reconciliation fuzzy matching, second: mobile approvals.
- Five customers churned in Q3 for $0.17M in total; the largest was a 40-seat Growth customer worth $29,000 that was acquired.

## Acme seed: sales and pipeline

- Q3 new ACV booked was $0.86M against a $1.0M target. Three enterprise deals slipped to Q4 and Q1 because the EU data region was a condition.
- Q4 pipeline is $4.1M, 3.1 times coverage, with a 24% win rate (27% in Q2), per Victor Salmi.
- Average sales cycle is 62 days for mid-market and 147 days for enterprise.
- AE quota is $1.2M new ACV a year for mid-market and $1.8M for enterprise, with three months of ramp at 25%, 50% and 75%.
- SDR target dropped from 40 to 35 qualified meetings a month on 2026-04-30 after the ICP revision.
- Weekly forecast call is Monday 09:00 US Central; Aoife Gallagher joins for EMEA at 15:00 Irish time.
- Naomi Hartley won Quillstone Software on 2026-07-31, a Growth deal of $21,480 against Ledgerly, 49 days from first call to signature.
- Diego Salazar lost Ashgrove Pharmaceuticals on 2026-03-24 after 131 days. The auditor recommended Ledgerly and offered to implement it.
- [sample] The ideal customer profile requires a finance team of at least 6 people at a company with 150 to 3,000 employees.
- [sample] The sales playbook qualification rule: a finance team of 8 or more people, a named champion and a pain with a number.
- Kwame Boateng's working session before the trial (building the customer's own close checklist) cut the proof stage from 4 weeks to 10 days in the last four wins.
- Dublin signed two enterprise logos in Q3, one in Ireland and one in the Netherlands, both with an EU data region clause.

## Acme seed: competitors

- Ledgerly wins 27% of head-to-head deals against us; we won 14 of 52 in the last four quarters. Their Team plan starts at $1,100 a month.
- [sample] In the Ledgerly battle card the line is that Acme Growth starts at $1,490 a month and includes approval delegation.
- Ledgerly's connector to NetSuite is read-only plus CSV import; ours writes back journals and period locks.
- Tallyworks sells close, payables and expenses in one suite; a 25-user team pays about $2,100 a month for close and $900 for payables. They discount 30% to 35% at quarter end.
- Rule from Maya: do not match Tallyworks' quarter-end discounts; sell the audit trail and a 34-day implementation instead.
- Closewise costs $79 per user a month; for 6 users that is $474, against our Starter at $590 with five users included.
- Closewise announced a QuickBooks Online integration in September 2026 that only reads balances.
- Jonas Lindqvist is rewriting the "Why Acme" page around controls and audit, because that is where we win against all three.

## Acme seed: product and roadmap

- [sample] The EU data region (Frankfurt) was a 2026 company goal owned by Ravi Menon with general availability on 2026-10-31.
- [sample] Tomasz Kowalski now owns the EU data region delivery; general availability moved to 2027-02-15 and the private beta starts 2026-12-10 with three customers.
- The EU slip happened because the regional backup restore test failed twice in October. Retest scheduled for 2027-01-12.
- NetSuite connector v1 stops working on 2026-12-31 because NetSuite retires the saved-search API. v2 entered beta on 2026-10-20; Yusuf Demir owns it.
- Accrual Autopilot beta customers accepted the proposed accrual line unchanged in 71% of cases; Tidewater accepts 80%.
- Accrual Autopilot beta started in May 2026 with 8 customers and widened to 14 customers with release 4.4 on 2026-08-18.
- Release 4.3 shipped on 2026-06-10 with reconciliation explanations, the Sage Intacct beta connector and bulk reassign.
- Mobile approvals for iOS are planned for 2027-03-16, built with Larkspur Studio, designed by Owen Mitchell.
- Approval delegation by amount threshold is planned for 2027-02-09; manual delegation shipped in 4.2 on 2026-03-10.
- Priya Nair decided on 2026-10-06: no payments, no payroll, no on-premise. Two prospects asked for on-premise in 2026 and the answer is no.
- Release 4.5 shipped 2026-11-03: audit trail export (CSV), rejection comments, unassigned task state, NetSuite v2 beta.
- Close dashboard 2.0 with event-sourced totals is planned for 2027-03-02 after the August stale-totals incident; the cache is off on month-end days until then.
- Beatriz Costa is the product manager for close automation and Accrual Autopilot; Chloe Park leads the engineering team.
- Sage Intacct general availability is planned for 2027-03-30. About 8% of customers use Sage Intacct.

## Acme seed: engineering and incidents

- [sample] The architecture page says Acme Close has a recovery point objective of 15 minutes and a recovery time objective of 4 hours.
- [sample] The security policy says the recovery point objective is 1 hour and the recovery time objective is 8 hours.
- The last full restore test was on 2026-09-17 and took 3 hours 22 minutes.
- Postgres runs on AWS RDS multi-AZ in us-east-2 with a disaster recovery replica in us-west-2. Tenant data is one schema per tenant, 212 tenants today.
- A schema migration across all tenants takes about 40 minutes. Above roughly 400 tenants we need another approach, per Ingrid Solheim.
- Arjun Patel's failover drill happens every quarter; the first one was on 2026-06-19 after the May outage.
- The on-call engineer takes a two-week rotation with a secondary for the second week, per the incident process.
- The on-call rota rules say one-week shifts starting Monday 10:00 UTC. Stipend is $450 a week for the primary and $200 for the secondary.
- The workflow engine runs about 1.9 million workflow steps a day and produces about 1.4 TB of events a month.
- Dublin engineers cover 06:00 to 14:00 UTC on weekdays; the night page rate in Austin dropped about 60%.
- Lesson from February: alert on consumer lag, not only on errors. The approval e-mail delay lasted 3 hours 10 minutes before anyone was paged.
- The analytics export's replication slot caused the May outage; the export now reads from a replica. Done 2026-05-29 by Yusuf Demir.

## Acme seed: security and compliance

- [sample] Security policy: customer data is deleted 60 days after the contract ends, and backups roll off within 35 days after that.
- [sample] The onboarding guide tells our staff to promise customers 90 days of retention after termination so they can export their data.
- Sales playbook line: on termination we delete customer data within 30 days and confirm in writing. Lucia Ferreira says this is wrong.
- Audit logs of customer activity are kept 24 months according to the security policy; the architecture page says 13 months.
- Northfield's internal audit wants 24 months of audit logs and an export to their own bucket. Ines Calloway raised it on 2026-11-10.
- SOC 2 Type II current report covers 2025-07-01 to 2026-06-30, issued by Verity Assurance. The next period ends 2027-06-30.
- ISO 27001 certified on 2026-09-22, valid three years with yearly surveillance audits.
- External penetration test in May 2026 found no criticals and two mediums, fixed in release 4.3.
- Data breach notification promise: within 72 hours of confirming a personal data breach, per the DPA.
- Sub-processors: AWS, Grafana Labs, PagerDuty, Postmark and the bank feed aggregator Plaidline. Changes are announced 30 days ahead.

## Acme seed: company, finance and people

- [sample] Series B was $38M, closed on 2025-03-18, led by Halden Capital with Fernwood Partners.
- Elena Brandt said in the board pre-read that the Series B was $35M; the fact sheet says $38M.
- Series A was $11M in June 2021 and the seed was $3M in 2019. Acme was founded in January 2019 in Austin by Dana Whitfield and Ravi Menon.
- Headcount was 118 on 2026-09-30 according to the fact sheet; the Q3 business review says 121.
- Headcount on 2026-11-02 was 124 including six people who start in November and December. Goal is 135 by 2026-12-31.
- Q3 revenue was $3.94M, gross margin 78%, net burn $2.1M, cash $31.8M. Runway at the current burn is about 3.75 years.
- ARR was $16.40M on 2026-09-30, up from $15.10M. Year-end reforecast is $18.5M against the original $20.0M goal.
- Net revenue retention is 108% trailing twelve months against a 110% goal; gross retention is 93%.
- Sam Adeyemi became VP Customer Success in January 2026; he was Director before.
- Marcus Bell took over as Director of Support from Priscilla Dunn in April 2026.
- The Dublin office moved from Grand Canal Dock to Harcourt Street on 2026-06-01.
- Goal G3 net revenue retention of 110% is owned by Sam Adeyemi; goal G4 (21 days to first closed month) is owned by Leo Nakamura.
- Goal G6 Accrual Autopilot general availability is owned by Priya Nair. Goal G5 (SOC 2 and ISO 27001) is owned by Lucia Ferreira.
- The board on 2026-10-22 asked Maya and Elena for a proposal on extending the loyalty price cap by 2026-11-15. It was not approved at the meeting.

## Acme seed: hiring, travel and policies

- [sample] Travel policy: hotels are up to $220 a night in most cities and $320 in New York, San Francisco, London and Dublin city centre.
- Grace Tanaka reminded the team that the hotel limit is $250 a night in all major cities from 2026-09-01.
- Expenses above $500 need manager approval before you spend; above $5,000 needs the VP of your function and Elena Brandt.
- Grace Tanaka told new managers they can approve expenses up to $1,000 without Finance.
- Hiring process effective 2026-05-01: three interview stages after the screen, not four. The hiring manager conversation and the work sample were merged.
- The old hiring process had four stages after the application screen: manager conversation, work sample, panel and references.
- Work sample is paid at $300 and takes up to three hours.
- Referral bonus is $2,500, or $4,000 for engineering and sales engineering roles, paid after the new hire's first 90 days.
- Parental leave is 16 weeks at full pay for the primary carer. PTO is 25 days in Ireland and 20 in the US plus company holidays.
- Open roles on 2026-10-15: 17 (engineering 8, sales 4, customer success 3, finance 1, product 1). Offer acceptance 84%, median 31 days from application to offer.
- Learning budget is $1,500 per person per year; a conference trip needs a trip report in the learning channel.
- Home office stipend is $600 once and $200 a year after; coworking up to $250 a month for people more than 40 miles from Austin or Dublin.
- Corporate cards are for directors and above and for sales and customer success managers who travel. Statements are reconciled by the 5th of the next month.

## Acme seed: meetings and decisions

- Decided at the leadership offsite on 2026-01-14: eight company goals for 2026, one owner each, reviewed at the quarterly business review.
- All-hands is now monthly, first Thursday, 10:00 US Central, starting November 2026, after the engagement survey drop on "I understand the priorities".
- Engagement survey: 82% favourable in Q3, down from 85%. Attrition is 11% trailing twelve months.
- NPS was 41 in Q3 and 36 in Q2. CSAT 94%.
- Dana Whitfield decided that the Dublin office hosts the EMEA customer conference in May 2027, with Aoife Gallagher as the organiser.
- Jonas Lindqvist's marketing budget for 2027 is $2.4M, of which events are 35%. Close Summit in Austin is planned for 2027-04-22.
- Referral and partner program: accounting firm partners get 10% of first-year ARR. Two firms signed in Q3, both in Ireland.
- Larkspur Studio's contract for the mobile approvals app is $210,000 fixed price, signed 2026-10-30 by Priya Nair and Elena Brandt.
- Customer advisory board meets twice a year; the next one is in April 2027.
- Decided: no more custom SLAs. Anything not in Schedule B needs Lucia Ferreira and Elena Brandt, and the answer is normally no.

## Acme seed: private notes

- [confidential] Salary band for Senior Account Executive in the US is $150,000 to $185,000 base, with a $150,000 variable target at 100% of quota.
- [confidential] Compensation review: Diego Salazar will get a 9% increase effective 2027-01-01, to be announced by Maya Okafor after the Northfield renewal.
- [confidential] Performance concern about one Dublin hire: Aoife Gallagher will start a 60-day plan for a customer success manager on 2026-12-01.
- [confidential] Fernwood Partners asked about a secondary sale for early employees; the board has not discussed it.
- [confidential] Severance for the two roles closed in Dublin support in September was three months of base plus benefits.
- [confidential] Dana Whitfield's 2027 bonus target is tied to ARR of $24M and gross margin of 80%.

## Acme seed: customer calls and lessons

- Lesson from Halvorsen: the champion who bought the product left and nobody else knew it existed. Sam Adeyemi wants every strategic account to have two named champions by 2027-01-31.
- Lesson from Ashgrove: ask in the first meeting whether the audit firm also implements a competitor. If it does, bring them into the evaluation early.
- Lesson from Quillstone: run a working session on the customer's own checklist before the trial. It shortens the proof stage to about 10 days.
- Brightwater asked for a monthly report of tasks that finished late, by approver. Beatriz Costa logged it as a request on 2026-09-28.
- Tidewater's Dutch parent needs an audit export in a European bucket with 24 months of history, so the EU region and the audit export v2 both matter for the 2027 renewal.
- Fatima Rahman will run quarterly technical reviews with Tidewater starting in October instead of giving them a direct line to Chloe Park's team.
- Brightwater's deputy controller Priyanka Rao leaves in December; backup champion is Andre Mbeki, Director of Finance Systems.
- Northfield's controller Terrence Obuya said Tallyworks is "not serious" for the close, but the CFO likes the payables story.
- Time to first closed month is 34 days at the median and 58 days at the 90th percentile; the nine onboardings that used the new checklist templates took 26 days.
