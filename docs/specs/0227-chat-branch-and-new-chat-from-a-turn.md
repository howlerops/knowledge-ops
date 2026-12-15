# 0227: Branch a conversation, or start a new chat from a turn

- **Wave:** 119
- **Crates:** `ko-chat` (the fork), `ko-api` (routes and views)
- **Depends on:** 0032/0033 (threads), 0218 (answers respect lost access), 0052 (thread files)
- **Plan reference:** `docs/adr/0023-chat-forks-side-chats-and-runs.md` rules 1 to 3 and 6

## Goal

Anyone who can read a conversation can take it somewhere new from any turn they can see: a
**branch** that copies the conversation up to that turn and continues on its own, or a **new chat
from here** that starts empty but carries a short summary of the conversation so far. The new
thread is the forker's own private thread; the original is never changed; nothing anyone could not
read before becomes readable to anyone.

## Files you own

`crates/chat/**`, `crates/api/src/chat.rs`, `crates/api/src/lib.rs` (route lines only),
`crates/api/tests/chat_forks.rs` (new), this spec, `work/items/0227.toml`.

## Public API (contract)

`ko-chat` (additive; `Thread` gains one field with `#[serde(default)]`, so stored threads read
as before):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind { Branch, Split, Side }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub kind: OriginKind,
    pub parent: ThreadId,
    /// The parent's turn the thread was made from (a side chat's anchor).
    pub turn: TurnId,
    /// That turn's index in the parent.
    pub at_index: usize,
    /// Branch and Split only: the scope made for the parent's audience (ADR 0023 rule 2), if
    /// the parent had other members. Deleted with this thread.
    #[serde(default)]
    pub audience: Option<ko_kernel::ScopeId>,
}

