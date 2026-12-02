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
