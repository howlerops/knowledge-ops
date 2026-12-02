# 0037: What the first live run showed (real UI, real server, flagship model)

- **Wave:** 17
- **Crates:** `ko-answer`, `ko-chat`, `ko-packs`, `ko-api`; `apps/ui`; `evals/`
- **Depends on:** 0035, 0036; ADR 0009

## What happened

On 2026-12-02 the real UI, served by the real server, was driven in a browser against the
flagship model for the first time (`apps/ui/docs/live-flagship-ask.png`,
`live-flagship-follow-up.png`). An interview captured, among other things, that a customer
pays net 30, gets a 3 percent rebate past a threshold, and that the interviewee *feels*
deliveries are often a day late but has not measured it. The first question was answered
correctly with a personalised acknowledgement and citations. Five things were wrong:

1. **A question that only a view could answer came back "I couldn't answer that".** "How
   reliable are their deliveries?" was rewritten to "How often do shipments to Contoso
   arrive by the promised delivery deadline?" and the model said not answerable, although
   the graph held a relevant perception. Tribal knowledge is often exactly this kind of
   impression; refusing to surface it defeats the product. The right answer is "One
   account manager's impression is that deliveries are often a day late; this has not been
   measured."
2. **Citations were numbered 1 and 4.** The numbers are positions in the candidate list the
   model saw, not positions in what the reader sees.
3. **The thread title is the rewritten question cut at 80 characters mid-word** ("...receive
   a rebate under its"), replacing the person's own words.
4. **The tenant shows as "northwind"** (the slug) in the dev bootstrap.
5. From spec 0035's findings: **any open conflict in the tenant-wide summary is attached to
   every answer**, so an answer about one customer shows "People disagree about this" for
   an unrelated customer's conflict.

## Files you own

- `crates/answer/**`, `crates/chat/**`, `crates/packs/**`, `crates/api/**`, `apps/ui/**`,
  `evals/**`

## Changes

1. **Views are answers** (`ko-answer`). The compose prompt and logic treat perceptions as
   usable evidence: when the relevant statements are perceptions, answer with them
   attributed as someone's view and say plainly that it is an impression and whether
   anything measured exists. `answerable: false` is for when nothing relevant is recorded
   at all. The follow-up rewriter must keep the question's scope: do not narrow "how
   reliable" into "how often by the promised deadline". Confidence for an answer resting
   only on perceptions is capped at the "Low" band and the answer carries a flag
   (`basis: "views_only"`) that the UI shows as "Based on people's impressions, not
   measured facts".
2. **Citations are renumbered 1..n in the order they first appear in the answer text**, in
   the engine: the stored and streamed answer text and the citation list use the same
   display numbers. The UI needs no mapping.
3. **Thread titles**: the title is the person's own first message, not the rewritten
   question; cut at a word boundary within 60 characters with an ellipsis.
4. **Dev bootstrap** gives the tenant a display name: `KO_DEV_TENANT_NAME` if set, else the
   slug with the first letter capitalised.
5. **Conflicts on an answer are only those that involve a cited claim or the question's
   own subjects** (the entities in focus for this turn). A conflict that merely appears in
   a broader summary the answer loaded is not reported. Keep the leak rules: this narrows
   what is shown, it never widens it.
6. **UI**: show the `views_only` basis line under the answer in the existing callout style
   (neutral, not a warning); show the reason on an unanswered card in one plain sentence
   per reason kind ("Nothing recorded mentions this yet" / "What's recorded doesn't answer
   this" / ...).
7. **Evals**: add checks to the Northwind scenario for the perception case (the interview
   reply includes an unmeasured impression; a question about it must be `answered`, must
   cite a claim of kind perception, and its answer must mention that it is an impression),
   for citation numbering (the citation indexes in an answer are 1..n with no gaps), and
   for the unrelated-conflict case (an answer about a customer with no conflict lists no
   open conflicts while another customer has one). Update the self-test fake accordingly.

## Acceptance

- Offline tests for each change (scripted model), including: a perception-only answer is
  `Answered` with the `views_only` basis and low-band confidence; renumbering with gaps and
  repeated citations; title truncation at a word boundary and for a very long single word;
  conflict scoping (related conflict reported, unrelated one not) with the existing leak
  tests unchanged and passing.
- Both UI suites pass; `tsc` clean; the two new UI states have screenshots that you have
  looked at.
- Workspace fmt, clippy, tests (three demos) and `scripts/check.sh` green;
  `backends/omnigraph` builds and passes.
- Do not call a real model provider. The lead reruns the evals on the flagship model.

## Out of scope

Vector search, sign-in, deployment.
