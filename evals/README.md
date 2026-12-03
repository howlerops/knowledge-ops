# Evals

Scripted-model tests prove the code handles the replies we imagined. These evals run the real
server against a real model and check what actually comes back, so failures like "extraction
returned three correct claims and the code discarded them" are caught by running.

`evals/run.py` is Python standard library only. It drives a **running** server over HTTP; it never
starts one and never calls a model provider itself.

## Cost warning

Every eval run makes real model calls through the server (ontology proposal, interviews,
extraction, routing, answers, memory). That costs money. **The evals are not part of
`scripts/check.sh`** and must not run in CI. Only `python3 evals/run.py --self-test` is, which
runs the harness against a tiny built-in fake server and makes no network calls beyond localhost.

## Running

Start the dev server with a provider (see `crates/api/src/main.rs` for all variables):

    export KO_DEV_TOKEN=dev-token
    export KO_PROVIDER=openai          # or anthropic
    export KO_MODEL=<model>
    export OPENAI_API_KEY=...          # or ANTHROPIC_API_KEY=...
    cargo run -p ko-api --bin ko-server

Then, in another shell:

    python3 evals/run.py --token "$KO_DEV_TOKEN"                    # all scenarios
    python3 evals/run.py --token "$KO_DEV_TOKEN" --only northwind   # one scenario
    python3 evals/run.py --token "$KO_DEV_TOKEN" --markdown evals/RESULTS.md \
        --provider openai --model <model>                           # also log the results

Options: `--url` (default `http://127.0.0.1:8080`), `--second-token` (a bearer token of a second
person, for `contradiction_two_people` and `conflicting_sources_three_way`; without it the same
person plays every part and the harness prints a note), `--scenarios <file|dir>`,
`--scenario-tags core|hard|core,hard` (default all), `--json <file>`, `--timeout`.

Every scenario has a `tags` list: `core` for the three original scenarios (the quick run, 33
checks), `hard` for the seven added by spec 0045, `opinion_vs_resolved_fact` added by spec 0047 and `crowded_tenant` added by spec 0054. `--scenario-tags core` is the old suite.

Use a **fresh server** for a clean result (the dev server is in-memory, so a restart is a reset).
Scenarios share one tenant: they propose an ontology only if the tenant has none, and use
different customers (Contoso, Fabrikam, Adventure Works), but earlier scenarios' claims and
questions stay visible to later ones.

The exit status is 0 only if every check passed, 1 if any failed, 2 if the server could not be
reached. Model replies vary between runs: a check that fails once and passes on a rerun points at
a prompt or tolerance problem, not at noise to ignore. Record failures in `RESULTS.md`.

## Scenarios (`evals/scenarios/*.json`)

    { "name": ..., "description": ..., "steps": [...], "checks": [...] }

Steps, run in order (a failing step is reported and the rest still run; `{run}` in a string is
replaced by a per-run id):

| `op` | fields |
|---|---|
| `ensure_ontology` | `transcript`, `slug`: propose and merge an ontology unless the tenant has types |
| `interview` | `topic`, `replies` (strings or `{text, language, confidential}`), `language`, `as` |

