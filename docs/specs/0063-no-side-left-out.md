# 0063: No side of a disagreement is left out

Wave 28. Depends on 0059.

## Fault

Once on gpt-5.4-mini (`evals/results/superseded/7/20261203T123204Z-openai-gpt-5.4-mini-2026-03-17-run1.json`,
`conflicting_sources_three_way`) the open conflict held "net 30" and "net 60" and the third
claim, "net 45", stayed outside it; after resolution the answer cited net 45 as current.
Worker59 could not reproduce it in 30 runs and 40 replays (report in the ledger log;
captures in scratch `diag59`). The cause is unknown, so this spec adds a net and the
evidence to find it next time, not a guess.

## Required (`crates/conflict`)

1. **A settle-time sweep.** After the pairwise checks of a settle pass, for every open
   conflict: active claims that have the same subject as the conflict's claims, are not in
   it, are not superseded or erased, and were created after the conflict's oldest member
   are compared once against the conflict's members (one model call per claim, using the
   existing check, bounded by `MAX_CONCURRENT_CHECKS`). A contradiction joins the claim to
   that conflict; it does not open a second one. Remember per claim and conflict that the
   sweep ran (so a settle pass with nothing new makes no model call).
2. **Resolution names what it leaves.** When a conflict is resolved, an active claim about
   the same subject that the sweep judged contradictory to the winning side cannot remain
   current: it joins before resolution or the resolution is applied to it too.
3. **Evidence.** One info log line per conflict check with ids only (claim id, candidate
   ids, verdict per candidate, and whether the reply was unusable), no statement text, so
   the next occurrence can be read from the server log.
4. An unusable check reply after the model layer's retries must not read as "no
   contradiction": the claim is marked unchecked and the next settle pass checks it again
   (bounded: three passes, then logged at warn).

## Tests

Scripted: a third claim the pairwise pass missed joins through the sweep; a second settle
pass makes no model call; an unusable reply is rechecked next pass and stops after three;
a claim about another subject is never swept in; erased and superseded claims are not.

## Verify on the real model

`conflicting_sources_three_way` and `northwind_contoso` three times each on glm-5.4
(`KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4`; OpenAI has
no credit), own server copy, ports 8790 to 8799. Report model calls per settle pass before
and after: the sweep must not add calls when every side is already in the conflict.

## Files you own

`crates/conflict/**`.

## Acceptance

fmt, clippy and tests for `ko-conflict` and its dependants. Report as usual.
