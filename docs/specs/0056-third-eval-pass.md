# 0056: What the runs after 0055 showed

Wave 24. Depends on 0055. Evidence: `evals/results/20261203T07*.json` and `T08*.json`
(gpt-5.4-mini: 160, 162, 162 of 163; gpt-6.2-astra run 1: 161 of 165). Decision record:
`docs/adr/0012-search-before-asking-to-clarify.md`.

As in 0055: **reproduce against a real model first, capture the requests, then change
code.** Use gpt-5.4-mini through `KO_PROVIDER=openai` (the proxy supplies the key; never
look for or print key values). Keep captures in the scratchpad, not the repo. Do not write
to `evals/results/`.

## Fault 1: clarifying a question the records can answer

`ambiguous_follow_ups` f5 "standard pallet warranty" got "Which pallet product or line do
you mean?" in 2 of 3 runs. Implement ADR 0012 in `crates/answer`: a `clarify` plan runs the
seed search first and clarifies only on a miss. Update the "Order" note in
`crates/answer/AGENTS.md`. Scripted tests: a clarify plan with matching evidence is
answered; a clarify plan with nothing found still clarifies; nothing the reader's view
hides counts as found. Check every scenario in `evals/scenarios/` that expects a clarify
and keep it passing.

## Fault 2: a definition answered from the model's own knowledge

`refusal_and_honesty` r2 ("What does net 30 mean?") was answered "payment is due 30 days
after the invoice date" in 2 of 3 runs, citing claims that only say who has net 30. The
product's rule is that an answer says only what cited statements support. Required: the
answer either says the records do not define the term (it may add who is recorded as having
it, cited), or is `Unanswered`. Start with the compose prompt; verify on at least five real
calls of that question in a crowded tenant. If the prompt alone does not hold five of five,
say so in the report rather than adding a keyword filter.

## Fault 3: `long_interview` entity count

Run 1 of the small model: "5 of 10 entities found", with Meridian, Pinecrest, Solstice,
Quartz and Ironbridge (the customers) all missing. Find out from a real run whether the
customers were not extracted, or were extracted under a type whose name contains one of
`exclude_type_any_words` ("contract", "terms", ...), which the 0055 worker saw once
(`CustomerContract`). Fix whichever it is: an ingest fault in the product, or a check that
depends on a type name the model is free to choose. gpt-6.2-astra failed the same check
because "Antwerp site canteen" was counted as a duplicate of "Antwerp depot"; a different
thing at the same place is not a duplicate, so the check should compare like with like.

## Fault 4: interview requests that time out on the large model

gpt-6.2-astra run 1: `crowded_tenant` step 4 and `many_entities_precision` step 2, both
interview steps, exceeded the harness's 300 second request timeout. Find out what one such
request spends its time on (one scenario, one real run on `gpt-6.2-astra`, captured). If the
request waits for work that could be queued or run concurrently, report the design and the
measured times; change code only inside your lane. Do not simply raise the timeout.

## Files you own

`crates/answer/**`, `crates/interview/src/ingest.rs`, `crates/interview/tests/ingest_*.rs`,
`evals/scenarios/**`, `evals/run.py`, `evals/README.md`.

## Acceptance

- New scripted tests for Fault 1 fail before and pass after.
- Workspace fmt, clippy and tests pass; `python3 evals/run.py --self-test` passes.
- Report: for each fault, the captured evidence, the cause, what changed, and before and
  after counts from real runs; anything not fixed or not attributable, said plainly.
