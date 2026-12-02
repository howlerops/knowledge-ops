# ko-answer

Router, acknowledgement, traversal and cited answer assembly.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-answer
    cargo clippy -p ko-answer --all-targets -- -D warnings

## Invariants

- Spec: `docs/specs/0016-answer.md`. Entry point: `AnswerEngine::ask`.
- The only reads before the router are the asker's own Person name (through the view) and the
  ontology (schema only, loaded with a system ctx derived from the asker's). After the router
  every read uses the one `Graph::view(ctx, main)` created at the start: search, packs
  (`best_pack(view, ..)`), claims, sources, conflicts. Never add a read that bypasses the view;
  nothing the view did not return may reach a model, a step or the outcome.
- Order: one `Ack` (before any search or pack load), then `Tool` steps each emitted before
  that tool's work (Search, LoadPack per pack found, WalkGraph, CheckConflicts, Compose only
  when there are candidates), then exactly one terminal step equal to the `Outcome`.
- Router failure or an empty ack never fails the request: default ack and the question's own
  words (3+ chars) as search terms. Clarify needs plan `clarify` and a non-empty question.
- Walk (`walk.rs`): best-first on relevance*probability, only Active claims are collected;
  pack-cited claims count towards `enough_evidence`.
- `ask_read_only` (spec 0023) is `ask` without the write: nothing is queued and
  `Outcome::Unanswered.question` / `Step::Unanswered.question` is `None` (`Some` from `ask`).
  Skills use it.
- Queueing an unanswered question (`ask` only) is the only write: a `Question` (Open, priority 0.6) on
  `main` as the system, scoped to the asker's PersonProfile scope, deduplicated by text
  against Open/Asked questions.
- Tests script the model with a `MockChat` handler keyed on `request.purpose` and assert on
  `MockChat::requests()`.
