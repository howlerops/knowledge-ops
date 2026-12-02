# ADR 0009: The most capable model is the default for every job

- **Status:** accepted 2026-12-02 by the owner ("we should 100% use the best model for the
  jobs at all times")
- **Date:** 2026-12-02

## Context

The engine calls a model for routing, interviewing, extraction, conflict checks, summaries,
answers, ontology proposals, memory and skills. The first implementation defaulted to a
mid-tier model, and the first eval runs used a small one to keep cost down.

Eval evidence, as it stood when this was decided and as it stands now:

- When decided, on the first 22-check suite: the small model scored 22/22, 22/22, 20/22 and
  the flagship 22/22 three times. The small model's two misses were router judgement errors.
- Since then the suite grew to 33 checks and three models were run three times each on the
  current code (`evals/MODELS.md`): all three score between 98% and 100%, and their
  differences (one or two checks out of 99) are within what three runs can distinguish.
  **This suite no longer separates the models.** Two apparent model failures along the way
  were traced to a flawed eval question and to a rule of ours
  (`evals/results/superseded/README.md`), not to the models.

So the evals do not currently prove the strongest model is better for this product. The
decision below is the owner's policy, taken because wrong answers and missed knowledge cost a
customer far more than tokens, and because our scenarios are short and simple compared with
real use. It should be tested, not assumed: the eval suite needs harder scenarios (long
interviews, many entities, ambiguous follow-ups, conflicting sources, larger graphs) before
it can show where a stronger model earns its cost.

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

A cheaper model per purpose (router and memory on a small model): rejected by the owner.
On the current evidence a cheaper model would pass our suite at a quarter of the time per
run, so this alternative should be revisited if harder evals keep showing no difference.
