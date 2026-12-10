# 0059: Fourth eval pass (memory removal, duplicate declared entities, a third side, untranslated claims)

Wave 27. Depends on 0058. Evidence is in result files; read each `detail` first, then
reproduce on a real model with captured requests before changing code (`fwd.py` in the
scratch `diag56` directory forwards and records requests). A scripted test that passes
proves nothing here until the captured request shows the same shape.

## Faults

1. **A question removed the person's memories** (`crates/chat`).
   `evals/results/20261203T123204Z-openai-gpt-5.4-mini-2026-03-17-run1.json`, scenario
   `preference_adherence`: both preferences were remembered (answers p1 to p3 obeyed them),
   and at the end the person had no memories. Seen once before on the 0055 build. The
   curator in `crates/chat/src/memory.rs` runs on every turn and applies whatever `remove`
   and `update` the model returns.
   Required: a memory is removed or reworded only by a turn in which the person said
   something about themselves or their preferences. A turn whose intent is `Question` or
   `Other` can add nothing and remove nothing; decide from the captured requests whether
   the curator should be called at all on those turns (not calling it saves a model call
   per question; say what you chose and why). On the other intents a removal must still be
   justified by the message: keep the model's `remove`, and add to the schema a required
   short `because` quoting the words of the message that make the memory wrong; drop a
   removal whose quote is not in the message. Explicit deletion by the person
   (`delete_memory`) is unchanged.

2. **A declared entity whose name extends another of the same type is a duplicate**
   (`crates/interview`). `evals/results/superseded/6/*zai-glm-5.4-run*.json`, scenario
   `long_interview`: "Rotterdam" and "Rotterdam depot" both stored as Depot. Spec 0056
   folded a claim *subject* that extends an entity name; declared entities take another
   path. Required: at ingest, a declared entity whose normalised name is another declared
   or existing entity's name of the same type plus (or minus) trailing words that are the
   type's own name or a generic noun of place or organisation resolves to that entity, and
   the longer name is kept as an alias if aliases exist, else the first-seen name stays.
   "Antwerp depot" and "Antwerp site canteen" stay two entities. Different types never
   fold.

3. **The third side of a disagreement was left out** (`crates/conflict` or
   `crates/interview`, wherever the cause is).
   Same small-model run 1, scenario `conflicting_sources_three_way`: the open conflict held
   net 30 and net 60; net 45 ("Initech's payment terms are net 45, according to Priya from
   operations, according to the customer account notes.") stayed outside it, so after the
   conflict was resolved the answer still cited net 45 as current. Two of three runs on
   this build, and all runs on the other two models, had all three in one conflict. Find
   why from the captured conflict-check requests (was the claim checked at all, against
   what, and what did the model say), then fix the cause. Note the doubled attribution in
   that statement; if it is part of the cause, fix that too.

4. **A claim kept the source's language** (`crates/interview`).
   `evals/results/20261203T123927Z-openai-gpt-5.4-mini-2026-03-17-run2.json`, scenario
   `multilingual_mixed`: "Tailspin Toys' payment terms are 60 días." was stored. The prompt
   already asks for English. Required: measure how often it happens (at least 10 runs of
   the scenario's Spanish reply on the small model), then reduce it. A deterministic guard
   is preferred over more prompt text: for a source whose language is not English, a claim
   statement that contains a word of the source (not a name, number or word that is also
   English) is sent back once for rewording, and stored as it is if the second attempt
   still has it. If you choose something else, say why. Report the rate before and after.

## Tests

Scripted tests for each rule, shaped like the captured requests. For fault 1: a question
turn with a model that returns `remove: [0, 1]` leaves both memories; a preference turn
with a justified removal removes; an unjustified removal is dropped. For fault 2: the
Rotterdam pair folds, the Antwerp pair does not, different types do not.

## Verify on real models

`preference_adherence`, `long_interview`, `conflicting_sources_three_way` and
`multilingual_mixed`, five runs each on `gpt-5.4-mini-2026-03-17` (`KO_PROVIDER=openai`),
and `long_interview` twice on glm-5.4
(`KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4`). Use your own
copy of the server binary and your own ports (8760 to 8779). Never `pkill` by a pattern
that can match another agent's processes: kill only the pids you started. Do not write into
`evals/results/`: run `evals/run.py` against your own server instead of `evals/bench.py`
(read `bench.py` for how it starts a server and a tenant).

## Files you own

`crates/chat/**`, `crates/interview/**`, `crates/conflict/**`.

## Acceptance

Workspace fmt, clippy and tests pass. Report as usual with real numbers per fault, and
say plainly which faults you could not reproduce.
