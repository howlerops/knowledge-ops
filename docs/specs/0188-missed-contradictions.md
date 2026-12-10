# 0188 (fix): contradictions the detector misses

- **Wave:** 106
- **Crates:** `ko-conflict`, `ko-answer`, `ko-belief` (only what the evidence requires)
- **Depends on:** 0184
- **Plan reference:** `scripts/seed/acme/EXPECTED.md`, `docs/SEED.md`

## Files you own

`crates/conflict/`, `crates/answer/`, `crates/belief/`, `evals/`, `docs/evals/`. You may
read (not edit) `scripts/seed/`. Not `crates/worker` or `crates/api`: describe any change
needed there in your report.

## Problem

The full Acme seed against the deployed app (model `glm-5.4` through Z.ai, thinking off)
planted 19 contradictions (C01 to C19 in `EXPECTED.md`). The server found 11. Missed:
C04 and C05 (data retention after termination: 60 days against 30 and against 90),
C09 (outage length 38 against 52 minutes, where 38 against 47 was found), C11 (on-call
rotation two weeks against one), C12 (hotel limit $220 against $250), C13 (expense
approval $500 against $1,000), C16 (recovery point objective 15 minutes against 1 hour),
C19 (smallest finance team 6 against 8). Also, in a sample run an ask about uptime gave
only one of two conflicting figures. The server holds 33 open conflicts, so some of
what it found is not planted: check a sample for false or duplicate conflicts too.

## What to do

1. **Find out why each was missed**, with evidence, before changing anything: candidate
   selection (the two claims were never compared: different entities, predicates, or
   wording; too many candidates; a claim was never extracted from a file or a table),
   the model's judgement on the pair, a third value when one conflict on the subject is
   already open (C05, C09), or files against saves. Reproduce offline where you can
   (load the seed's own texts through the crates with the recorded/mock provider), and
   with the real model where needed: `api.z.ai` is reachable through the session proxy
   without a key (use a dummy key if a client insists; base URL
   `https://api.z.ai/api/coding/paas/v4`, model `glm-5.4`). Keep real-model use under
   about 1,500 calls and report the count. Never print or look for key values.
2. **Fix the causes in your lane.** Prefer changes to candidate selection and to how a
   new value joins an open conflict over prompt tuning aimed at these 19 cases: the
   seed is an example, not the test set. No rule that names a seed entity.
3. **Answers**: when an ask's evidence includes claims that are in an open conflict, the
   answer says so and gives both values with their sources. Find why it did not and fix
   it if the cause is in your lane.
4. **Measure** before and after on the seed's contradiction set and on the repo's
   existing conflict evals (no regression in false positives), and write
   `docs/evals/0188-missed-contradictions.md` with a table per contradiction: cause,
   fixed or not, and what remains.
5. Offline tests for every cause fixed (recorded provider).

## Acceptance

`cargo fmt`, clippy with `-D warnings`, `cargo test` for the crates you changed.
