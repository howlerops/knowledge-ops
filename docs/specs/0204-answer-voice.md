# 0204 (code): answers have a voice: short, broken up, clear

- **Wave:** 111
- **Crates:** `ko-answer`
- **Depends on:** 0198

## Files you own

`crates/answer/**`, `docs/evals/0204-answer-voice.md`, `evals/0204-voice/**`.

## Why

The owner asked "What do we know about our competitors?" on the live app and got one
unbroken paragraph of some 300 words with eighteen citation marks
(`docs/feedback/2026-12-11-phone/1.png`). Their words: "For the chat we need to have a
'voice' for responding that properly breaks up text, is clear and concise".

## What to build

1. A written voice for composed answers, in the system prompt in `compose.rs` (and any
   other prompt in this crate that writes text a person reads, such as follow-ups):
   - The answer to the question comes first, in one or two sentences.
   - Then only what supports it. Default length is short (aim under 120 words); longer
     only when the question asks for a list, a comparison or "everything".
   - More than one subject, option or step: a short bulleted list, or a `###` heading a
     subject when each needs several points. A comparison across the same attributes: a
     small table. One fact: one sentence, no list.
   - Bold only for the name that starts a bullet. No preamble ("Based on the
     information…"), no closing summary, no offers of more help.
   - Plain words, the company's own terms, numbers with units, dates as written in the
     source. Opinions and unmeasured claims are marked as such in a few words.
   - Citations stay exactly as now (`[n]` after the sentence or bullet they support);
     at most two marks in a row; nothing may be stated without one where a source exists.
   - What is not known is said in one line; disagreements are left to the callout the
     app already shows and are not retold at length.
   The output is Markdown; the app renders it (spec 0198). Check that renumbering,
   marker stripping, streaming (`sink.rs`) and the "behind" view still work when the
   text has headings, bullets and tables, and fix what does not.
2. A deterministic check in this crate (used by tests and the eval, not at run time):
   given an answer, report word count, longest paragraph in words, whether it opens with
   a banned preamble, citation marks per sentence, and whether list/heading/table
   Markdown is well formed.
3. An eval with a real model through the crate's existing provider path (Z.ai and
   OpenAI are reachable through the session proxy; give tools a dummy key where they
   insist; never print or look for key values): at least 12 questions of different
   shapes (single fact, list, comparison, how-to, "everything about X", unknown) over a
   fixed context, old prompt against new, at most 150 model calls in total. Report per
   question the measures from item 2 and whether every cited number is right, in
   `docs/evals/0204-answer-voice.md`, with two full before/after answers quoted.
   Unit tests stay offline with the recorded/mock provider.

## Acceptance

`cargo fmt -p ko-answer`, `cargo clippy -p ko-answer --all-targets -- -D warnings`,
`cargo test -p ko-answer` (with `KO_TEST_DATABASE_URL` if the crate's tests use it), the
eval report, `scripts/adlc lane 0204 --owned-only`. If a change is needed in another
crate (for example `ko-chat` or `ko-api` passing a setting), do not make it: report it.
