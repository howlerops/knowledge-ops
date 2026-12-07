# 0144: evals after search moved to the text index

Status: not measured. The model provider refused every call.

## What happened

`target/debug/ko-server` was built from the current tree. `evals/bench.py` ran
`gpt-5.4-mini-2026-03-17` (label `openai`, `KO_PROVIDER=openai`, port 39600). Every model call
came back HTTP 429 with type `insufficient_quota` / code `credit_balance_exhausted` ("no credits
remaining" on the OpenAI account behind the proxy). The server answered 502 `model_unavailable`.

- Run 1: 13 of 200 checks passed in 12.9 s (`20261207T201615Z-...-run1.json`).
- Run 2: 13 of 200 checks passed in 9.5 s (`20261207T201628Z-...-run2.json`).
- Run 3 was stopped before it finished; no result file. The `glm-5.4` run was not started.

These two files measure the quota error, not the product. They say nothing about the text
index. Earlier runs of the same model (2026-12-03): 487 of 490 checks across 3 runs.

## State left for the lead

`evals/MODELS.md` and `evals/summary.json` were not regenerated, so `compare.py --check` now
reports them out of date because of the two invalid result files. Regenerating would put 13/200
runs into the comparison. The lead should decide whether to move the two files (e.g. to
`evals/results/superseded/`) once credits are restored, then rerun.
