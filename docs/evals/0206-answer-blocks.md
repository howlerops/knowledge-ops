# 0206: answers can carry typed blocks

Question: given the block format and the rules for when to use one, does a real model choose the
right block (or none), write blocks that are valid and carry only figures its sources state, and
what does the server have to repair?

## Setup

- Model: glm-5.4 (Z.ai, thinking off) through the crate's own `OpenAiCompatChat`, the path of the
  0204 eval (placeholder key; the session proxy adds the credential). Harness:
  `crates/answer/tests/blocks_eval.rs` (`#[ignore]`d, counts every call including the router's and
  refuses past a cap). Inputs: `evals/0206-blocks/context.json` (one tenant: Ledgerline with
  quarterly and regional revenue, segment shares, headline commitments and a four-step vendor
  onboarding; three rivals with price, implementation days and user limit) and
  `questions.json` (15 questions: 9 that should get a block, 6 that should not). Raw results:
  `evals/0206-blocks/results.json`; `table.py` prints the table below.
- The raw composer reply is kept and run through `sanitize_blocks` again, so "model wrote" is what
  the model chose and "valid first try" is the first parse, before any repair. "Server returned" is
  `Answered.text`.
- Final run: every question twice (30 answers, 60 calls). Total model calls in this work, trials
  included: **116** of the 150 allowed (first run 30, a seven-question rerun after the
  magnitude fix 14, two three-answer trials of one question after prompt wording 12, final 60).

## Results

| Q | Shape | Expected | Model wrote | Valid first try | Server returned | Numbers right | Words |
|---|---|---|---|---|---|---|---|
| t1.0 | table | table | table | yes | table | yes | 25 |
| t1.1 | table | table | table | yes | table | yes | 21 |
| t2.0 | table | table | table | yes | table | yes | 49 |
| t2.1 | table | table | table | yes | table | yes | 23 |
| c1.0 | chart | chart | chart | yes | chart | NO 0.7 | 24 |
| c1.1 | chart | chart | chart | yes | chart | yes | 22 |
| c2.0 | chart | chart | chart | yes | chart | yes | 15 |
| c2.1 | chart | chart | chart | yes | chart | yes | 19 |
| c3.0 | chart | chart | pie | NO | none | yes | 22 |
| c3.1 | chart | chart | chart | yes | chart | yes | 12 |
| f1.0 | figures | figures | figures | yes | figures | yes | 17 |
| f1.1 | figures | figures | figures | yes | figures | yes | 28 |
| f2.0 | figures | figures | figures | yes | figures | yes | 21 |
| f2.1 | figures | figures | figures | yes | figures | yes | 20 |
| s1.0 | steps | steps | steps | yes | steps | yes | 15 |
| s1.1 | steps | steps | steps | yes | steps | yes | 17 |
| s2.0 | steps | steps | steps | yes | steps | yes | 15 |
| s2.1 | steps | steps | none | n/a | none | yes | 12 |
| n1.0 | single_fact | none | none | n/a | none | yes | 11 |
| n1.1 | single_fact | none | none | n/a | none | yes | 11 |
| n2.0 | single_fact | none | none | n/a | none | yes | 14 |
| n2.1 | single_fact | none | none | n/a | none | yes | 14 |
| n3.0 | list | none | none | n/a | unanswered | n/a | 14 |
| n3.1 | list | none | none | n/a | unanswered | n/a | 14 |
| n4.0 | small_comparison | none | none | n/a | none | yes | 16 |
| n4.1 | small_comparison | none | none | n/a | none | yes | 23 |
| n5.0 | view | none | none | n/a | none | yes | 28 |
| n5.1 | view | none | none | n/a | none | yes | 23 |
| n6.0 | unrecorded | none | none | n/a | unanswered | n/a | 14 |
| n6.1 | unrecorded | none | none | n/a | unanswered | n/a | 14 |

| | Count |
|---|---|
| Answers | 30; 26 answered, 4 unanswered by the engine (n3 "Who are our competitors?" and n6 "refund policy", twice each; the second is not recorded, the first is a retrieval matter of the 0204 kind; neither is a block question) |
| Should get a block (answered) | 18: right type written 16, wrong type 1 (c3.0 below), none written 1 (s2.1) |
| Should get none | 8: a block written 0 |
| Blocks written | 17: valid on the first try 16, kept as written 16, fallback 0, removed 1 |
| Blocks returned by the server | 16, every figure in them stated by the statements the row or series cites |
| Numbers right | 25 of 26 answered (the figures in the prose, plus the expected figures shown in prose or block) |
| Fallbacks used | 0. The model never went over a count or length limit, so the Markdown fallback was only exercised offline |
| Block right after the lead sentence | 16 of 16 (no block-first answer) |
| A list or table repeating the block | 2 of 16 (t2.0, c1.1): the model ignores "a block replaces the list it would repeat" |

### Where the model chose wrongly or the server stepped in

