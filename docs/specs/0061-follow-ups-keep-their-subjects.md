# 0061: A follow-up question keeps the subjects it refers to

Wave 28. Depends on 0059. OpenAI has no credit; real-model work on glm-5.4 only, few runs.

## Fault

`evals/results/20261203T144307Z-openai-gpt-5.4-mini-2026-03-17-run1.json`,
`ambiguous_follow_ups`: for "Which of the two renews first in the year?" the router's
standalone question was the message unchanged, with neither Vantage nor Orbit. Seen also by
worker59 on other runs (a2 lacking Contoso; f2 unanswered). The router prompt
(`crates/answer/src/router.rs`) already asks for full names.

## Required (`crates/answer`, `crates/chat` if the history is assembled there)

1. Read how history reaches the router and confirm from a captured request that the two
   companies were in it. If they were not, that is the fault; fix it.
2. A deterministic guard after routing: when the message refers back ("the two", "both",
   "they", "those", "it", "that one", "the other", "the same", "there", a bare "and X?",
   and their equivalents in German and Spanish, kept as a small word list) and the
   standalone question names no entity that the recent turns' standalone questions or cited
   subjects named, ask the router once more with the candidate subjects listed; if the
   second attempt still names none, append the subjects of the most recent answered turn
   ("… (about Vantage Corp and Orbit Systems)"). Never do this for a message that names a
   subject itself or that has no referring word (a topic switch must not inherit; the
   `standalone_lacks` checks in the scenario guard this).
3. The guard costs no model call when the first standalone question is already fine.

## Tests

Scripted router that returns the message unchanged: the second request lists the
candidates; a router that fails twice gets the appended form; a topic switch is untouched;
a message naming its subject is untouched; German and Spanish referring words.

## Verify on the real model

`ambiguous_follow_ups` and `northwind_contoso` three times each on glm-5.4, own server
copy, ports 8770 to 8779, kill only your own pids, nothing written to `evals/results/`.

## Files you own

`crates/answer/**`, `crates/chat/**`.

## Acceptance

fmt, clippy and tests for your crates and dependants. Report with real numbers.
