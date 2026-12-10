# 0144: evals after search moved to the text index

## Question

Search and conflict candidates now come from the BM25 index (0142, 0143). Did answer or
conflict quality fall?

## What could and could not be run

- **OpenAI `gpt-5.4-mini-2026-03-17`: not run.** The account had no credit. Every call returned
  HTTP 429 `insufficient_quota` (`credit_balance_exhausted`), the server answered 502
  `model_unavailable`, and two attempted runs passed 13 of 200 checks. Those two files
  measured the quota error, not the product; the lead moved them to `evals/results/superseded/`.
- **Z.ai `glm-5.4`: two runs** on the current tree (`ko-server` built from it), after
  the OpenAI failure. Both completed. No third run, by instruction.

## Result

| Run | Date | Tree | Checks passed | Retries | Failed jobs | Time |
|---|---|---|---|---|---|---|
| earlier run 1 | 2026-12-05 | older | 163 of 163 | 30 | 0 | 1422 s |
| earlier run 2 | 2026-12-05 | older | 160 of 163 | 34 | 0 | 1280 s |
| earlier run 3 | 2026-12-05 | older | 163 of 163 | 36 | 0 | 1298 s |
| new run A | 2026-12-07 | after 0143 | 163 of 163 | 35 | 0 | 1580 s |
| new run B | 2026-12-07 | after 0143 | 163 of 163 | 35 | 0 | 1469 s |

All five runs: 812 of 815 checks (99.6%). The retries are the model provider's HTTP 429 rate
limit, retried by the server; no job failed.

## Failed checks

None in the two new runs. The only failures are in the earlier run 2 (2026-12-05), all in
the older tree:

- `ambiguous_follow_ups` f3 "citations concern Orbit only": the server cited the claim
  "Orbit Systems has payment terms of net 60." filed under the subject Vantage Corp.
- `ambiguous_follow_ups` f6 "cites claims about both companies and no other": same claim,
  and no citation with subject Orbit.
- `multilingual_reply` "claim: annual contract discount (in English)": extraction did not
  record the annual discount claim.

These did not recur in the two new runs.

## Reading

The new runs are as good as the best earlier runs, so there is no sign that the text index
lowered answer or conflict quality on this model. Whether search or conflict candidates are
the cause of the earlier run 2 failures: not determined. They look like model extraction and
subject-assignment slips (a claim filed under the wrong subject; a claim not extracted),
which happen before search is involved, but I did not trace them. The earlier runs are of an
older tree, so a difference between old and new is not proof of cause either way. Two clean
runs against one flaky run in three is also too small a sample to say the index is neutral;
and only one model was measured, since OpenAI could not run.
