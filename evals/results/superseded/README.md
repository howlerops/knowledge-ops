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