- **c3.0** (shares of a whole): the model wrote a valid pie body in a fence labelled `ko:pie`
  instead of `ko:chart`. The server removed it (unknown block type); the sentence above it
  already gave the three shares, so the answer reads fine without it. Not repaired in code on
  purpose: the fence label is part of the contract. The other three shares answers drew a pie.
  Before the wording "percentages of a total are a pie chart, even with three slices, never a table
  or a list" the same question gave a table, nothing and a chart (three answers); after it, three
  charts, then the final run gave one `ko:pie` and one chart.
- **s2.1** ("Walk me through vendor onboarding step by step"): the model wrote only the lead sentence
  and neither steps nor a block, so the answer says "four steps" and lists none. Nothing in code can
  tell; the same question's other answer drew the block.
- **c1.0**: the model added "The biggest step up was Q3 to Q4, $0.7M" to the prose: a difference it
  computed. Blocks cannot do this (figures are checked against the cited statements), prose can; this
  is the 0204-era behaviour and the eval's number check caught it.
- **First run, c1** (before the fix): the model wrote 4100000 for a statement that says $4.1M. The
  figure check refused it and the block was removed (the model had also written the quarters as a
  list, so the answer survived). The check now accepts the same figure in another magnitude
  ($4.1M is 4.1 and 4,100,000), still never arithmetic; the same question then gave valid charts
  both times.
- No answer had a block over a limit, a block without `cite`, a hostile string or a cite that is not
  a citation. Those are covered offline (`tests/blocks.rs`, `src/blocks.rs`).

## Two full answers

As returned by the server (ids assigned, `cite` renumbered with the text).

**Compare Northbeam, Quillstone and Ledgerly on close module price, implementation time and user limit.**

````text
Ledgerly is cheapest and fastest to implement but has the lowest user limit; Northbeam is the most expensive and slowest, with the highest user limit.

```ko:table
{"type":"table","v":1,"id":"b1","title":"Close module comparison","columns":[{"key":"name","label":"Vendor","kind":"text"},{"key":"price","label":"Price (25-user team)","kind":"money","unit":"USD/month"},{"key":"impl","label":"Implementation (multi-entity)","kind":"text"},{"key":"limit","label":"User limit","kind":"number"}],"rows":[{"cells":{"impl":"90 days","limit":250,"name":"Northbeam","price":2100},"cite":[1,2,3]},{"cells":{"impl":"45 days","limit":100,"name":"Quillstone","price":1600},"cite":[4,5,6]},{"cells":{"impl":"30 days","limit":50,"name":"Ledgerly","price":1200},"cite":[7,8,9]}]}
```
````

**Rank our 2025 revenue by region.**

````text
North America leads Ledgerline's 2025 revenue by region at $9.8M, followed by Europe at $6.1M. [1] [2]

```ko:chart
{"type":"chart","v":1,"id":"b1","title":"Ledgerline 2025 revenue by region","kind":"bar","x":{"label":"Region","values":["North America","Europe","UK","APAC","LATAM"]},"series":[{"name":"Revenue","unit":"USD","values":[9800000,6100000,2400000,1900000,900000],"cite":[1,2,3,4,5]}]}
```
````

Also as emitted:

**Give me our headline numbers: payment term, uptime commitment and support first response time.**

````text
The payment term is net 30, uptime commitment is 99.9% and first response target is 4 hours.

```ko:figures
{"type":"figures","v":1,"id":"b1","items":[{"label":"Payment term","value":"Net 30","cite":[1]},{"label":"Uptime commitment","value":"99.9","unit":"%","cite":[2]},{"label":"Support first response","value":"4 hours","cite":[3]}]}
```
````

**How do we onboard a new vendor?**

````text
Vendor onboarding takes four steps, ending with the first payment in the next weekly batch. [1] [2]

```ko:steps
{"type":"steps","v":1,"id":"b1","items":[{"title":"Collect the vendor's W-9 and bank details","cite":[3]},{"title":"Verify the bank account with a micro-deposit","cite":[1]},{"title":"Add the vendor to the payable module and set its payment term","detail":"Standard term is net 30 from the invoice date","cite":[4,5]},{"title":"First payment goes out in the next weekly batch","cite":[2]}]}
```
````

## Reading it

On this model and these questions, the rules for choosing work: every one of the 8 questions that
should get no block got none, and 16 of 18 that should get one wrote one of the right type (1 label
error, 1 forgotten block). Validity was the model's own: 16 of 17 blocks parsed and passed on the first
try; the 17th was the mislabelled fence. What the server adds is what the prompt cannot promise: the
fence is parsed, every figure is compared with the statements the row cites, ids are assigned by the
server, a third block or a block with blocks off becomes Markdown, and anything hostile is removed.
Prose repeating a block, prose arithmetic and a forgotten block are style and model matters that code
does not repair.

Limits of this eval: one model, one tenant, 15 questions, two runs of each; the 0204 voice eval has
not been rerun (the voice text itself is unchanged; the blocks rule is appended after it).
