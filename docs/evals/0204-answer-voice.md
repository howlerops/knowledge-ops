# 0204: answers have a voice

Question: does a written voice in the composer's prompt make answers short, broken up and clear
without costing accuracy, and where does it still fall short?

## Method

- Model: `glm-5.4` on Z.ai (`https://api.z.ai/api/coding/paas/v4`, thinking off), through the crate's own
  `OpenAiCompatChat` (the provider path the server uses). A placeholder key; the session proxy adds the credential.
- Harness: `crates/answer/tests/voice_eval.rs` (`#[ignore]`, run by hand; unit tests stay offline). Fixture:
  `evals/0204-voice/context.json` (five companies, 37 statements, one open conflict: two uptime figures) and
  `evals/0204-voice/questions.json` (15 questions: single fact x3, list x2, comparison x2, how-to x2,
  everything x2, opinion, disagreement, unknown x2). Every question goes through the whole engine
  (`ask_read_only`: router call, then compose call), so the numbers are those of the real path.
- Old prompt: the composer's system prompt before this spec (`evals/0204-voice/old_system.txt`), swapped in
  for the answer call. New prompt: the current one (`compose::SYSTEM` + `VOICE`). Router and everything else
  are identical.
- Measures: `ko_answer::check_voice` (deterministic): words, longest paragraph in words (a bullet is its own
  paragraph; tables and headings are skipped), banned preamble, citation numbers per sentence/bullet/row and in
  a row, bold that is not the name starting a bullet, list/heading/table counts and whether the Markdown is
  well formed. "Numbers right": every figure in the answer (marks and list numbers excluded) occurs in the
  question or in a statement the answer cites, and every figure the question must produce (`expect`) is there.
  This is a mechanical check; it does not catch a figure attached to the wrong thing.
- Calls: 148 of the 150 allowed, counted by the harness (which refuses past a cap): 28 for three trial runs
  while the text was being written, 30 for the old prompt (15 questions x 2 calls), and 30 for each of three
  full runs of the new prompt (the first two superseded, kept in `results-earlier-prompts.json`; the third is
  the final text and the one tabled). One run per question and prompt: a difference of one question is not a
  finding.
- Raw results: `evals/0204-voice/results.json` (old: run 1; new: final text). `table.py` prints the table.

## Results (old prompt against the final new prompt)

Columns: words, longest paragraph (words), banned preamble, structure (b bullets, h headings, t table), citation
numbers per sentence / in a row, bold that is not a bullet's name, every cited number right.

| Q | Shape | Old: words | longest para | preamble | structure | marks/sentence / in a row | stray bold | numbers right | New: words | longest para | preamble | structure | marks | stray bold | numbers right |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| q01 | single_fact | 11 | 11 | no | none | 1/1 | 0 | yes | 11 | 11 | no | none | 1/1 | 0 | yes |
| q02 | single_fact | 38 | 38 | no | none | 1/1 | 0 | yes | 33 | 33 | no | none | 1/1 | 0 | yes |
| q03 | single_fact | 8 | 8 | no | none | 1/1 | 0 | yes | 8 | 8 | no | none | 1/1 | 0 | yes |
| q04 | list | 14 | 14 | no | none | 0/0 | 0 | n/a | 71 | 19 | no | 4b | 3/3 | 0 | yes |
| q05 | list | 74 | 74 | no | none | 3/2 | 0 | yes | 84 | 28 | no | 3b | 1/1 | 0 | yes |
| q06 | comparison | 108 | 108 | no | none | 4/1 | 0 | yes | 67 | 13 | no | 2b+1t | 2/1 | 0 | yes |
| q07 | comparison | 80 | 80 | no | none | 4/1 | 0 | yes | 57 | 26 | no | 2b | 2/2 | 1 | yes |
| q08 | how_to | 36 | 36 | no | none | 1/1 | 0 | yes | 39 | 23 | no | 1b | 1/1 | 0 | yes |
| q09 | how_to | 39 | 39 | no | none | 1/1 | 0 | yes | 45 | 18 | no | 2b | 1/1 | 0 | yes |
| q10 | everything | 257 | 128 | no | none | 4/1 | 3 | yes | 209 | 15 | no | 19b+4h | 2/2 | 0 | yes |
| q11 | everything | 125 | 125 | no | none | 2/1 | 0 | yes | 116 | 21 | no | 7b | 2/2 | 0 | yes |
| q12 | opinion | 52 | 52 | no | none | 1/1 | 0 | yes | 22 | 22 | no | none | 1/1 | 0 | yes |
| q13 | disagreement | 70 | 70 | no | none | 1/1 | 0 | yes | 31 | 17 | no | none | 2/1 | 0 | yes |
| q14 | unknown | 14 | 14 | no | none | 0/0 | 0 | n/a | 14 | 14 | no | none | 0/0 | 0 | n/a |
| q15 | unknown | 14 | 14 | no | none | 0/0 | 0 | n/a | 14 | 14 | no | none | 0/0 | 0 | n/a |

