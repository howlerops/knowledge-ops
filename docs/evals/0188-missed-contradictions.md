# 0188: contradictions the detector misses

What was measured, what was changed, and what is left. Real model: `glm-5.4` through Z.ai, thinking
off. Offline tests use the scripted model.

## What the evidence is

1. **A real partial seed run** (local server on the in-memory backend, ontology plus the first 14 of
   the 30 company files; the container restarted before it finished and the in-memory graph was lost,
   so no claim text survives, only the server log, which names ids and no statements). From the log:
   - 1,149 conflict checks: 531 pairwise (517 of them with the full 12 candidates), 592 sweep checks
     (2 candidates each).
   - The judge said `contradicts` 37 times (34 pairwise, 3 sweep). The cross-subject gate of
     `record_contradiction` threw 25 of them away ("contradiction between claims about unrelated
     subjects ignored"): the two claims were under different subjects that no edge links and neither
     statement names the other's subject. That is 68% of the judge's contradiction verdicts.
   - Because the log has no statements, the 25 cannot be matched to C01 to C19. Each of the 8 missed
     ones has its two sides in two different documents, so the same gate applies to every one of them;
     that is an inference, not a measurement per contradiction.
2. **A fixture** (`crates/conflict/tests/missed_contradictions.rs`): the eight missed contradictions
   (plus C08, the 47-minute save, which C09 must join), each as two statements quoted from the seed
   documents under two different subjects, in a busy tenant (5 restatements of the new claim in
   other documents, 14 claims on its own subject, 12 on linked subjects, 8 statements naming its
   subject, so every source has more than the 12 places). The judge is a scripted careful reader.
   The same test ran on the code before this change (commit `a285dc1`) and after.
3. **The real model on that fixture and on single pairs** (about 85 calls).

Real model calls in all: about 1,470 (the seed run's 1,149 checks, about 60 extraction, summary and
ontology calls and 172 retried 429s, plus about 85 for the fixture runs). The seed run's 592 sweep
checks were most of the cost.

## Before and after

| Measure | Before | After |
|---|---|---|
| Fixture, scripted judge: other side among the candidates (9 pairs) | 1 of 9 (C08) | 9 of 9 |
| Fixture, scripted judge: conflict recorded (9 pairs) | 0 of 9 | 9 of 9; C05 joins C04's conflict and C09 joins C08's (7 conflicts for 7 matters) |
| Two documents, one candidate, judge says contradicts (selection not involved) | no conflict | one conflict, one question |
| Real model, fixture (C04 C05 C08 C09 C11 C12 C13 C16 C19) | not run (the code before only logs it; see below) | 8 of 9 (C13 missed in context; found alone) |
| Real model, 4 look-alike pairs that must not conflict (subset, two customers, two periods, two services) | n/a | 0 conflicts |
| Existing conflict tests (`ko-conflict`, both with and without the text index) | all pass | all pass (101 tests incl. 8 new); no test weakened |
| Answer, both values for an ask that names neither subject | composer not told of the conflict (3 of 4 new tests fail on the old code) | told, both values and the sources given |

The repo's recorded conflict evals (`contradiction_two_people`, `conflicting_sources_three_way`,
`many_entities_precision`, `crowded_tenant`, `opinion_vs_resolved_fact`, in `evals/results/`) need a
running server and a real model for interviews and saves; they were not re-run (the budget went to the
seed run). Their last recorded results all pass. The false-positive guards that exist offline
(`claims_about_different_customers_never_form_a_conflict`, `..._never_support_each_other`, opinion,
reported speech, supersession, different attributes) all still pass.

## Per contradiction

"Cause" is what the evidence supports. "Fixed" is on the fixture (scripted judge, and the real model
where noted); the full seed was not re-run after the fix.

