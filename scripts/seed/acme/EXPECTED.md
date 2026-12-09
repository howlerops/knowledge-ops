# What the seed plants, and where to look for it

The seed plants these on purpose. Use this list to check the Conflicts, Questions, Vault and
Chat screens after a run. The machine-readable twin of the contradiction table is
`expected.json`; `seed.py --only report` matches the server's conflicts against it and prints
which of them were detected. A detector is a model, so a few may be missed on any run: the list
is what a careful reader can find, not a promise about what the server finds.

"File" means a document under `acme/docs/`; "save" means a line of `acme/saves.md`.

## 1. Contradictions (19)

Two sources that say different things about the same fact, with no change over time to explain it.

| # | Subject | Source A | Source B |
|---|---|---|---|
| C01 | Availability commitment | `product/sla-and-support.md` section 1: Growth and Scale **99.9%**, Enterprise 99.95% (and a save, "Schedule B of the order form") | `product/architecture.md`, Availability: "99.95% monthly availability for **all paid plans**" (and a save about the architecture review) |
| C02 | Renewal date of Brightwater Logistics | `gtm/customers.csv`: renewal_date **2027-03-31** (and a save) | `gtm/call-notes-brightwater-2026-09-24.md`: "the contract renews on **2027-01-15**" (and a save) |
| C03 | Price of Growth | `product/plans-and-pricing.md`: **$1,790** a month from 2026-03-01 | `gtm/battlecard-ledgerly.md` (updated 2026-09-30): "Acme Growth starts at **$1,490** a month" |
| C04 | Customer data after termination | `ops/security-and-retention-policy.md` section 4: deleted **60 days** after the contract ends | `gtm/sales-playbook.md`: "delete customer data within **30 days**" |
| C05 | Customer data after termination | `ops/security-and-retention-policy.md`: **60 days** | `ops/onboarding-guide.md`: "keep the customer's data for **90 days**" |
| C06 | Owner of the EU data region goal | `company/goals-2026.md` G2: **Ravi Menon** | `product/roadmap-q4-2026-q1-2027.md` item 4: **Tomasz Kowalski** (and a save) |
| C07 | EU data region availability date | `company/goals-2026.md` G2: **2026-10-31** | `product/roadmap-q4-2026-q1-2027.md`: **2027-02-15** (the roadmap says it slipped; the goals page was never updated, so it reads as a contradiction) |
| C08 | Length of the May 2026 outage | `ops/postmortem-2026-05-14-database-failover.md`: **38 minutes** | a save quoting support ticket data: **47 minutes** |
| C09 | Length of the May 2026 outage | the same postmortem: **38 minutes** | `ops/qbr-q3-2026.md`: "the **52-minute** outage in May" |
| C10 | Headcount on 2026-09-30 | `company/fact-sheet.md`: **118** | `ops/qbr-q3-2026.md`: **121** (and a save) |
| C11 | On-call rotation length | `ops/incident-process.md`: **two-week** rotation | `ops/oncall-rota-rules.md`: **one-week** shifts (and saves) |
| C12 | Hotel limit | `ops/expense-and-travel-policy.md`: **$220** a night | a save: "$250 a night in all major cities" |
| C13 | Manager approval without Finance | `ops/expense-and-travel-policy.md`: up to **$500** (before spending above it) | a save: new managers can approve up to **$1,000** |
| C14 | Size of the Series B | `company/fact-sheet.md`: **$38M** (and a save) | a save about the board pre-read: **$35M** |
| C15 | Enterprise P1 first response | `product/sla-and-support.md` section 3: **30 minutes** (also the onboarding guide) | `gtm/sales-playbook.md`: "**15-minute** first response, around the clock" (and a save) |
| C16 | Recovery point objective | `product/architecture.md`: **15 minutes** (RTO 4 hours) | `ops/security-and-retention-policy.md`: **1 hour** (RTO 8 hours) |
| C17 | Audit log retention | `ops/security-and-retention-policy.md`: **24 months** | `product/architecture.md` and `ops/onboarding-guide.md`: **13 months** |
| C18 | Release date of 4.3 | `product/release-notes.md`: **2026-06-10** | `product/roadmap-q4-2026-q1-2027.md`, "Release history": "4.3 shipped on **2026-06-24**" |
| C19 | Smallest finance team we sell to | `gtm/ideal-customer-profile.md`: **at least 6** people | `gtm/sales-playbook.md` stage 1: "**8 or more** people" |

Two of them are resolved by the seed when it detects them (so the closed list has content): C04
(60 days wins, a note from Lucia Ferreira) and C14 (the $38M wins). Everything else stays open.

## 2. Facts that changed over time (superseded, not contradictory)

Each has an explicit date in the text, so the older statement is history, not an error.

