# 0206 (code): answers can carry typed blocks: table, chart, figures, steps

- **Wave:** 112
- **Crates:** `ko-answer`
- **Depends on:** 0204

## Files you own

`crates/answer/**`, `docs/evals/0206-answer-blocks.md`, `evals/0206-blocks/**`.

## Why

The owner: "add in AGUI style components too. Like tables, charts, etc." and wants them
saved to the Vault and edited there (specs 0205, 0207). An answer becomes Markdown plus
typed blocks the app draws itself.

## Wire format (the contract 0207 and 0205 code against; add, do not change)

A block is a fenced code block inside `Answered.text`, on its own lines, whose info
string is `ko:<type>` and whose body is one JSON object. Nothing else in the API
changes, so stored answers, streaming, Slack and MCP keep working.

    ```ko:chart
    {"v":1,"id":"b1","type":"chart","title":"…","kind":"bar","x":{"label":"…","values":["Q1","Q2"]},
     "series":[{"name":"…","unit":"USD","values":[1.2,3.4],"cite":[2,5]}],"note":"…"}
    ```

- Common: `v` (1), `id` (`b1`, `b2`, … unique in the answer, stable across renumbering),
  `type`, optional `title` and `note` (plain text, short).
- `table`: `columns: [{key, label, kind: text|number|money|percent|date, unit?}]`,
  `rows: [{cells: {key: string|number|null}, cite: [n…]}]`. At most 8 columns, 50 rows.
- `chart`: `kind: bar|line|area|pie`, `x: {label?, values: [string…]}`,
  `series: [{name, unit?, values: [number|null…], cite: [n…]}]`; every series has one
  value per x value; pie has exactly one series; at most 6 series and 60 x values.
- `figures`: `items: [{label, value: string, unit?, change?: string, cite: [n…]}]`, 1 to 4.
- `steps`: `items: [{title, detail?, cite: [n…]}]`, 2 to 12.
- Data only: no code, no HTML, no URLs other than none; strings are length-limited.
- `cite` numbers are the answer's citation numbers and are renumbered with the text.

## What to build

1. `blocks.rs`: the types (serde), `parse_blocks(text) -> (Vec<Segment>)` where a
   segment is Markdown or a valid `Block`, `validate`, and `render_fallback(&Block) ->
   String` (a Markdown table or list saying the same, with its `[n]` marks). Public, so
   the API, Slack and the app's tests can use them.
2. After composing: every `ko:` fence is parsed and validated. A block that is invalid,
   has a number with no `cite` where sources exist, cites a number that is not a
   citation, or whose numbers do not appear in the cited statements (reuse the number
   reading of the 0204 eval; move it into the crate proper) is replaced by its fallback
   Markdown when that can be made, else removed. Ids are assigned by the server.
   Renumbering, marker stripping, `behind`, follow-ups and `check_voice` treat a block
   as one unit (its words do not count toward the paragraph and length measures).
3. The voice (0204) gains when to use a block, and the format with one small example of
   each: a comparison of two or more things on the same attributes with three or more
   rows or columns: `table`; a series over time, a ranking of four or more numbers, or
   shares of a whole: `chart`; one to four headline numbers asked for as such:
   `figures`; a procedure of three or more steps: `steps`; otherwise none. At most two
   blocks an answer; a sentence of answer still comes first; a block replaces the list
   it would repeat. A Markdown table stays allowed for small comparisons.
4. A config switch `AnswerConfig::blocks` (default on) so a surface that cannot draw
   them can ask for none; with it off the prompt does not mention blocks and any fence
   that still appears is turned into its fallback.
5. Offline tests for every rule above (mock provider), including hostile bodies (huge,
   nested, wrong types, script text) and renumbering of `cite`.
6. Eval with a real model as in 0204 (same path, dummy key, never print or look for key
   values), at most 150 calls: at least 12 questions (those that should get each block
   type, those that should get none), report block chosen or not against expected,
   valid on first try, numbers equal to sources, fallbacks used, and quote two full
   answers, in `docs/evals/0206-answer-blocks.md`.

## Acceptance

fmt, clippy `-D warnings`, `cargo test -p ko-answer` (with `KO_TEST_DATABASE_URL`), the
eval report, `scripts/adlc lane 0206 --owned-only`. Changes needed in other crates: do
not make them, report them.
