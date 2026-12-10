# Superseded results

Nine runs from 2026-12-02 against the first 33-check suite. They are kept for the record but
excluded from `evals/MODELS.md`, because two things made them misleading:

- **A flawed check.** The impression question was phrased "How reliable are *their*
  deliveries?" straight after a question about a different company. The strongest model
  resolved "their" to that company (correctly) and said nothing was recorded; weaker models
  passed by guessing the intended customer. The scenario now names the customer.
- **A real bug since fixed.** Open disagreements were attached to an answer whenever the
  search had touched the disagreement's subject, so an answer about one customer carried
  another customer's disagreement. They are now reported only when they bear on what was
  cited.

## `2/`: nine runs on the corrected suite, before the last conflict-scoping change

Results: Z.ai `glm-5.4` 98 of 99, OpenAI `gpt-6.2-astra` 98 of 99, OpenAI `gpt-5.4-mini` 93 of
99. The one check both strong models missed (once each) was "a Contoso answer lists no open
conflicts": the answer about payment terms listed Contoso's own, real disagreement about its
rebate threshold, because disagreements were reported when they shared a subject with a cited
claim. They are now reported only when a cited claim is one of their sides. Superseded because
the table should describe the current code.

## `3/`: runs up to 2026-12-03 04:10 UTC, before spec 0054

Three groups, all superseded because the code they measured had a fault the table should
not describe as current:

- **Core runs of 2026-12-02 22:xx** (three scenarios, three models, three runs): each run
  used a small tenant, so they never met the fault below.
- **First hard runs, 02:25** (one per model): found the lost 15-customer reply, false
  conflicts from the structural rule and a missed three-way disagreement (fixed by 0047).
- **First runs of all eleven scenarios in one tenant, 03:32 onward** (gpt-5.4-mini three
  runs: 128/151, 140/150, 141/150; gpt-6.2-astra two runs, the first 137/151; glm-5.4 one
  run, 127/152, which took 61 minutes). These found the most serious fault so far: with
  about a hundred claims in a tenant the answer engine counted pack claims as enough
  evidence and never read the subject of the question, so questions about a named customer
  and about a subject with an open disagreement went unanswered on every model. Each
  scenario passed alone on a fresh tenant. Fixed by spec 0054. The remaining runs of this
  batch were stopped once the cause was known.
- **`4/`: runs on the build with 0054, 05:18 onward** (gpt-5.4-mini three runs, 401 of 490
  checks; gpt-6.2-astra two runs, 308 of 326; glm-5.4 one run, 151 of 163; the batch was
  stopped at its time limit). No run was fully green. Captured requests showed three causes,
  fixed by spec 0055: a claim about a derived entity became a self-reference, so later sides
  of a disagreement were dropped as duplicates; generic search phrases ("payment terms")
  crowded the named customer out of the answer's seeds; and claims were attached to a new
  Topic when the model named the subject instead of using its ref.
- **`5/`: runs on the build with 0055, 07:59 onward** (gpt-5.4-mini three runs, 484 of 489;
  gpt-6.2-astra two runs, 322 of 330; glm-5.4 two runs, 325 of 332). No run was fully green.
  What they showed: a question the records could answer was met with a clarifying question;
  a definition was given from the model's own knowledge; an entity check depended on the
  type name the model chose and counted "Antwerp site canteen" as a duplicate of "Antwerp
  depot" (the check's fault); a correct translation ("discount" for "Rabatt") was marked
  wrong (the check's fault); and on both large models finishing an interview took longer
  than the 300 second request limit because about 80 model calls ran one after another.
  Fixed by specs 0056 and 0057.
- **`6/`: runs on the build with 0057, 10:26 onward** (gpt-5.4-mini three runs, 487 of 489,
  two of them fully green, the first green runs on any build; gpt-6.2-astra three runs, 487
  of 489, two fully green; glm-5.4 two runs, 321 of 332). A small-model run took about
  seven and a half minutes and a large-model run about 22. What they showed: on glm-5.4,
  eight calls at a time met the provider's rate limit (217 retries and 8 failed jobs in one
  run), fixed by spec 0058; a correction the speaker attributed to themselves was not
  treated as their own voice (fixed by the lead); "Rotterdam" and "Rotterdam depot" both
  stored as depots on glm-5.4 (spec 0059); and a check wanted "Q3" where the answer said
  "third quarter" (the check's fault).
- **`7/`: runs on the build with 0058, 12:32 onward** (three runs per model, 163 checks:
  gpt-6.2-astra 163, 163, 163; glm-5.4 163, 163, 162; gpt-5.4-mini 156, 162, 163). The
  rate limiter ended glm-5.4's failed jobs. On the small model a question made the memory
  step delete both stored preferences, a claim from a Spanish reply stayed in Spanish, and
  the third side of a disagreement was once left out of the conflict (spec 0059; the last
  could not be reproduced). Two checks were at fault and were corrected: a date written
  2025-05-01 is May, and a queued question about other customers' renewals is not about
  the stated preference.
- **`8/`: glm-5.4 on the build with 0059, 14:43 onward** (163 of 164, 163 of 164, 161 of
  163, about 26 minutes a run). Two interview requests passed the 300 s limit: the model
  spent its output limit on reasoning (7,999 of 8,000 tokens in one captured call), fixed
  by queued interview work (0062) and `KO_MODEL_THINKING=off`. Two failures were the
  check's fault ("not in Q2"). The OpenAI results of the same build stay in `results/`
  because the account ran out of credit and they could not be rerun.
- **`9/`: glm-5.4 with `KO_MODEL_THINKING=off` on the build with 0063** (161, 159 and 163
  of 163, about 15 minutes a run). A stated preference was not remembered when the model
  added nothing (fixed: a noted preference is always kept); one comparison went unanswered
  and one German claim was missing, neither reproduced. On the build with 0073 the same
  setting gave 163 of 163 three times (`results/`), about 13 minutes a run.
- **`10/`: glm-5.4 (thinking off) on the build with 0073** (163 of 163 three times, about
  13 minutes a run). Superseded by the runs on the build after 0081 in `results/`: 163,
  160 and 163 of 163. The three misses in the second run were the model's: one Orbit
  Systems claim stored under the subject Vantage Corp (two citation checks in
  `ambiguous_follow_ups`), and one claim about an annual-contract discount not extracted
  from a German message (`multilingual_reply`). Nothing between the two builds touches
  extraction, and the other two runs were clean, so this is read as run-to-run variation,
  not a regression; it was not reproduced on purpose. Those runs took about 22 minutes
  each because the provider rate-limited (30 or more retried calls a run) while other
  work shared the machine.

## 2026-12-07: two runs with no model (0144)

`20261207T201615Z` and `20261207T201628Z` (`gpt-5.4-mini-2026-03-17`): the provider answered
every call with HTTP 429 `insufficient_quota` (the account had no credit), so 13 of 200 checks
passed and nothing about the product was measured. Kept here so they do not enter the
comparison.
