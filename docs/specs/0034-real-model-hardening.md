# 0034: Hardening from the first real-model run, and an eval harness

- **Wave:** 14
- **Crates:** `ko-ontology`, `ko-interview` (ingest), `ko-answer`, `ko-chat`, `ko-packs`, `ko-api`,
  `ko-worker`; new top-level `evals/`
- **Depends on:** 0033

## What happened

On 2026-12-02 the dev server was run against a real model (an OpenAI model through the
OpenAI-compatible provider) for the first time. Every earlier test scripts the model's
replies, so prompt quality and tolerance of real output had never been exercised. Results:

| Step | Result |
|---|---|
| Ontology proposal from a goals transcript | Worked: four sensible types |
| Interviewer | Worked: relevant follow-up, stopped when told that was all |
| Follow-up rewriting in a thread | Worked: "and what about their rebate?" became "What is the rebate for the Contoso contract?" |
| Personal memory extraction | Worked: two correct memories |
| **Extraction** | **Failed completely.** The model returned three correct claims; all were discarded |
| Router on the first question | Fell back to the default acknowledgement (the router call failed or was unusable; nothing was logged) |
| A stated preference ("I run renewals..., keep answers short") | Treated as a question, answered "I could not find...", queued for an interview, and offered as company knowledge |
| `/v1/search` | Returned Turn, Interview and ontology nodes among results |

Evidence for the extraction failure (worker log, reasons only):

```
entity "Contoso" (Customer): prop Customer.contract_renewal_date is not of kind date; unknown prop Customer.name
claim "Contoso has payment terms of net 30.": subject "c1" does not resolve to an entity
claim "Contoso gets a 3 percent rebate once they pass 30,000 dollars a quarter.": subject "c1" does not resolve to an entity
claim "Contoso's contract renews every January.": subject "c1" does not resolve to an entity
```

Two causes: ingest adds a `name` prop to every entity but ontology validation rejects any
prop the type does not define, so **no entity can ever be created unless the generated type
happens to define `name`**; and one imperfect property ("every January" is not a date)
rejects the whole entity, which then takes every claim about it down with it.

Already fixed by the lead in the same session: HTTP clients trust the system certificate
store; the OpenAI token-limit parameter; skipped extraction reasons are logged.

## Files you own

- `crates/ontology/**`, `crates/interview/src/ingest.rs` and `tests/ingest_*.rs`,
  `crates/answer/**`, `crates/chat/**`, `crates/packs/**`, `crates/api/**`,
  `crates/worker/**`, `evals/**`
- Mechanical edits elsewhere only to keep the workspace compiling; list them.

## Changes

**A. Extraction must not throw away good knowledge**

1. `name` is a built-in property of every domain entity. `Ontology::validate_node` accepts a
   string `name` on any domain type, `describe()` states it, `check()` reports a type that
   defines its own `name` prop with a non-text kind as an issue, and the ontology proposal
   prompt tells the model not to define `name`.
2. Entity creation in ingest is tolerant: each proposed prop is validated individually; a
   prop that is unknown or of the wrong kind is **dropped with a skipped note**, and the
   entity is still created with its `name` and its valid props. Missing required props do
   not block creation.
3. For each required prop a new entity lacks, and each dropped prop that held a value,
   ingest creates a Question ("What is the contract renewal date for Contoso?") targeted at
   the entity, deduplicated as usual. A gap becomes something to ask, not a reason to fail.
4. A claim whose subject does not resolve to an entity is no longer dropped when the claim
   is otherwise well formed: its subject becomes a **Topic**: a node of built-in type
   `Topic` with `name` = the model's subject label (reused by name like any entity).
   `Topic` is always a valid domain type and appears in `describe()` as "use only when no
   defined type fits".
5. Date-kind props accept RFC 3339 dates and plain `YYYY-MM-DD`.
6. Ontology proposals: relations must connect domain types or `Person`; a relation whose
   end is another kernel type (`Source`, `Document`, ...) is an issue in `check()`. The
   first real proposal contained `delivered_by_depot: DeliveryPerformance -> Source`.

**B. Classifying what people say**

