# 0060: Extraction that loses nothing (cut replies, missing entities, a strict ontology parse)

Wave 28. Depends on 0059. Evidence first, captured requests before code, as in 0059.
OpenAI has no credit: real-model work is on glm-5.4 only
(`KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4`). Z.ai rate
limits; other workers are using it at the same time, so keep real runs few and single.

## Faults

1. **An extraction reply cut at the output limit** (`crates/interview`). Server logs of
   glm-5.4 runs on every build show `model reply truncated by the output limit; not
   retrying purpose=Extraction max_tokens=8000`, and in the same runs the interview request
   passed 300 s. Find what happens to a cut reply today (is the whole window lost, or
   parsed in part?). Required: a cut extraction reply loses nothing. Split the window (by
   source, then by halves of a long source at sentence boundaries) and extract the parts,
   bounded in depth; entity refs must still resolve across parts. Find also why the reply
   is so long (repeated claims? reasoning text in the content?) and fix the cause if there
   is one.
2. **Customers missing after a long reply** (`crates/interview`).
   `evals/results/20261203T145147Z-openai-gpt-5.4-mini-2026-03-17-run2.json`,
   `many_entities_precision`: 12 of 15 customers stored; Redwood Timber, Redwood Telecom and
   Silverline Foods were not. The log of that run has no skip for them. Determine from the
   code which paths can drop a declared entity or a whole claim without a log line, and
   close them: every item of a reply is stored or logged with its reason. Check in
   particular the 0059 twin rule against these names ("Redwood Trading", "Redwood Timber",
   "Redwood Telecom": none is a twin of another) with a test.
3. **A claim whose object is an entity declared in the same reply did not resolve**
   (`crates/interview`). Log of the 15:01 small-model run: `claim "Ivory Coast Trading is
   served from the Rotterdam depot.": object "Rotterdam depot" does not resolve to an
   entity`, three claims. The claim is dropped. Required: an object named in a claim that
   matches (by the same name rules as subjects, including 0056's extension rule and 0059's
   twin rule) an entity of the reply or the store resolves to it; if it truly does not
   resolve, the claim is kept without the object link rather than dropped.
4. **The ontology proposal failed on a stray string** (`crates/ontology`). Log of the 14:43
   run: `schema violation: invalid type: string "RFC 3339", expected unit`, surfaced to the
   client as HTTP 502. Find the field, make the parse accept what the model plausibly
   sends there (or drop the field's value) without losing the proposal, and make sure a
   schema violation on a proposal is retried by the model layer like any other.
5. **Pack summaries often come back schema-invalid** (`crates/packs`): 8 or 9 retries per
   small-model run with `purpose=Summary error_kind=schema_violation`, against 1 on the
   0058 build. Find what the model sends and whether the schema or the parse is stricter
   than it needs to be.

## Tests

Scripted, shaped like captured replies: a cut reply is split and every claim of the full
text is stored once; the Redwood names stay three entities; the object claim resolves, and
an unresolvable object keeps the claim; the ontology reply with the stray string parses.

## Verify on the real model

`many_entities_precision` and `long_interview` twice each on glm-5.4, own server copy,
ports 8760 to 8769, kill only your own pids, nothing written to `evals/results/`.

## Files you own

`crates/interview/**`, `crates/ontology/**`, `crates/packs/**`.

## Acceptance

fmt, clippy and tests for your crates and their dependants (`ko-worker`, `ko-api`). Report
per fault with real numbers and say which you could not reproduce.
