# Eval results

One section per run (`python3 evals/run.py --markdown evals/RESULTS.md --provider P --model M`):
date, provider, model, and pass/fail per check. Newest last.

No runs recorded yet. The first real-model run (2026-12-02) predates the harness; its findings
are in `docs/specs/0034-real-model-hardening.md`.

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

First eval run, lead, in-memory dev server

21/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | FAIL: not noted (events: ['ack', 'clarify', 'turn']) |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

Run 1 of 3 after router prompt examples and clarify guard

20/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | FAIL: no answer; events: ['ack', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'unanswered', 'turn'] |
| northwind_contoso | a1 cites net 30 | FAIL: no answer; events: ['ack', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'unanswered', 'turn'] |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

Run 2 of 3 after router prompt examples and clarify guard

21/23 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | step 1: ensure_ontology | FAIL: ApiError: HTTP 502: {'error': 'the model provider failed', 'code': 'model_unavailable'} |
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | FAIL: no capture offered; events: ['ack', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'unanswered', 'turn'] |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

Run 3 of 3 after router prompt examples and clarify guard

19/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | FAIL: no answer; events: ['ack', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'unanswered', 'turn'] |
| northwind_contoso | a1 cites net 30 | FAIL: no answer; events: ['ack', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'unanswered', 'turn'] |
| northwind_contoso | a2 follow-up standalone mentions Contoso | FAIL: standalone: 'What about their rebate?' |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

Run 1 of 3 after spec 0036 (retries, tolerant parsing)

22/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

Run 2 of 3 after spec 0036 (retries, tolerant parsing)

22/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-5.4-mini-2026-03-17

Run 3 of 3 after spec 0036 (retries, tolerant parsing)

20/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | FAIL: standalone: 'What about their rebate?' |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | FAIL: not noted (events: ['ack', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'tool', 'answer', 'turn']) |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-6.2-astra

Run 1 of 3 on the flagship model

22/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-6.2-astra

Run 2 of 3 on the flagship model

22/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |

## 2026-12-02: openai / gpt-6.2-astra

Run 3 of 3 on the flagship model

22/22 checks passed.

| scenario | check | result |
|---|---|---|
| contradiction_two_people | claim: net 30 | pass |
| contradiction_two_people | claim: net 60 | pass |
| contradiction_two_people | conflict opened between the two statements | pass |
| contradiction_two_people | answer mentions the 30 side | pass |
| contradiction_two_people | answer mentions the 60 side | pass |
| multilingual_reply | claim: annual contract discount (in English) | pass |
| multilingual_reply | claim: Adventure Works 45 days (in English) | pass |
| multilingual_reply | English question cites the 45 day claim | pass |
| multilingual_reply | Spanish question cites the 45 day claim | pass |
| northwind_contoso | claim: payment terms net 30 | pass |
| northwind_contoso | claim: 3 percent rebate | pass |
| northwind_contoso | claim: renews every January | pass |
| northwind_contoso | entity: Contoso | pass |
| northwind_contoso | a1 answered | pass |
| northwind_contoso | a1 cites net 30 | pass |
| northwind_contoso | a2 follow-up standalone mentions Contoso | pass |
| northwind_contoso | a2 cites the rebate | pass |
| northwind_contoso | a3 preference: noted, remembered, no capture, nothing queued | pass |
| northwind_contoso | a4 company statement offers a capture | pass |
| northwind_contoso | a5 unanswerable question is unanswered | pass |
| northwind_contoso | a5 queued for an interview | pass |
| northwind_contoso | search returns knowledge only | pass |
