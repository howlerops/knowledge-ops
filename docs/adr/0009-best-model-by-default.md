# ADR 0009: The most capable model is the default for every job

- **Status:** accepted 2026-12-02 by the owner ("we should 100% use the best model for the
  jobs at all times")
- **Date:** 2026-12-02

## Context

The engine calls a model for routing, interviewing, extraction, conflict checks, summaries,
answers, ontology proposals, memory and skills. The first implementation defaulted to a
mid-tier model, and the first eval runs used a small one to keep cost down.

Eval evidence (`evals/RESULTS.md`, 22 checks per run, same code):

| Model tier | Runs | Result |
|---|---|---|
| Small (OpenAI gpt-5.4-mini) | 3, after the resilience work | 22/22, 22/22, 20/22 |
| Flagship (OpenAI gpt-6.2-astra) | see RESULTS.md | first run 22/22 |

The small model's remaining failures were judgement errors in the router (a follow-up not
rewritten, a preference answered as a question): the kind of error a stronger model makes
less often. Wrong answers and missed knowledge cost the customer far more than tokens.

## Decision

1. Every model purpose uses the provider's most capable generally available model by
   default. There is no cheaper tier for "easy" purposes unless an eval shows the cheaper
   model is at least as good on that purpose.
2. Defaults: Anthropic `claude-fable-5-2`; for the OpenAI-compatible provider there is no
   default and the operator names the model (the flagship at the time of writing is
   `gpt-6.2-astra`). Model ids change: the default is reviewed whenever a provider ships a
   new top model, and the review is an eval run, not a guess.
3. Cost is controlled by doing less work, not worse work: packs so answers need less
   retrieval, skipping unchanged summaries, retry limits, and metering per tenant.
4. Evals run on the model the product will ship with. A result on a cheaper model is
   recorded as such and never used to claim the product works.

## Consequences

- Higher cost and latency per call (the flagship eval run took about six minutes for three
  scenarios, against about two for the small model). Accuracy over speed was already the
  owner's choice (plan section 6.1); the acknowledgement-and-steps stream exists for this.
- Regulated tenants still need a provider under agreement or a self-hosted model
  (plan section 7); "best available to that tenant" applies there.
- The Claude default has not been evaluated yet: no Anthropic key can be used from the
  build environment. The first Claude eval run needs a session with `ANTHROPIC_API_KEY` set.

## Alternatives considered

A cheaper model per purpose (router and memory on a small model): rejected by the owner;
the router is exactly where the small model's errors appeared.
