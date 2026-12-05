# 0047: What the hard evals found: long replies lost, disagreements mis-detected

- **Wave:** 20
- **Crates:** part A `ko-models`, `ko-conflict`; part B `ko-interview` (ingest), `evals/`
- **Depends on:** 0036, 0042 (index), 0045; part B also 0039 (it edits the same file)

## What happened

First runs of the hard scenarios (2026-12-03, `evals/results/`), small OpenAI model and
Z.ai `glm-5.4`:

1. **A long reply lost everything, on both models.** One interview reply describing fifteen
   customers produced no entities and no claims; on Z.ai the ingest job failed three times
   and was dead-lettered. Extraction asks for at most 4096 output tokens
   (`crates/interview/src/ingest.rs`); the structured result for fifteen customers does not
   fit, the JSON is cut off, and the whole extraction is thrown away. Nothing reports
   truncation: providers signal it (`finish_reason: "length"`, Anthropic
   `stop_reason: "max_tokens"`) and we ignore the signal. Reasoning models also spend part
   of the same budget on thinking, so the cap is tighter than it looks.
2. **False disagreements.** "Zenith Logistics has payment terms of net 30" was put in
   conflict with "Zenith Logistics pays an annual platform fee of 12,000 euros", and a
   current contract with the one before it. The structural rule (same subject, same
   predicate, different object) fires when the model uses one generic predicate for
   unrelated facts. Each false conflict also puts a bogus follow-up question on the agenda.
