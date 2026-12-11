# 0199: re-checking saved statements

Question: if detection did not run, or the model failed, when statements were saved, does the
re-check pass find the contradictions afterwards, without duplicating anything, and what does it cost?

## Method

- Fixture: the 0188 one (`crates/conflict/tests/missed_contradictions.rs`): 328 current statements,
  9 planted contradictions (C04, C05, C08, C09, C11, C12, C13, C16, C19) about 7 matters.
- Detection is off at save time: the statements are stored and nothing is compared. Before the pass,
  0 of 9 are found and the model has had 0 calls.
- Then one pass: statements in `ClaimId` order, batches of `DEFAULT_BATCH` (8), each batch through the
  engine's `detect` (what the worker's `RecheckConflicts` job runs), cursor advanced per batch.
- Provider: the 0188 scripted careful reader (`MockChat`), as in the 0188 fixture rows. No recorded
  transcripts exist for this fixture, and no live model calls were made for this eval.
- Test: `a_recheck_pass_finds_what_was_never_checked_at_save_time`
  (`cargo test -p ko-conflict --test missed_contradictions a_recheck_pass -- --nocapture`).

## Results

| | Before the pass | After the pass |
|---|---|---|
| Contradictions found (of 9) | 0 | 9 |
| Conflicts open | 0 | 8 |
| Model calls | 0 | 515 (41 batches) |
| Contradictions recorded by the pass | n/a | 124 (pairs, many on the same conflicts) |

Second pass over the same data: 516 model calls, 0 contradictions recorded, conflict count unchanged
(8). Every pair is already linked, so nothing is recorded or re-opened. A finished pass is a no-op
until the admin asks again; asking again re-checks everything and costs about the same again.

## Things to know

- Conflicts: the save path ends with 7 conflicts for the 7 matters (C05 joins C04's, C09 joins C08's).
  The pass ends with 8. The extra one is between two restatements of the C05 matter (a "90 days" faq
  line against a "30 days" summary line), opened in id order before C05 itself was reached, and not
  merged with C04's conflict. It is a true disagreement, but a second conflict for a matter already
  covered. Merging conflicts that are found in different batches is not done by the pass.
- Cost: a pair can be checked from both sides when its two statements fall in different batches, so
  the pass costs up to about twice the pair count. 515 calls for 328 statements in batches of 8.
- The ceiling counts detection calls only. Pack summaries rebuilt after a batch are metered like
  other model use but are not counted against `max_model_calls`.
- Default ceiling: 500 calls, or when the tenant has a daily token quota (`KO_QUOTA_TOKENS_PER_DAY`),
  the tokens left today divided by 1,500 per check, kept between 1 and 500. At the default, this
  fixture's pass would stop at the ceiling (`stopped_at_cap`) after 500 of its 515 calls and
  continue from its cursor when restarted with a higher ceiling.
- The settle sweep (one call per claim per open conflict, uncapped) is not run by the pass; it is
  redundant because the pass compares every statement.