old: answered 12/15, mean words 75, max words 257, longest paragraph max 128, preambles 0, closings 0, with structure 0, numbers wrong 0, malformed 0, stray bold 3, marks/sentence max 4, in a row max 2, over 120 words 2

new: answered 13/15, mean words 61, max words 209, longest paragraph max 33, preambles 0, closings 0, with structure 8, numbers wrong 0, malformed 0, stray bold 1, marks/sentence max 3, in a row max 3, over 120 words 1


Summary (answered questions only, 12 old, 13 new):

| | Old | New |
|---|---|---|
| Mean words | 75 | 61 |
| Longest answer | 257 | 209 |
| Longest paragraph, worst case | 128 | 33 |
| Answers with a list, heading or table | 0 of 12 | 8 of 13 |
| Preambles, closings | 0 | 0 |
| Wrong numbers | 0 | 0 |
| Malformed Markdown | 0 | 0 |
| Over 120 words | 2 | 1 |

(The mean is lower mostly because the comparison, how-to, opinion and disagreement answers got shorter; the
single facts did not change. q04 answered under the new prompt and not under the old, which adds words to
the new mean.)

## Where the new voice did worse or did not do what it was told

- **Citation runs.** The old prompt never put more than two numbers in a row; the new one did on q04
  (`[1][2][3]`, three) although the text forbids it. Per-sentence maximum went 4 to 3.
- **Everything about X (q10).** 209 words, 19 bullets, against "about 150 words, at most four bullets for a
  subject": Northbeam got eight. It is broken up and every line is one fact, but it is not short. Across
  the three new runs of q10 the length was 210, 200 and 209 words: the model does not hold to the cap
  (the trial runs with other texts gave 249, 227 and 160).
- **q04 "Who are our competitors?" and the unanswerable path.** The old prompt returned "could not find a
  reliable answer" in its one run; the new text answered in the first and final runs and did not in the
  second. The model setting `answerable: false` or a low confidence is the cause, not the voice, and
  the old prompt shows it too, but one row in the table rests on that variance. The unanswered text itself is
  the fixed string in `engine.rs`; it was not changed.
- **q07 stray bold.** One answer bolded the subject of its first sentence (`**Harbor Ledger** is the
  cheapest...`). The first two texts had 7 and 5 stray bold spans (the model bolded figures and
  "Disagreement:"); the final text names those cases and it went to 1.
- **q13 disagreement.** Two figures plus one more sentence repeating them (31 words), not "one short line",
  but far shorter than the old 70 words.
- **Lead sentences.** The second run's q06 opened "Northbeam's price is for multi-entity at 90 days or
  more", which is garbled while every figure in it is correct; the mechanical check cannot see that. The
  final run's q06 lead is right.
- The old baseline here is milder than the owner's screenshot: with `glm-5.4` the old prompt already put
  each company in its own paragraph (128 words at most). The screenshot's single 300-word paragraph with
  eighteen marks was not reproduced by this fixture, so the measured improvement in "longest paragraph"
  (128 to 33) is smaller than the gap to that screenshot would suggest.

## Two answers, before and after

### q10: "What do we know about our competitors?" (old, 257 words)

