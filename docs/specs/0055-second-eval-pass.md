# 0055: What the first runs after 0054 showed

Wave 23. Depends on 0054. Evidence: `evals/results/20261203T05*.json` (gpt-5.4-mini, runs of
all twelve scenarios in one tenant: 116/164 and 150/163).

This item is different from the others: **the worker reproduces against a real model
first, captures the requests, and only then changes code.** Twice now a fix written from
reasoning alone has not held against a real model.

## Fault 1: the other side of a disagreement is lost at ingest (new, probably from 0054)

In run 1 the second and third values of several disagreements were never stored:
"no claim with all of Fabrikam, net 30" while net 60 exists; Initech has net 30 but not 45
or 60; Crestline net 60 missing; a Contoso rebate claim missing. Then no conflict opens and
the answer states one side as fact. Suspect: 0054 part B.2. Later sources are now shown the
entity's existing claims with the rule "when a speaker corrects their own earlier statement
record only the corrected fact" and an optional `supersedes`. A *different* person's
contradicting statement may be treated as a correction (dropped, or superseding the first),
or the model may skip a statement it sees as "already known but different".

Required behaviour: a statement by a different person or document than the existing claim's
is **never** a correction; it is recorded as its own claim, and `supersedes` is honoured by
the pipeline only when the new source has the same author as every source of the old claim
(enforce in code, not only in the prompt). A same-author correction still supersedes.
Showing existing claims must not reduce what is extracted: say so in the prompt and verify
on the captured requests.

## Fault 2: a named subject in a crowded tenant is still unanswered with a real model

`many_entities_precision` m1, m2, m5 and `preference_adherence` p1, p2 end
`model_said_not_answerable`; one answer says "Maple Leaf Farms is not mentioned in the
recorded statements" while citing thirty statements about other customers. 0054's scripted
test passes, so the seeds the test assumes are not the seeds a real router produces. Find
out, from captured requests and the API, which step fails: the router's search terms, the
seed lookup (fifteen similar names; is the right entity among the seeds, or crowded out by
a top-k?), reading the seed's claims, ranking, the cap on statements shown, or the composer.
Fix that step, and make the scripted scale test reproduce the real shape (seeds as the real
router and search produce them) so it fails before the fix.

An exact or near-exact entity-name match in the question must always be a seed and must
never be crowded out by partial matches on shared words ("Maple Leaf", "Tailwind").

## Fault 3 (smaller, as time allows)

- Follow-up rewriting on the small model: "what about before that?", "which of the two" are
  not rewritten to name the companies (the standalone question equals the message). Check
  what thread context the router is given; if the context is there, tighten the instruction.
- A preference statement ("always answer in one sentence") was treated as a question once.
- Claims that are statements of absence ("Fabrikam's renewal status is not stated in the
  source", "No renewal status for Tailspin Toys is stated") must not be extracted.
- Odd predicates leaking into statements ("has a payment terms contract term of net 30",
  "has contract term e2"): find where the statement text is composed from a predicate or a
  placeholder and stop it.

## Files you own

`crates/answer/**`, `crates/interview/src/ingest.rs`, `crates/interview/tests/ingest_*.rs`,
`crates/conflict/src/detect.rs`, `crates/conflict/tests/**`, `crates/packs/**`,
`evals/scenarios/**`, `evals/run.py`, `evals/README.md`. Additive public API only.

## Method and budget

Model: `gpt-5.4-mini-2026-03-17` only. At most ten scenario-set runs in total; prefer
running two or three scenarios in one tenant (the fault needs a crowded tenant: seed with
`many_entities_precision` or `crowded_tenant` first). Capture model requests and replies
(a local forwarding proxy, or debug logging) in the scratchpad, never in the repository.
For each fault report: the captured evidence, the cause, the change, and a before/after run.
A fault you could not reproduce is reported as not reproduced, with what you tried; do not
"fix" it blind.
