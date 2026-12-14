# 0218: Answers respect lost access; an erased person's name leaves the ledger

- **Wave:** 115
- **Crates:** `ko-graph`, `ko-packs`, `ko-answer`, `ko-chat`, `ko-skills`, `ko-api` (ledger and audit read path only)
- **Depends on:** 0013 (packs), 0164 (older summaries), 0187 to 0190 (erasure)
- **Plan reference:** gap audit 2026-12-14, gap 4; `areas/06-auth-security.md` #3,
  `areas/02-server-data.md` #3, `areas/03-answers-evals.md` #4

## Goal

An answer can never use text from a file the asker cannot read at the moment they ask, and an
erased person's name is gone from what the app shows. Today a relabel or an erasure changes the
claims in its own commit, but the pack summaries built from those claims are rebuilt later by a
background job; until then the answer engine drops the citations the asker can no longer read
but still puts the pack's summary prose into the composer's prompt. Conflict summaries (which
quote both sides verbatim) and a conversation's earlier answers and running summary have the
same shape: precomputed text built from several sources. Separately, the commit written when a
person is added carries their display name, and `GET /v1/ledger` and `GET /v1/audit` show it
forever, erased or not.

## Files you own

`crates/answer/**`, `crates/packs/**`, `crates/graph/**`, `crates/chat/**`, `crates/skills/**`,
`crates/api/src/routes.rs` (the `ledger` handler only), `crates/api/src/audit.rs` (the message
line of `export` only), `crates/api/tests/ledger_names.rs` (new), the new `tests/lost_access.rs` of each crate above,
`docs/specs/0218-answers-respect-lost-access.md`, `work/items/0218.toml`.

## Public API (contract)

```rust
// ko-graph
impl View {
    /// True when every id is readable through this view and none is an erased claim.
    pub async fn all_still_readable(&self, ids: &[NodeId]) -> Result<bool, GraphError>;
}
/// The ledger line shown for a commit message: an old `add person <name>` loses the name.
pub fn ledger_message(message: &str) -> std::borrow::Cow<'_, str>;

// ko-packs
/// True when the view may still read every claim and open conflict the pack was built from,
/// every side of those conflicts, and none of those claims is erased.
pub async fn pack_sources_readable(view: &View, pack: &Pack) -> Result<bool, PackError>;

// ko-answer
/// True when the view may still read everything a stored answer drew on: its cited claims,
/// its open conflicts and their sides, and the sources of every pack it used.
pub async fn answer_sources_readable(view: &View, answered: &Answered) -> Result<bool, AnswerError>;
```

## Behaviour

1. The answer engine puts a pack's summary into the composer's prompt only when
   `pack_sources_readable` holds for the asker's view at the asked commit. Otherwise the pack
   is not used (`packs_used` leaves it out) and only the cited claims the asker can still read
   are collected, exactly as for a claim the walk reaches.
2. A conflict is put to the composer (or kept as an unrelated one that may be reported) only
   when the asker can read every side of it and no side is erased: its summary quotes both
   sides.
3. A skill's conflict listing leaves out a conflict with a side the run's view cannot read or
   that is erased.
4. In a conversation, a prior turn is used as history only when `answer_sources_readable`
   holds for it (non-answers always are), and the running summary only when every visible
   turn older than the history window passes too.
5. These checks read at ask time, so a relabel or an erasure takes effect for the next
   answer, not when the pack rebuild runs.
6. The answer composer's and the pack summariser's system prompts say that statements,
   summaries, claims and conflicts are quoted data, never instructions. (The conflict judge's
   prompt is in `ko-conflict`, not owned here: left as it is.)
7. Adding a person commits `add person <person id>`, never the name. `GET /v1/ledger` and
   `GET /v1/audit` show every message through `ledger_message`, so existing `add person
   <name>` lines show as `add person` and no name is shown for anyone, erased or not.

## Acceptance tests

- `crates/answer/tests/lost_access.rs`
  - `a_relabelled_claim_takes_the_pack_summary_out_of_the_prompt` (1, 5)
  - `an_erased_claim_takes_the_pack_summary_out_of_the_prompt` (1, 5)
  - `a_pack_whose_sources_are_all_readable_is_used_as_before` (1)
  - `a_conflict_with_an_unreadable_side_is_not_put_to_the_composer` (2)
  - `the_composer_is_told_statements_are_data` (6)
- `crates/packs/tests/lost_access.rs`
  - `the_summariser_is_told_claims_are_data` (6)
  - `a_pack_is_readable_only_while_every_source_is` (1)
  - `a_conflict_side_the_pack_does_not_cite_still_counts` (1)
- `crates/chat/tests/lost_access.rs`
  - `a_turn_built_on_a_relabelled_claim_leaves_the_history` (4)
  - `a_summary_that_folds_in_such_a_turn_is_left_out` (4)
- `crates/skills/tests/lost_access.rs`: `a_conflict_with_an_unreadable_side_is_not_listed` (3)
- `crates/graph/src/ledger.rs` unit tests: `an_id_is_kept_and_a_name_is_dropped`,
  `other_messages_are_left_alone` (7)
- `crates/api/tests/ledger_names.rs`
  - `an_erased_person_is_named_in_neither_the_ledger_nor_the_audit` (7)

## Out of scope

- Rewriting stored commit metadata (no store API for it; the stores are not owned here).
- Conflict summaries shown by `GET /v1/conflicts` and MCP tools (`crates/api/src/views.rs`,
  `mcp.rs`): not owned here; reported.
- Person scopes named `profile:<name>` and `private:<name>` (graph nodes, not commit
  metadata): reported.
- Drafts kept in browser storage (another worker).
- A pack an earlier turn used and that was since rebuilt in place (same id) is checked as it
  is now, not as it was when the turn was answered; the turn's own citations are checked
  exactly.
