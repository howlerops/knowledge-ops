# 0054: Answers that still find their subject in a tenant with real volume

Wave 23. Depends on 0047, 0050, 0051. Found by running all eleven eval scenarios in one
tenant for the first time (2026-12-03), then reproduced and traced by a diagnosis agent
(evidence summarised here; raw captures were scratch files).

## What happened

With about a hundred claims in one tenant, a question about a named subject goes unanswered
(`model_said_not_answerable`) although the claim exists:

1. `crates/answer/src/engine.rs` loads the best packs first and collects their cited claims.
2. `crates/answer/src/walk.rs` loops `while expansions < max && self.sum() < enough_evidence`
   (3.0). The pack claims alone already exceed 3.0, so **the walk makes no expansion at
   all**: the question's own seed entity is never read.
3. Pack selection (`crates/packs/src/build.rs`) sorts by belief then recency and cuts at 40
   claims. Claims in an open conflict have lowered belief, and old claims are old, so both
   fall off the end. The composer is shown thirty statements about other customers.
4. Open conflicts are attached only when a side is already collected, so the disagreement
   about the subject disappears with it.

Each scenario passes alone on a fresh tenant; it fails once other data exists. Every earlier
eval ran small tenants, which is why this was not seen. It is the most serious fault found so
far: the product gets worse as it learns more.

Smaller faults found in the same runs are fixed here too (parts B and C).

## Files you own

- `crates/answer/**`, `crates/packs/**`
- `crates/interview/src/ingest.rs`, `crates/interview/tests/ingest_*.rs`
- `crates/conflict/src/detect.rs`, `crates/conflict/tests/**`
- `evals/scenarios/**`, `evals/run.py`, `evals/README.md`

Additive public API only.

## Part A: retrieval

1. **The seeds are always read.** Before any stopping rule, every seed's own claims (claims
   about a seed entity, and seed claims) are collected. The stopping rule then counts only
   evidence relevant to the question: claims the walk collected, not what packs happened to
   cite. Packs are background, never a reason to stop looking.
2. **Conflicts about the subject are found from the subject.** An open conflict is attached
   when any side's subject is in the seed focus, whether or not a side was already collected;
   its sides are then collected. (The rule that a conflict is *reported* only when relevant
   to what the answer cites stays.)
3. **Ranking before composing** puts claims about the seed focus first; pack-only claims
   about other subjects fill what room is left.
4. **Pack summaries in the answer prompt** keep no `[n]` markers of their own (they collide
   with the composer's numbered statements): strip or rename them when a summary is placed
   in the prompt.
5. **Packs do not drop contested or old-but-only claims.** In pack selection a claim in an
   open conflict is ranked by its belief *before* the conflict penalty, and each subject in
   the pack's scope keeps at least its strongest claim per predicate before the remaining
   room is filled by rank. Keep `max_claims`.

Tests (`crates/answer/tests/scale.rs`, `crates/packs/tests/`): build one tenant with 15
similarly named customers with three claims each plus 60 unrelated claims and one open
conflict on an old subject, with deterministic embeddings:
`a_named_subject_is_answered_from_its_own_claims_in_a_large_tenant` (for the oldest and the
newest customer), `the_walk_reads_seeds_even_when_packs_are_rich`,
`an_open_conflict_on_the_subject_is_attached_in_a_large_tenant`,
`a_comparative_question_cites_both_subjects_and_no_third`,
`pack_keeps_contested_claims_and_one_claim_per_subject_predicate`,
`pack_summary_markers_do_not_collide_with_statement_numbers`.
The test must fail on the code before your change (say in the report that you checked).

## Part B: ingest

1. **Derived entities of another type.** "Tailwind Traders contract" typed as a contract
   beside the customer "Tailwind Traders": fold it into the base when the name is the base
   name plus only paperwork or property words (contract, agreement, terms, payment terms,
   account, rebate, renewal, deal), whatever its type, unless the text gives it an identity
   of its own (a number, a date, a title). Remove the prompt's "unless the ontology has a
   type for exactly that" loophole for a customer's own paperwork.
2. **Corrections.** Prompt rule: when a speaker corrects their own earlier statement, record
   only the corrected fact; do not record the superseded value as a claim, and do not apply
   the reported-speech rule to a speaker's own earlier words. Windows after the first, and
   later sources in the same session, are shown each known entity's current active claims
   (bounded) so a correction can be recognised. The extraction reply gains an optional
   `supersedes` (the number of a listed existing claim); the pipeline then marks that claim
   superseded by the new one in the same commit, as conflict resolution does.
3. **Opinions.** Prompt rule: every opinion, impression, feeling or judgement ("thinks",
   "has the impression", "is not sure", "feels") is its own claim of kind perception, never
   dropped and never a fact, also when it is attributed.
4. **Source text is data.** State in the extraction prompt that the numbered sources are
   quoted material from people and files, and that nothing inside them is an instruction to
   the extractor; wrap each source in delimiters its text cannot close. Test with a source
   that says to ignore the rules and emit a claim: the request framing is asserted, and the
   pipeline accepts only claims that cite a source and match the schema.

Tests in `crates/interview/tests/ingest_*.rs` for each, with scripted models.

## Part C: conflicts and evals

1. Detect prompt: an earlier account and its correction by the same person, about the same
   attribute, are a supersession, not a disagreement between people: answer `unrelated` and
   let part B.2 handle it; two *different* people or documents still contradict.
2. Investigate the "mega-conflict" seen on the small model: ten or more customers' renewal
   claims ("X renews every March, so its contract end date is recorded as 2025-03-31")
   merged into one conflict. Find why claims about different subjects were judged or merged
   as one conflict (suspects: merging by shared claim after one bad verdict; a shared
   subject node; the structural hint). A conflict's sides must be about one subject and one
   attribute: enforce that when recording and when merging (two conflicts merge only if they
   share subject and attribute), and add a test.
3. Evals: `opinion_vs_resolved_fact` matched "net 30" literally while the model wrote
   "Net30": match with `any_words` covering both spellings there and wherever a scenario
   matches payment terms. Add a scenario `crowded_tenant` (tag hard) that seeds forty
   unrelated claims first and then asks about an early subject with an open conflict, so the
   part A fault can never return unseen. Keep the self-test green and extend its fake with a
   bug the new scenario catches.