pub struct Thread { /* … */ #[serde(default)] pub origin: Option<Origin> }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkMode { Branch, Split }

#[derive(Debug, Clone, PartialEq)]
pub struct Forked {
    pub thread: Thread,
    /// Turns copied (Branch) or summarised (Split).
    pub carried: usize,
    /// Turns up to `at` the forker could not read, or whose answers they can no longer read.
    pub left_out: usize,
}

impl ChatEngine {
    pub async fn fork(&self, ctx: &TenantCtx, parent: ThreadId, at: TurnId, mode: ForkMode,
                      now: DateTime<Utc>) -> Result<Forked, ChatError>;
    /// Branches and new chats made from `parent` that the caller can read, newest first.
    pub async fn forks_of(&self, ctx: &TenantCtx, parent: ThreadId)
        -> Result<Vec<(Thread, ThreadRole)>, ChatError>;
    /// The summary a new chat from here carries, when the caller may read it.
    pub async fn carried(&self, ctx: &TenantCtx, thread: ThreadId)
        -> Result<Option<String>, ChatError>;
}
```

`ChatError` gains `NothingToCarry` (the forker can read no turn up to `at`).

`CarriedSummary { id, thread, text, askers: BTreeSet<PersonId> }` is a crate-private node type
(id `det_id("carried", thread)`), like `ThreadSummary`.

## Behaviour

1. **Who.** The caller must read the parent (owner, participant or **viewer**) and the turn `at`
   must be one of its turns the caller can read; otherwise `UnknownThread` / `UnknownTurn`
   (404 over HTTP). `at` belonging to another thread is `UnknownTurn`. A side chat (wave 121)
   cannot be forked in this spec: `UnknownThread`.
2. **The new thread.** Owner the caller, no participants or viewers, empty title (the first
   question names it, as today), `origin` set, its own new `People({caller})` scope made the same
   way `create_thread` does (never `ensure_scope`). `created_at` and `updated_at` are `now`.
3. **Audience scope.** When the parent's members at fork time are not exactly `{caller}`, one new
   `Scope { kind: People(parent members), name: "fork-audience:<new thread>" }` is made (scoped to
   itself, like a thread scope) and its id stored in `origin.audience`. Otherwise none.
4. **Branch.** For each parent turn with `index <= at.index`, in order: copied when the caller's
   view reads it **and** `still_readable` (spec 0218); else counted in `left_out`. A copy has a new
   `TurnId`, `index` 0, 1, 2… in copy order, `thread` the new thread, and every other field as
   the source (asker, message, standalone question, intent, noted, steps, outcome, focus, at).
   Its labels are the source's labels. Its scopes are the source's restrictive scopes **minus the
   parent's thread scope**, plus the new thread's scope, plus the audience scope when there is
   one. Each copy is linked `TURN_OF` to the new thread. Captures, feedback and ratings are not
   copied. Zero copies is `NothingToCarry` and nothing is written.
5. **Split.** No turn is copied. The same turns rule 4 would copy are summarised in one
   `Purpose::Summary` request (system text: summarise the conversation so far for someone
   continuing it in a new chat; at most 150 words; JSON `{summary}`; `max_tokens` 600), with
   answers cut to `answer_chars_in_history`. The `CarriedSummary` is stored with labels the union
   of those turns' labels, scopes as rule 4, and `askers` their askers. A model error fails the
   fork and writes nothing. No turn to summarise is `NothingToCarry`. An empty reply text is
   `NothingToCarry` too.
6. **One commit.** Scope(s), thread, copies or carried summary, and edges are one commit,
   `Cause::Human`, message `fork chat thread`, retried on `HeadMoved` with the parent reads redone.
7. **Asking in a fork.** `prepare` reads the thread's `CarriedSummary` through the asker's view;
   when readable its text goes before the thread's own summary in `AskContext.summary`, as
   `"Earlier, in the chat this one came from: <text>"` (two newlines between the two when both
   exist), and its node id is added to `sources`, so every new turn carries its labels and scopes.
   A participant the owner later adds who cannot read it gets answers without it.
8. **Listing.** `forks_of` returns threads the caller can read whose `origin.parent` is `parent`
   and kind is Branch or Split. `list_threads` is unchanged (forks are ordinary threads there).
9. **Deleting.** Deleting a fork also deletes its audience scope and its carried summary.
   Deleting a parent leaves its forks whole; a fork's origin still names the parent's id.
10. **Erasure.** `erase_person_text` blanks a `CarriedSummary` whose `askers` holds the person
    (as it blanks summaries) and counts it with the summaries. Copies are already found by asker.
    `erase_person_records` removes carried summaries of the person's own deleted threads with them.

### HTTP

11. `POST /v1/threads/{id}/fork` body `{"turn": "<turn id>", "mode": "branch" | "split"}` → `201`
    with the new thread's summary row (as `POST /v1/threads`) plus `"origin"` (rule 13),
    `"carried"` and `"left_out"`. Refused for an erased caller (as ask is). `mode` anything else,
    or a missing/unparseable `turn`, is `400`. `NothingToCarry` is `422` code `nothing_to_carry`.
    A model failure in Split is the usual model error mapping. Audit `fork_thread` with ids only:
    `{ "from": parent, "to": new, "mode": … }`.
12. **Files.** After a Branch is stored, each file attached to the parent thread that the caller
    can read is attached to the new thread (best effort: a failure is logged by kind and the fork
    still succeeds). Split attaches none.
13. `GET /v1/threads/{id}` adds `"origin": null | { "kind", "parent", "turn", "at_index",
    "parent_title" }` where `parent_title` is the parent's title when the caller can read the
    parent and `null` otherwise; `"carried": null | "<text>"` (rule 7's read); and `"forks":
    [{ "id", "title", "kind", "updated_at" }]` from `forks_of`.
14. `GET /v1/threads` rows add `"origin_kind": null | "branch" | "split"` and `"parent_title"`
    (as rule 13; null when not readable or no origin).

## Acceptance tests

ko-chat (`crates/chat/tests/forks.rs`, scripted models):

- `branch_copies_turns_up_to_the_chosen_one` (4, 6)
- `branch_leaves_the_parent_unchanged` (4)
- `viewer_can_branch_and_owns_the_branch` (1, 2)
- `branch_skips_turns_the_forker_cannot_read` (4): a turn citing a restricted claim, labels.
- `branch_skips_answers_whose_claims_were_relabelled` (4, spec 0218)
- `copied_turns_keep_labels_and_hide_restricted_answers_when_shared` (4)
- `shared_branch_does_not_show_the_parent_conversation_to_outsiders` (3, 4)
- `solo_parent_branch_has_no_audience_scope_and_shares_fully` (3)
- `split_carries_a_summary_and_copies_no_turns` (5)
- `split_summary_request_holds_only_readable_turns` (5): scan `MockChat::requests()`.
- `asking_in_a_split_uses_the_carried_summary_and_its_labels` (7)
- `asking_in_a_branch_uses_the_copied_history` (4, 7)
- `fork_of_a_turn_from_another_thread_is_unknown` (1)
- `nothing_to_carry_writes_nothing` (4, 5)
- `deleting_the_parent_keeps_the_branch` (9)
- `deleting_a_fork_removes_its_audience_scope_and_carried_summary` (9)
- `erasing_a_person_blanks_carried_summaries_that_cover_them` (10)
- `forks_of_lists_only_readable_forks` (8)
- `stored_threads_without_origin_still_read` (serde default)

ko-api (`crates/api/tests/chat_forks.rs`):

- `fork_route_branches_and_reports_counts` (11, 13)
- `fork_route_split_returns_carried_text` (11, 13)
- `fork_route_refuses_bad_mode_and_unknown_turn` (11)
- `fork_of_unreadable_thread_is_404` (1, 11)
- `thread_detail_shows_origin_and_forks` (13, 14)
- `branch_attaches_readable_parent_files` (12)
- `fork_is_audited_with_ids_only` (11)

## Out of scope

UI (0228). Side chats (0231). Runs (0229). Merging branches. Forking someone else's side chat.
