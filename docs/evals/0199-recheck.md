# 0199: re-checking saved statements

Question: if detection did not run, or the model failed, when statements were saved, does the
re-check pass find the contradictions afterwards, without duplicating anything, and what does it cost?

## Method

- Fixture: the 0188 one (`crates/conflict/tests/missed_contradictions.rs`): 328 current statements,
  9 planted contradictions (C04, C05, C08, C09, C11, C12, C13, C16, C19) about 7 matters.
- Detection is off at save time: the statements are stored and nothing is ever compared. Before the
  pass, 0 of 9 are found and the model has had 0 calls.
- Then one pass: statements in pass order, batches of `DEFAULT_BATCH` (8), each batch through the
  engine's `detect` (what the worker's `RecheckConflicts` job runs), cursor advanced per batch.
- Provider: the 0188 scripted careful reader (`MockChat`), as in the 0188 fixture rows. No recorded
  transcripts exist for this fixture, and no live model calls were made for this eval.
- Test: `a_recheck_pass_finds_what_was_never_checked_at_save_time`
  (`cargo test -p ko-conflict --test missed_contradictions a_recheck_pass -- --nocapture`). It runs
  the fixture twice: once with the first version of the pass (a pair asked from both sides) and once
  with the pair judged once.

## Results

| | Before the pass | After, pair asked from both sides (first version) | After, pair judged once |
|---|---|---|---|
| Contradictions found (of 9) | 0 | 9 | 9 |
| Conflicts open | 0 | 8 | 7 |
| Model calls | 0 | 515 | 439 (41 batches) |
| Pairs put to the model | 0 | 3,936 | 3,707 |
| Contradictions recorded | 0 | 124 | 117 |

Passes after the first, on the same data (same test):

| Pass | Model calls | Recorded |
|---|---|---|
| Next pass, after the last statement covered (nothing new) | 0 | 0 |
| `full` pass | 439 | 0 (every pair is known; the 7 conflicts are unchanged) |

(Before the incremental pass, a repeat cost 516 calls to record nothing.)

## How a pair is judged once

Rule, not a memo: within a pass, a statement is compared with every other statement except those
the pass still has to check after it (later in pass order, inside the pass's scope). The pair is
judged when the later statement is checked, which looks back at the earlier one. Statements outside
the pass (asserted after it began, or covered by an earlier pass) are always candidates. Nothing is
stored for this; it is a filter in `ConflictEngine::for_pass` (`Scope::postpones`). The save path is
unchanged (no scope, no filter).

The saving is smaller than "half". A request carries up to 12 candidates for one statement, and a
statement costs one request however many of its candidates were dropped. The slots a dropped
candidate frees are filled with the next nearest candidate, so the number of pairs asked falls only
6% (3,936 to 3,707) and calls 15% (515 to 439). What it removes is repeats, not requests. It also
makes the first statement of a pass free (nothing comes before it), and a batch's first statement no
longer pays for candidates in later batches.

Recall is unchanged on the fixture (9 of 9). A pair is now judged only from its later statement's
side; if the earlier one is in that statement's top 12 candidates but not the other way round, the
old version found it and this one does not.

## What a pass covers (incremental)

Statements are walked in the order (asserted-at time, claim id). What a pass has covered is always a
prefix of that order, so the next pass starts after it (`Lower::After(cursor)`) and covers only
statements asserted since, plus what the last pass did not reach:

- stopped at the ceiling or failed: it continues from the cursor;
- statements whose check got no usable reply from the model (the pass records the first one as
  `hold`): the next pass starts from that statement (`Lower::From(hold)`), and the status shows
  `statements_unchecked`;
- `"full": true` starts from the beginning (after a detection upgrade).

Stored in the same one-node-per-tenant pass record as the rest of the pass: `lower`, `cursor`, `hold`,
`unchecked`, `full` (ids, times and counts only). The new pass copies the end of the previous one into
its own `lower`, so nothing else is kept. A pass with nothing to cover is `done` with 0 calls.
Not covered by an incremental pass, only by `full`: a statement changed in place (a changed status or
belief; the claims are immutable, a correction is a new statement, which is new here), and a
statement saved with an asserted-at time before the last covered one (a back-dated import; its
save-time check is the only one it gets).

## Conflicts: 8 became 7

The first version ended with 8 conflicts, one of them a second conflict between two restatements of
the C05 matter. It did not merge with C04's because the pass then walked in random id order and
reached the restatements before C05. The save path's merge rule (`record_contradiction` and
`may_merge`: when one contradiction joins two open conflicts, they merge if two of their statements
are the same matter) is the pass's own, and runs in the pass too. With the pass in asserted-at order,
as saves were, C05 joins C04's conflict and C09 joins C08's, and the test asserts 7.
A merge is still only made when a recorded contradiction links two conflicts: two conflicts about one
matter with no contradiction between their sides stay apart, in a pass as on the save path.

## Things to know

- The ceiling counts detection calls only. Pack summaries rebuilt after a batch are metered like
  other model use but are not counted against `max_model_calls`.
- Default ceiling: 500 calls, or when the tenant has a daily token quota (`KO_QUOTA_TOKENS_PER_DAY`),
  the tokens left today divided by 1,500 per check, kept between 1 and 500. At the default, this
  fixture's pass (439 calls) would end `done`.
- The settle sweep (one call per claim per open conflict, uncapped) is not run by the pass; it is
  redundant because the pass compares every statement.