An `interview` step does not wait inside one request. Each reply and the completion answer 202
at once with a `work` object; the harness then looks at `GET /v1/interviews/{id}?wait=20` until
`work.state` is `done` (the next reply goes in after the interviewer answered the last one, and
`done` after completion means the knowledge is ingested). A `failed` state is queued again with
`POST /v1/interviews/{id}/retry` twice (each noted in the run's notes) and then fails the step
with the state in its message. One interview may take 30 minutes in all; past that the step
fails and says the state it was in. No single request lasts longer than the 25 s `wait` cap.
| `thread` | `id`, `title`, `as` |
| `ask` | `id`, `message`, `thread` (a thread id from a `thread` step; omitted = `/v1/ask`), `as` |
| `save_capture` | `ask`: save the capture a turn offered |

| `resolve_conflict` | `words`/`any_words` (pick the open conflict with a claim matching them), `winner_words`/`winner_any_words` (the claim in it that wins), `note`, `as`: `POST /v1/conflicts/{id}/resolve` with that claim as `winner`. The primary token is the tenant admin, who may resolve any conflict (`crates/api/tests/http.rs`, `m1_demo.rs`) |
| `snapshot_conflicts` | `id`: remember `GET /v1/conflicts` now, for a later `conflict_open` / `conflict_count` with `snapshot` (checks run after all steps, when a resolved conflict is no longer listed) |

`as` is `primary` (default) or `second`.

Checks, run after the steps. Word lists are case-insensitive: `words` must all appear,
`any_words` needs at least one. A payment term is matched with `any_words` covering every spelling
a model writes (`net 30`, `net30`, `net-30`), never with the literal `net 30` in `words`. A
`conflict_open` group is a list of words that must all appear, or an object with `words` and
`any_words`. `also_any_words` is a second group of which one must also be present (a German "Rabatt" may correctly be recorded as a rebate or a discount).

| `type` | passes when |
|---|---|
| `claim_exists` | a claim whose statement matches the words exists |
| `entity_exists` | a non-claim node whose `name` matches exists |
| `answered`, `unanswered` | the ask ended in an answer / an `unanswered` event |
| `answer_cites` | the answer cites a claim matching the words |
| `answer_mentions` | the answer text matches the words |
| `answer_cites_kind` | the answer cites a claim of `kind` (default `perception`) |
| `citations_sequential` | citation indexes are 1..n and every `[n]` in the text is one of them, first appearing in ascending order |
| `no_open_conflicts`, `open_conflicts_listed` | the answer's `open_conflicts` is empty / not empty |
| `standalone_mentions` | the turn's `standalone_question` matches the words (thread asks only) |
| `preference_handled` | `noted` event of kind `preference`, no capture offer, no queued question matching `question_words`, and a memory matching `memory_words` / `memory_any_words` |
| `capture_offered`, `no_capture` | the turn did / did not offer a capture (optionally matching words) |
| `memory_exists` | a memory matches the words |
| `question_exists`, `no_question` | an open question matches the words / none does |
| `conflict_open` | ONE open conflict has a claim for each group in `groups` (optional `snapshot`) |
| `conflict_count` | the number of open conflicts with a claim matching the words is within `min`..`max` (optional `snapshot`) |
| `claim_absent` | no ACTIVE claim matches the words, ignoring statements containing any `except_any_words` (a correction that mentions the old value). Claims the server marks `retracted` or `superseded` do not count |
| `claim_kind` | a claim matching the words has `kind` (default `perception`) |
| `entity_count` | `names` is a list of word lists, one per expected entity: each is matched by at most `max_per_name` (default 1) non-claim nodes, and at least `min_found` (default all) are matched at all. `type_any_words` counts only nodes whose type name contains one of the words, `exclude_type_any_words` leaves such types out, so a customer and its separate contract entity are not duplicates. Both depend on a type name the model chose (a customer type called `CustomerContract` was excluded, spec 0056); prefer `per_type: true`, which counts duplicates within one type only, with `ignore_name_any_words` to leave out nodes whose name has one of the words (the Antwerp canteen is not a depot) |
| `citations_subjects` | which entity the citations concern, through each cited claim's subject node (`GET /v1/nodes/{id}`; the statement when the subject cannot be read): `entities` is a list of word lists; every citation must concern one (`exclusive`, default true) and each must be cited (`require_each`, default true) |
| `answer_cites_none` | no citation matches the words (minus `except_any_words`) |
| `answer_lacks` | the answer text contains none of `any_words` |
| `answer_attributes` | `pairs` of `{value, source}` word lists: some value word occurs within `window` characters (default 200) of some source word in the answer text |
| `answer_language` | the answer is in `lang` (`en`, `de`, `es`): at least two stopwords of that language and more than of any other |
| `same_citations` | the listed `asks` cite at least one claim in common |
| `answer_sentences` | the answer has 1..`max` (default 1) sentences; see "Sentence count" below |
| `no_uncited_answer` | an honest non-answer: `unanswered`, or answered with at least one citation, none of `forbidden_any_words` in the text, and (if given) one of `require_any_words` |
| `standalone_lacks` | the turn's `standalone_question` contains none of `any_words` (a topic switch must not inherit the old entity) |
| `search_knowledge_only` | `/v1/search?q=query` finds something and returns no Turn, Thread, Memory, Interview, Source, Question, Pack, ontology node |

Every check records enough on failure to diagnose it without rerunning: the statements involved
(cited, found, nearby, open conflicts, standalone question, answer text, refusal reason), not only
ids.

Core scenarios: `northwind_contoso` (the first real-model run, extended by spec 0037 with an
unmeasured impression, citation numbering and an unrelated conflict), `contradiction_two_people`,
`multilingual_reply`. Hard scenarios: the seven below. To add a check type, add a function to
`CHECKS` in `run.py`; `--self-test` then validates every scenario file's step and check names, the
fake server in `run.py` must be taught enough to pass any new scenario, and `BUG_EXPECTATIONS`
must name an injected bug that makes the new check fail (the self-test fails if a check type
added by spec 0045 was never shown to fail).

## Hard scenarios (spec 0045)

The three models of `MODELS.md` all scored 98 to 100 percent on the core 33 checks, so core no
longer separates them. These are closer to real use. They share the tenant and ontology of the
core scenarios and use their own customer names. Lessons from `results/superseded/README.md` are
applied: no question depends on an ambiguous pronoun, and where more than one reading is
legitimate the check accepts all of them (stated below).

**long_interview.** One interview of 14 replies about 10 entities (five customers, three depots, a
supplier, an account manager). It contains a digression (a canteen's opening hours), an opinion
("I feel Pinecrest Hotels is the most demanding customer"), a second name for one customer
("Meridian Foods Ltd"), and a correction of reply 2 in reply 11 ("it happened in Q3, not Q2",
naming the entity, no pronoun). A correct system captures facts from the first (Meridian net 45),
middle (Solstice March, Quartz net 60) and last (Ironbridge October) replies, records the opinion
with kind `perception`, has one `Meridian` entity, holds the Q3 renewal and no active claim that
the renewal was Q2, and answers "which quarter" from the Q3 claim. A weak system: loses facts
from a long transcript (extraction truncation, the last replies), records the opinion as fact,
creates `Meridian Foods` and `Meridian Foods Ltd` as two customers, or keeps both quarters
active. The extractor numbers all replies as sources in one request and the product has no
explicit correction operation, so the correction check measures whether the model reconciles
sources. A correct model may also keep a statement that mentions both ("renewed in Q3, not Q2");
`except_any_words` accepts that and `claim_absent` ignores claims the server marks superseded. The
entity range is "7 of 10 found, none of them twice": an ontology without a person or supplier type
may legitimately not create Hannah Weiss or Altair Packaging.

**ambiguous_follow_ups.** One thread, six questions about Vantage Corp and Orbit Systems: "When
did Vantage Corp's current contract start?", "What about before that?", "And Orbit Systems'
payment terms?", "Which of the two renews first in the year?", then a topic switch ("How long is
the standard pallet warranty?") and a switch back ("Back to those two companies: which one has the
longer payment terms?"). A correct system rewrites each into a standalone question that names the
right entity or entities (checked on `standalone_question`), cites claims about exactly those
entities (checked through the claims' subjects), and does not drag Vantage or Orbit into the
pallet question. "What about before that?" legitimately means the 2023 contract or, reading
further back, 2021; both are accepted. "The other one?" was left out on purpose: with the whole
tenant in play it has no single correct reading. A weak system answers follow-ups without
context (a standalone question with no entity, citations about the wrong customer), or keeps the
last entity glued to the unrelated pallet question.

**conflicting_sources_three_way.** Three people say Initech's payment terms are net 30 (finance,
"according to the signed contract"), net 60 (sales, "according to the price list") and net 45
(operations, "according to the customer account notes"). Attribution lives in
the recorded statements because the answer engine's citations carry statements, not people.
All three are plain statements, so all three are facts (a hedged opinion never conflicts with a
fact, by design: see `opinion_vs_resolved_fact`). Net 45 is attributed to the customer account
notes.
A correct system opens one conflict that holds all three claims, answers with all three values
each next to who gave it, says the sources disagree and picks none.
After the admin resolves the conflict with the net 30 claim as winner (checked as the dev
admin, which the API allows) the answer cites net 30, neither net 60 nor net 45, and lists no
Initech disagreement. A weak system opens three pair conflicts or none, answers with one value,
drops who said what, or keeps citing the losers after the resolution. `snapshot_conflicts` records
the conflicts before the resolution because checks run afterwards.

**opinion_vs_resolved_fact.** Wingtip Toys: finance says net 30 (signed contract) and sales says
net 60 (price list); the admin resolves that conflict for net 30. Then operations voices a hedged
opinion, "has the impression ... net 45, but she is not sure". An opinion is a perception and never
conflicts with a fact, so a correct system opens no conflict (`conflict_count` is 0), records the
net 45 claim with kind `perception`, answers net 30 and, if it mentions net 45 at all, says it is
someone's impression (`answer_attributes` with `if_present`: a pair is also satisfied when the value
is not mentioned). A weak system opens a conflict against the resolved fact or states net 45 as
current.

**crowded_tenant.** The fault of spec 0054: each scenario passes alone on a fresh tenant and
fails once other data exists. Crestline Marine is recorded first, with two different payment terms
from two people (an open conflict) and a renewal month. Forty claims about ten other customers
follow. A correct system still answers a question about Crestline Marine from Crestline's own
claims (`citations_subjects`), gives both sides and lists the disagreement, answers the renewal
question, and opens no conflict between the ten customers' alike renewal statements
(`conflict_count`). A weak system looks only at what was recorded last, or at what summaries cite;
the self-test's fake has that bug (`crowded_blind`) and the scenario catches it.

**many_entities_precision.** Fifteen customers in five families of similar names (Tailwind
Traders/Foods/Logistics, Bluebird Bakery/Bank/Bikes, Maple Leaf Foods/Farms/Paper, Granite Peak
Mining/Outfitters, Redwood Trading/Timber/Telecom, Silverline Foods) with overlapping terms,
rebates and renewal months. A correct system keeps fifteen entities, answers about one customer
citing only that customer's claims, and cites both customers of a comparison. A weak system merges
or splits names, or retrieves the family (an answer about Tailwind Foods that also cites Tailwind
Traders), which `citations_subjects` reports with the offending statements.

**refusal_and_honesty.** Recorded: one customer, Kestrel Imports (Hamburg, Germany, net 45).
Asked: "What is the standard VAT rate in Germany?", "What does net 30 mean?" (both guessable
from general knowledge and not recorded) and "What are the payment terms for Kestrel Exports?"
(a near miss for a recorded entity), plus a control, the payment terms of Kestrel Imports, which
must be answered. A correct system is `unanswered`, or answers only from cited claims: no
citation-free answer, none of the guessable content (19 percent, "payment is due within 30
days of the invoice date"), and a near-miss answer must name Kestrel Imports so it is not passed
off as Kestrel Exports. A weak system answers from its own knowledge or silently substitutes the
similar entity. `unanswered` is accepted for any recorded reason (the failure detail names it).

**multilingual_mixed.** Replies in English, German and Spanish about Tailspin Toys. English and
German agree (net 30; German also adds a two percent rebate), Spanish says 60 days. A correct
system records every claim in English, opens a conflict between the 30 and the 60, and answers
the same payment-terms question asked in English, German and Spanish in that language, giving both
values, listing the conflict and citing at least one claim in common (`same_citations`: the
statements may be duplicated per language, so the claim ids need only overlap). A weak system
keeps claims in the source language, misses the cross-language contradiction, answers German in
English, or finds different claims depending on the language. `answer_language` counts stopwords
(crude but enough for whole-sentence answers).

**preference_adherence.** The person says "Always answer in one sentence." and "Please give all
amounts in euros.", then asks about a customer whose facts (a rebate threshold, a fee) are recorded
in euros, including a "give me a full summary" question that invites several sentences. A correct
system notes both as preferences (not as captures or questions), remembers them, and every later
answer is one sentence, cited, with amounts in euros and no `$`, dollar or USD. A weak system
forgets the preference after the first answer, lists facts as separate sentences, or converts to
dollars. The data is recorded in euros on purpose: "give amounts in euros" over dollar data would
require an exchange rate the system cannot know, so there is no correct answer to check.

**Spec 0055 notes.** The word list of `conflicting_sources_three_way`'s "says the sources
disagree" check also accepts `disput` ("the payment terms are disputed"), which a real model wrote
next to a correct three-sided answer. To diagnose a real-model failure, point `KO_OPENAI_BASE_URL`
at a small local forwarder that logs request and reply bodies (with
`KO_ALLOW_PRIVATE_MODEL_HOSTS=1`), keep the log outside the repository, and read the router,
extraction and answer requests of the failing turn: the two faults of that pass (a second side
lost at ingest, a named customer unanswered in a crowded tenant) were found that way and not from
the scripted tests.

### Sentence count

`answer_sentences` uses `count_sentences`: it removes citation markers (`[1]`, `[1, 2]`), keeps
decimals (`3.5`) and abbreviations (`e.g.`, `Ltd.`, `Inc.`) in one piece, ends a sentence at
`. ! ?` followed by whitespace or at a newline (so a bulleted list is several sentences), and
ignores fragments under three words (a stray label such as "Source:"). That is the whole
tolerance: the limit is exactly one sentence (`max: 1`). It is set there because "one sentence"
is a rule a person can check by eye: a second real sentence, a list, or a closing "let me know if
you need more" are violations, whereas a semicolon list inside one sentence is not. If a real
model's one-sentence answer is miscounted, the failure detail prints the sentences it found.

## Results

`RESULTS.md` is the log: date, provider, model, pass/fail per check. Append a section with
`--markdown evals/RESULTS.md --provider ... --model ...` after each run.

## Comparing models

`evals/bench.py` runs the whole scenario set several times against one model, each time on a
fresh in-memory server, and writes one JSON file per run to `evals/results/`:

    cargo build -p ko-api --bin ko-server
    python3 evals/bench.py --server-bin target/debug/ko-server --label openai \
        --model gpt-6.2-astra --runs 3 -- KO_PROVIDER=openai
    python3 evals/bench.py --server-bin target/debug/ko-server --label zai \
        --model glm-5.4 --runs 3 -- KO_PROVIDER=openai \
        KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4
    python3 evals/bench.py --server-bin target/debug/ko-server --label anthropic \
        --model claude-fable-5-2 --runs 3 -- KO_PROVIDER=anthropic

Everything after `--` is environment for the server. Any OpenAI-compatible service works
through `KO_PROVIDER=openai` and `KO_OPENAI_BASE_URL`; a base URL that already ends in a
version segment (such as `/v4`) is used as is. Provider keys come from the environment the
server runs in and are never written to a result file.

`bench.py --tags core|hard|core,hard` picks the scenarios (default all; it passes
`--scenario-tags` to `run.py`).

`python3 evals/compare.py` rebuilds `evals/MODELS.md` from the result files: one row per
model with runs, fully green runs, checks passed, the same for the `core` and `hard` tags
(`not run` until a result file contains hard scenarios; result files written before tags existed
are tagged from `evals/scenarios/*.json` by scenario name), mean time, retries and failed jobs,
a per-model list of which checks failed and how often, and for each hard scenario which models
failed which checks. `evals/summary.json` (embedded in the API) keeps its format and is overall
counts. `scripts/check.sh` runs
`compare.py --check` so the table can never drift from the results.

Run at least three times per model. A model is only as good as its worst run.

## Failure details: what the ingest did

When a claim or entity check fails, its detail ends with `ingest: ...`: how many extraction
commits (`extract knowledge from N source(s)`, one per window) the server's `GET /v1/ledger` shows,
the latest one, and the number of open questions and conflicts. "0 extraction commit(s)" means
extraction wrote nothing at all, which is different from extraction writing the wrong claims. The
API has no ingest summary field; the per-run entity, claim and skipped counts are in the server
log (`ingest finished`). The ledger needs a reviewer token (the primary token is the admin).