> Three competitors are recorded: Harbor Ledger, Northbeam and Quillstone.
>
> **Harbor Ledger** sells a lightweight close module aimed at companies under 50 people [1], prices a 25-user team at about $700 a month [2], has no multi-entity support [3], and was founded in 2019 with 60 employees [4].
>
> **Northbeam** sells a cloud close module and a payable module in one login [5]. It prices a 25-user team at about $900 a month for the payable module [6] and about $2,100 a month for the close module [7]. It integrates with NetSuite through a middleware partner, so customers pay twice and wait for fixes [8]. It has no event history for approvals in the close module, so audit questions about pre-approval edits cannot be answered [9]. It shows 35% off list at quarter end, with 30% to 35% common [10]. Its implementation takes 90 days or more for multi-entity companies [11]. Sales thinks Northbeam is strong in Canada through a local entity [12], and Sales thinks Northbeam's data residency story is better than ours [13]; these are Sales' impressions, and no measurement of either is recorded.
>
> **Quillstone** sells a close module and a reporting module [14]. It prices a 25-user team at about $1,600 a month for the close module [15]. Its implementation takes 45 days for multi-entity companies [16]. It offers a 14-day free trial [17]. It has no NetSuite connector; customers use CSV import [18]. It raised a $40 million Series C in March 2026 [19]. The Toronto sales team feels Quillstone is weak in Canada [20], and customers tell us Quillstone's reports look better than ours [21]; these are impressions, and no measurement of either is recorded.

### q10 (new, 209 words)

> Four competitors are recorded: Northbeam, Quillstone, Harbor Ledger and Brightfold.
>
> ### Northbeam
> - Close module about $2,100 a month for 25 users; payable module about $900 [1][2]
> - Sells close and payable modules in one login [3]
> - NetSuite integration goes through a middleware partner, so customers pay twice and wait for fixes [4]
> - No event history for approvals, so audit questions about pre-approval edits cannot be answered [5]
> - Implementation takes 90 days or more for multi-entity companies [6]
> - Shows 35% off list at quarter end [7]
> - Sales thinks it is strong in Canada through a local entity (impression, not measured) [8]
> - Sales thinks its data residency story is better than ours (impression, not measured) [9]
>
> ### Quillstone
> - Close module about $1,600 a month for 25 users [10]
> - Sells close and reporting modules; 14-day free trial [11][12]
> - No NetSuite connector; customers use CSV import [13]
> - Implementation takes 45 days for multi-entity companies [14]
> - Raised a $40 million Series C in March 2026 [15]
> - Toronto sales team feels it is weak in Canada (impression, not measured) [16]
> - Customers tell us its reports look better than ours (impression, not measured) [17]
>
> ### Harbor Ledger
> - Lightweight close module for companies under 50 people; about $700 a month for 25 users [18][19]
> - No multi-entity support [20]
> - Founded in 2019, 60 employees [21]
>
> ### Brightfold
> - Consolidation tool for companies with more than five entities; $350 a month per entity [22][23]

### q06: "Compare Northbeam and Quillstone on price and implementation time." (old, 108 words)

> On price, for a 25-user team the close module costs about $2,100 a month at Northbeam [1] versus about $1,600 a month at Quillstone [2]; Northbeam's payable module is about $900 a month [3], and Northbeam shows 35% off list at quarter end, with 30% to 35% discounts being common [4]. Quillstone offers a 14-day free trial [5]. No Quillstone discount is recorded. On implementation time for multi-entity companies, Quillstone takes 45 days [6] while Northbeam takes 90 days or more [7]. Related costs on the Northbeam side: its NetSuite integration runs through a middleware partner, so customers pay twice and wait for fixes [8], whereas Quillstone has no NetSuite connector and customers use CSV import [9].

### q06 (new, 67 words)

> Quillstone is cheaper and faster to implement than Northbeam.
>
> | | Northbeam | Quillstone |
> |---|---|---|
> | Close module, 25 users | about $2,100 a month [1] | about $1,600 a month [2] |
> | Payable module, 25 users | about $900 a month [3] | not recorded |
> | Implementation, multi-entity | 90 days or more [4] | 45 days [5] |
>
> - **Northbeam discount**: 35% off list at quarter end, with 30% to 35% common [6]
> - **Quillstone trial**: 14-day free trial [7]
>
> A Quillstone payable module price is not recorded.

## What changed in the code

- `crates/answer/src/voice.rs`: `VOICE` (the rules, appended last to the composer's system prompt), and
  `check_voice` -> `VoiceReport` (the deterministic check; used by tests and the eval, never at run time).
- `compose.rs`: the evidence prompt's "present them as disagreements and give both sides" now says "in one
  short line", to agree with the voice. Nothing else in the evidence rules changed.
- Renumbering, `strip_markers` and the "behind" view are unchanged: tests show they keep headings, bullets and
  tables intact (`renumber.rs`, `compose.rs` unit tests, `tests/voice.rs`). Steps carry no streamed text (the
  sink gets `Step`s, not tokens), so there was nothing to fix in `sink.rs`.
- Router acknowledgements (20 words, one line) are the only other text this crate writes for a person; they
  were left as they are.