3. **A real three-way disagreement was missed** (Z.ai): three people gave three payment
   terms for one customer, phrased around different subjects ("Initech holds a signed
   contract with net 30", "Tom says Initech's terms are net 60"). Candidates for the model
   check come only from claims with the identical subject plus eight lexical neighbours.
4. **Related disagreements are not merged.** When three claims disagree pairwise they should
   be one conflict with three sides; the evals saw pairs.
5. **Derived objects become entities**: "Meridian Foods payment terms" was created as an
   entity next to "Meridian Foods".

6. **Reported speech hides disagreements** (flagship run). One person relayed three other
   people's values for a customer's payment terms. Extraction produced "Maria from finance
   reports that the contract specifies net 30" and "Tom from sales said net 60": both
   literally true, so no conflict was opened. The underlying facts contradict.
7. **The flagship timed out on the fifteen-customer reply** (over 400 s for one extraction
   request): a single huge request is also a latency problem, which windows address.

## Part A: `ko-models` and `ko-conflict` (can start now)

**Files:** `crates/models/**`, `crates/conflict/**`.

`ko-models`
- `ModelError::Truncated { purpose, max_tokens }`: returned by every provider when the reply
  was cut off by the output limit (OpenAI-compatible `finish_reason == "length"`; Anthropic
  `stop_reason == "max_tokens"`), instead of handing back partial text or failing later as
  invalid JSON. `ResilientChat` does **not** retry it (the same request would truncate
  again); it logs one `warn` with the purpose and limit. `MockChat` can script it
  (`push_truncated`). Add the match arms other crates need mechanically and list them.
- `ChatResponse` records `finish: Finish { Stop, Length, Other }` for callers that want it.

`ko-conflict`
- The structural rule becomes a **candidate generator**, not a verdict, whenever a model is
  available (`use_model`): structurally matching pairs go to the model with the other
  candidates and are recorded only if it says `contradicts`. With `use_model == false`
  behaviour is unchanged (deterministic tests and offline use).
- The model prompt states the test plainly: two statements contradict only if they cannot
  both be true about the same thing at the same time; different attributes of one entity,
  different time periods ("current" versus "previous"), and a fact plus an opinion about it
  do not contradict. Give two worked examples of each kind.
- Wider candidates for each new claim, deduplicated, capped at `neighbours` (raise the
  default to 12): claims with the same subject; claims whose subject is a node directly
  linked to the new claim's subject by any edge (a customer and its contract); claims whose
  statement mentions the subject's `name`; lexical neighbours; and, when an embedding index
  is supplied (`ConflictEngine::with_index(Arc<dyn EmbeddingIndex>, Arc<dyn Embedder>)`),
  the nearest claims by meaning. Every candidate is read as the system (detection is a
  system job) and labelled, as today.
- **Merging.** When a new contradiction involves a claim that is already in an open
  conflict, the new claim joins that conflict (already the rule) **and** if the two claims
  are in two different open conflicts, the conflicts are merged into the older one (claims
  unioned, labels and scopes unioned, the newer conflict removed, its follow-up question
  dropped). So three mutually contradicting claims end as one conflict with three claims.
- Tests: truncation per provider (in-process fakes) and non-retry; the two false-conflict
  cases from the eval (model says unrelated: no conflict, no question); a structurally
  matching pair the model rejects; a contradiction across linked subjects found through the
  wider candidates; index-supplied candidate; three-way merge to one conflict in any arrival
  order; `use_model == false` unchanged; idempotence still holds.

## Part B: `ko-interview` ingest and `evals/` (after spec 0039 lands)

**Files:** `crates/interview/src/ingest.rs`, `crates/interview/tests/ingest_*.rs`,
`evals/scenarios/**`, `evals/run.py`, `evals/README.md`.

- **Windows.** Extraction no longer sends all sources in one request. Each source's text is
  split into windows of at most about 1,800 characters on paragraph then sentence
  boundaries (reuse `ko_connectors::chunk` only if the layering allows; otherwise a local
  equivalent), and windows are extracted one request each (sequentially, in order).
  Entities are resolved by name across windows through the existing reuse-by-name rule, so
  a customer mentioned in two windows is one node. Each request also carries the names and
  types of entities already resolved in this run ("already known: ...") so the model refers
  to them instead of inventing variants.
- **Budget.** `max_tokens` 8,000 per window. On `ModelError::Truncated` the window is split
  in half and each half retried (down to a single sentence; a single sentence that still
  truncates is recorded in `skipped` and the run continues).
- **Partial progress is kept.** Each window commits on its own, so a failure in window 9
  does not discard windows 1 to 8; the job can be retried and, being idempotent
  (duplicate claims become corroboration, entities are reused), converges.
- **No derived entities.** The prompt forbids creating an entity whose name is another
  entity's name plus a property or document word ("X payment terms", "X contract") unless
  the ontology has a type for exactly that; such facts are claims about X. In code: a
  proposed entity whose name starts with an existing or co-proposed entity's name followed
  by more words, and whose type is the same as that entity's or is `Topic`, is dropped and
  its claims are re-pointed to the base entity, with a `skipped` note.
- **Reported speech.** The extraction prompt requires: when a source relays what someone
  else said or what a document states, record the underlying fact as a claim about the
  entity (subject, predicate and object as for any fact) with the attribution kept in the
  statement ("Initech's payment terms are net 60, according to Tom from sales, citing the
  price list"). Do not make the act of saying the claim. `asserted_by` stays the source's
  author (the person who relayed it). Two relayed values therefore land as two fact claims
  with the same subject and predicate, which conflict detection can compare.
- The conflict prompt gains the matching rule (part A): judge the underlying claims, not
  the act of saying.
- Tests (scripted model): a 15-entity reply spread over several windows yields all 15
  entities and their claims; an entity mentioned in two windows is one node; a truncated
  window is split and both halves land; a window that fails after earlier windows committed
  leaves those in place and a retry completes without duplicates; the derived-entity rule.
- **Evals** (flaws in the scenarios, found by reading failure details):
  - `conflicting_sources_three_way` expects a hedged opinion ("Priya thinks it is net 45")
    to be a side of the conflict and to stop being cited after resolution. By design an
    opinion never conflicts with a fact. Make the third source a plain statement so all
    three are facts, and add a separate check that an attributed *opinion* contradicting a
    resolved fact is cited only as a view.
  - The duplicate-entity checks count by name prefix across all types; restrict them to
    the customer type so a legitimately separate contract entity is not a duplicate.
  - Record the server's ingest summary in failure details where a claim check fails
    (entities, claims, skipped counts from `/v1/ledger` messages or a new field if one
    exists), so "extraction produced nothing" is visible at a glance.

## Acceptance

Per part: fmt, clippy `-D warnings`, the crates' tests; then the workspace (three demos),
`scripts/check.sh`, `backends/omnigraph`. No real provider is called by either agent; the
lead reruns the hard evals.

## Out of scope

Parallel window extraction, a different conflict model, prompt changes outside these two
places.