| # | Subject | Cause | Fixed | What remains |
|---|---|---|---|---|
| C04 | Data after termination, 60 days against 30 | Policy and sales playbook are two subjects with no link: the judge's verdict is dropped by the cross-subject gate; in a busy tenant the other side can also fall outside the 12 candidates (lexical neighbours got about a quarter of the places and the statement's own value ranks restatements first) | yes (scripted and real model) | not run on the full seed |
| C05 | same, 60 against 90 | same two causes; a third value joins the open conflict through `record_contradiction` (checked: C05 joins C04's conflict) once its pair is recorded. The sweep only compares claims of the same subjects as the sides, so a third value under a third subject depends on the pairwise check | yes (scripted and real) | the sweep does not look for third values under other subjects |
| C09 | Outage, 38 against 52 | same; a third value under a third subject joins C08's conflict (checked) | yes (scripted and real) | same as C05 |
| C11 | On-call rotation, 2 weeks against 1 | different subjects; the old prompt had no rule for "one measure in different words" (rotation, shift) | yes (scripted and real) | the judge's wording rule is general; not measured on the full seed |
| C12 | Hotel limit, $220 against $250 | different subjects (a policy and a save) | yes (scripted and real) | a "most cities" against "all major cities" difference is the judge's reading |
| C13 | Approval limit, $500 against $1,000 | different subjects; the real judge called `$500 a manager` against `$1,000 new managers` "supports" before the prompt rule, and "contradicts" after, alone; in the busy fixture it still said no once | partly: found alone and in the scripted fixture, missed in one of two real runs of the full fixture | judge variance on a subset ("new managers"); not fixed |
| C16 | RPO, 15 minutes against 1 hour | different subjects (architecture and policy) | yes (scripted and real) | |
| C19 | Smallest team, 6 against 8 | different subjects; in two real full runs the second check said "not one matter" (profile against qualification); with the sentence about thresholds added to its prompt it said yes in the pair run and the busy-fixture run found it | yes (real: found in 2 of 2 runs after the change; before, 1 of 3: found alone, missed in both full runs) | the second check is one model call and can say no to a true pair; then the verdict is dropped, as before |

What was **not** a cause, as far as the log shows: no model call returned an unusable reply (0 of
1,149); extraction skipped 15 items, of which 14 were duplicates of claims or entity references already
recorded (not lost facts) and one a subject reference that became a topic; the settle sweep failed 7
times with "head moved" and is retried by the next pass (not a cause of the missed pairs, but sweeps
that fail wait for a later save to be retried).

## False and duplicate conflicts

The server of the earlier deployed run held 33 open conflicts against 19 planted. The partial local run
could not be sampled (graph lost). What the code shows, and what is now guarded:

- Duplicates: one conflict per matter is kept by `join` and `merge`, which the new cross-subject path
  goes through unchanged; the fixture checks that C05 and C09 add no second conflict (7 conflicts for 7
  matters). 592 of the 1,149 checks were sweep checks of claims already about a conflict's subject, so
  a conflict with many same-subject claims costs a call per claim and conflict.
- False: before, the gate was the only thing between a judge's wrong cross-subject verdict (two
  customers' renewal dates, spec 0054) and a conflict. It is still there: a cross-subject verdict now
  needs a second, differently posed check ("same attribute of the same thing?" with the subjects'
  names), and an unusable second reply confirms nothing. Test:
  `a_wrong_cross_subject_verdict_is_still_dropped`. With the real model the four look-alike pairs
  above never reached the second check (the judge already said unrelated), so the second check's
  rejection of a wrong verdict is tested only with the scripted model.

## Answers

Cause (reproduced offline with the scripted model, `crates/answer/tests/disagreement_figures.rs`): an
open conflict is put to the composer only when a side's subject is one of the question's seed entities.
A question such as "what uptime do we commit to?" names neither the plan nor the architecture, so the
seeds are the matching claims, both sides are collected by the walk, the conflict is classed
"unrelated" and never sent: the composer saw two figures as two statements, and the answer gave
whichever it cited. Also: a conflict "in review" was never attached (only `Open`), and the cut to 30
claims could drop a side.

Now: a conflict is attached when the walk itself (not a pack's citation) reached two of its sides, an
in-review conflict counts, and the sides of attached conflicts are ranked first (at most half of the
places). A conflict that only a tenant-wide pack cites stays out (the spec 0054 tests pass). Not
measured with the real model.

## Not done, and outside the lane

- The full seed was not re-run after the change (the model budget was spent on the diagnosis run).
  Run `python3 scripts/seed/seed.py --only report` on a fresh deployment to get the real table.
- The sweep (`ko-conflict`, `sweep.rs`) compares only claims of the sides' own subjects; a third value
  under another subject depends on the pairwise check. Left as it is.
- `crates/worker`: nothing needed. The new second check runs inside `detect` and `sweep`, uses the
  engine's own model, and `Purpose::ConflictCheck`; counts of calls go up by one per cross-subject
  contradiction verdict.
