# 0206 (code): answers can carry typed blocks: table, chart, figures

- **Wave:** 112
- **Crates:** `ko-answer` (and `ko-chat`/`ko-api` only to pass blocks through)
- **Depends on:** 0204

Draft; the lead completes "Files you own" and the wire format after 0204 lands.

The owner: "add in AGUI style components too. Like tables, charts, etc." An answer is
Markdown plus typed blocks the app draws itself: `table` (columns with types, rows,
each row or cell citing its source), `chart` (bar, line, area, pie; series, units, a
title; data only, never code), `figures` (up to four headline numbers with labels) and
`steps`. Blocks are JSON validated on the server against a schema (unknown type or bad
data falls back to the Markdown the model also wrote), every number in a block cites a
source like text does, blocks stream as whole units, and each has a stable id so it can
be saved to the Vault (0205 `table`/`chart` documents) and edited there. The voice of
0204 decides when a block is used (a comparison across the same attributes: table; a
series over time or a share of a whole: chart; otherwise none). Eval with a real model:
block chosen when it should be, numbers equal to the sources, capped calls.