7. Router prompt and handling for intents (`ko-answer`), with these rules stated in the
   system prompt and enforced in code where possible:
   - a message that tells the assistant about **the person themselves or how they want
     answers** is `preference`; it is never answered as a question, never queued, and never
     produces a capture offer (memory extraction handles it);
   - a message that states or corrects a fact about **the company, its customers, products
     or processes** is `statement` or `correction` and may produce a capture offer;
   - `standalone_question` must be empty when the message asks nothing;
   - code guard: when the intent is `preference`, `statement` or `correction` and the
     message contains no question (no `?` and no interrogative opening word in the
     standalone question), treat it as noted-only even if the model filled
     `standalone_question`.
8. `ko-chat`: no `CaptureProposal` for `Intent::Preference`. Capture text is the stated
   fact only, not the whole message, when the router isolated it.
9. The `noted` terminal event gains `kind`: `"preference"` or `"knowledge"`, so the UI can
   say "I'll remember that" versus offering to save, without polling.
10. Every model call that fails or is unusable and is then worked around (router fallback,
    summary failure, memory extraction failure) logs one `warn` line with the purpose and
    the error kind, never content.

**C. Search and visibility**

11. `/v1/search` and the MCP `search` tool return knowledge only: domain entities, Topics,
    Claims, Documents, People. Not turns, threads, memories, interviews, sources, questions,
    packs, skills runs, or ontology definitions.
12. Fix the over-hiding found in 0033: a turn's labels come from the labels of the **claims
    it cited and the conflicts it reported**, plus the claims actually present in the
    summaries it was given, not from the clearance profile of the pack it loaded. A cleared
    person's answer that cites only unrestricted claims must be readable by an uncleared
    viewer of the shared thread. Keep the stricter rules about restricted history and
    private scopes from 0032. Add the test that 0033's demo had to work around: an admin
    owner, a member viewer, an answer citing only public claims via a pack built for the
    confidential profile: the viewer reads it.
13. A code filter on memory extraction output, in addition to the prompt: reject a memory
    whose text matches patterns for credentials (key or token shapes, "password"), and a
    short deny-list of sensitive categories (health conditions, religion, sexual
    orientation, political views, union membership, immigration status); log the rejection
    kind only.
14. `dev_bootstrap` gives the admin a display name from the local part of the email with
    the first letter capitalised ("Lea", not "lea").

**D. Eval harness (`evals/`)**

15. A small crate-less harness: `evals/run.py` (Python standard library) drives a running
    server over HTTP through scenario files (`evals/scenarios/*.json`): provision is assumed
    (dev bootstrap), then each scenario lists steps (propose and merge an ontology,
    interview replies, questions in a thread, statements) and **checks** on the results:
    a claim containing given words exists; an answer cites a claim containing given words;
    a follow-up's `standalone_question` mentions an entity; a preference produced a memory
    and no capture offer and no queued question; a company statement produced a capture
    offer; an unanswerable question is `unanswered`. It prints a table and exits non-zero if
    any check fails.
16. Seed it with the scenario from this spec's "What happened" (Northwind and Contoso) and
    two more of your own design (a contradiction between two people; a multilingual reply).
17. `evals/README.md`: how to start the server with a provider and run the evals; that they
    cost real model calls and are not part of `scripts/check.sh`; and a results log
    (`evals/RESULTS.md`) with the date, provider, model and pass/fail per check.
18. `evals/run.py --self-test` runs the harness against a tiny built-in fake server so its
    own logic is covered offline by `scripts/check.sh` (add that one step).

## Acceptance

- Offline tests (scripted model), named after the change: for A, a test whose scripted
  extraction reply is the **exact** shape the real model returned (an entity with a `name`,
  one bad date prop, three claims referring to it) asserting three claims are created;
  tests for Topic fallback, per-prop tolerance, gap questions, date forms, relation ends.
  For B, the preference message from the run asserting: outcome `Noted` with kind
  `preference`, no Question queued, no capture; and a company statement asserting a capture
  offer. For C, the search filter, the over-hiding test, the memory filter.
- Workspace: fmt, clippy `-D warnings`, `cargo test --workspace --no-fail-fast` green
  including the three demo tests; `scripts/check.sh` passes; backends/omnigraph still
  builds and passes.
- **Do not run the evals against a real provider yourself** (it spends the owner's money and
  the lead will run them). Deliver the harness, its self-test, and the scenarios.

## Out of scope

Serving the UI, the UI itself (spec 0035), vector search, prompt tuning beyond the rules
above.