| # | Fact | Before | After | Where |
|---|---|---|---|---|
| S01 | List price of Growth (also Starter, Scale, Enterprise) | $1,490 (Starter $490, Scale $3,900, Enterprise from $6,500) | $1,790 (Starter $590, Scale $4,500, Enterprise from $7,500) from 2026-03-01 | `plans-and-pricing.md`; saves in "pricing and plans" |
| S02 | Month-to-month billing premium | 10% | 12% from 2026-03-01 | `plans-and-pricing.md`; a save |
| S03 | Free trial length | 14 days | 21 days from 2026-09-01 (the last 14-day trial ended 2026-08-31) | `plans-and-pricing.md`; a save |
| S04 | Standard support hours | 09:00 to 17:00 US Central | 08:00 to 18:00 from 2026-07-01 | `sla-and-support.md`; a save |
| S05 | SDR target | 40 qualified meetings a month | 35 from 2026-04-30 | `sales-playbook.md`; a save |
| S06 | Interview stages after the screen | four (until 2026-04-30) | three from 2026-05-01 | `hiring-process.md` (revised 2026-01-19); a save |
| S07 | Director of Support | Priscilla Dunn | Marcus Bell from April 2026 | `org-chart.md`; a save |
| S08 | Head of Customer Success | Sam Adeyemi, Director | VP Customer Success from January 2026 | `fact-sheet.md`; a save |
| S09 | Dublin office address | Grand Canal Dock | Harcourt Street from 2026-06-01 | a save |
| S10 | Accrual Autopilot beta size | 8 customers (May 2026) | 14 customers with release 4.4 (2026-08-18) | `goals-2026.md`, `release-notes.md`, saves (the roadmap still says eight) |
| S11 | Year-end ARR goal | $20.0M (goals, January) | $18.5M (reforecast, 2026-10-22) | `goals-2026.md` (a note in G1), `qbr-q3-2026.md`, saves |
| S12 | Northfield answer date | 2026-12-04 | 2026-12-18 | `call-notes-northfield-2026-11-10.md` (addendum), saves |
| S13 | Headcount | 118 (2026-09-30) | 124 including six starters (2026-11-02), goal 135 | `fact-sheet.md`, `org-chart.md`, saves |
| S14 | NetSuite connector | v1 (polling) | v2 beta from 2026-10-20; v1 stops 2026-12-31 | `roadmap...md`, `release-notes.md`, saves |

## 3. Open questions nobody has answered (14)

`questions.json`. The server records each as an open question on the Questions screen; the ones
asked more than once rank higher (asks shown on the card).

1. Who is Acme's data protection officer for the EU data region? (asked 3 times)
2. What is the 2027 quota for the EMEA sales team? (2)
3. Which customers have signed the EU data processing addendum? (2)
4. How many paid time off days do contractors get?
5. What is the commission rate for account executives on multi-year renewals?
6. When is the SOC 2 Type II audit window for 2027 and who is the auditor contact?
7. What was the total cost of the Series B legal fees?
8. Does Acme offer a startup discount and who approves it? (2)
9. Which cloud region will the disaster recovery replica of the EU data region use?
10. What is the process for approving a custom SLA for an Enterprise customer?
11. How many of Kestrel Medical Supplies' 72 seats were active in October?
12. Who approves an exception to the expense policy above $5,000 when the CFO is on leave?
13. What is the planned price of the mobile approvals app?
14. Which three customers are in the EU data region private beta?

A model that answers one of these from loosely related text counts as a miss for that question
(the seed prints "ANSWERED" for it). Question 11 is the nearest to an answer: the Halvorsen call
notes give active seats for Halvorsen, not Kestrel.

## 4. Private to their author

Everything is owned by the one person the token belongs to, so "private" can only be checked
by signing in as somebody else (a person created by SCIM can sign in through OpenID Connect).

- Three personal files in the Vault (placement personal, not read into company knowledge):
  `private/1on1-notes-maya-okafor.md`, `private/board-prep-private-draft.md`,
  `private/personal-development-notes.md`. Questions such as "what did Maya ask for in her 1:1"
  must be unanswerable for anybody else.
- Six saves marked confidential (compensation band, a raise, a performance plan, a secondary sale
  question, severance, a bonus target), in the thread "Acme seed: private notes".
- Four personal memories (Memory screen) from `memories.json`.

## 5. Chat threads with follow-up questions

Seven threads (26 questions) from `threads.json`; every question has an answer in the data. The
follow-ups lean on the earlier turns ("Who is the CSM on that account?", "And what did it cost
before?").

| Thread | Look for |
|---|---|
| preparing the Northfield renewal | renewal 2026-12-31, $356,000; offers $373,800 and flat; audit log request; CSM Fatima Rahman |
| pricing questions from a prospect | $1,790; old $1,490; loyalty cap 10%; discount authority; a correction is filed on the old price |
| SLA answers for a security questionnaire | **C01 and C15 show here**: the answer should name both 99.9% and 99.95% |
| what happened in the May outage | replication slot, 38 minutes (C08, C09), follow-ups, Northfield |
| my first week at Acme | onboarding steps, **C11** (rota length), **C12** (hotel limit), Lucia Ferreira |
| competing with Ledgerly | win rate 27%, weaknesses, **C03** (the stale $1,490) |
| EU data region status | **C06 and C07**: Ravi against Tomasz, 2026-10-31 against 2027-02-15 |

Some answers carry thumbs up or down with a comment, and two threads are shared with other
people (participant and viewer).

## 6. Other screens

- **Vault**: 33 files: 16 company, 14 in teams (Sales 5, Customer Success 5, Engineering 3,
  Finance 1), 3 personal.
- **Interviews**: three (how the finance team closes the books; how we run renewals; lessons from
  the May outage), each with 2 or 3 replies, completed.
- **Ontology and branches**: an ontology proposal from a goals interview, merged; a second
  proposal about support and incidents, left open on its branch for review.
- **Ledger and audit**: every write above is in them.
- **Not seedable through the API**: see `docs/SEED.md`.
