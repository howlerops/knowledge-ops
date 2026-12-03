# ADR 0012: Search before asking the user to clarify

- **Status:** accepted
- **Date:** 2026-12-03

## Context

The answer engine's router classifies a message before anything is read. When it plans
`clarify`, the engine asks the user a clarifying question and stops; no search runs
(`crates/answer/AGENTS.md`, "Order"). The router sees the message and the thread, not the
tenant's knowledge.

On real models this refuses questions the records can answer. In the runs of 2026-12-03 on
the build with spec 0055, "What is the standard pallet warranty?" was met with "Which
pallet product or line do you mean?" in two of three runs of the small model, although the
tenant holds exactly one claim about a pallet warranty. The same happened to a German VAT
question and a fee question in the worker's runs. The router cannot know that only one
thing matches; only a search can.

## Decision

A `clarify` plan from the router is a proposal. The engine first runs the same seed search
it runs for a question (named entities, the router's phrases, the question's own words).

- If the search finds evidence the reader may see, the engine answers as for a question.
  The answer model may still decline, and the outcome is then `Unanswered` as today.
- If the search finds nothing, the engine asks the router's clarifying question.
- A message that points at something earlier without naming it ("which of the two?") is the
  router's job to rewrite from the thread; this decision does not change that.

The `Ack` is still the first step. The `Search` step now comes before a `Clarify` terminal
step.

## Consequences

- A clarify costs one search more. Searches are cheap next to a model call.
- A question that is truly ambiguous but matches something gets an answer about what
  matched instead of a question back. The answer cites what it used, so the user can see
  which reading was taken and ask again.
- Step-order tests that expect `Clarify` with no `Search` before it change.
