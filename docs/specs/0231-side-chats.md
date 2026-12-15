# 0231: Side chats on a turn, and bringing them back

- **Wave:** 121
- **Crates:** `ko-chat`, `ko-api`
- **Depends on:** 0227 (origin), 0229 (runs: a side chat's ask is a run like any other)
- **Plan reference:** `docs/adr/0023-chat-forks-side-chats-and-runs.md` rule 4

## Goal

A side chat is a small conversation anchored to one turn, for a tangent that should not crowd the
main conversation. It has the main conversation's audience, reads the main conversation up to its
anchor as context, and can be brought back: a short summary posted into the main conversation.

## Files you own

`crates/chat/**`, `crates/api/src/chat.rs`, `crates/api/src/lib.rs` (routes),
`crates/api/tests/chat_sides.rs` (new), this spec, `work/items/0231.toml`.

## Public API (contract)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FromSide { pub thread: ThreadId, pub askers: BTreeSet<PersonId> }
// Turn gains `#[serde(default)] pub from_side: Option<FromSide>`.
pub struct SideSummary { pub thread: Thread, pub anchor: TurnId, pub turns: usize }
impl ChatEngine {
    pub async fn open_side(&self, ctx: &TenantCtx, parent: ThreadId, at: TurnId,
        now: DateTime<Utc>) -> Result<Thread, ChatError>;
    pub async fn sides_of(&self, ctx: &TenantCtx, parent: ThreadId)
        -> Result<Vec<SideSummary>, ChatError>;
    pub async fn bring_back(&self, ctx: &TenantCtx, side: ThreadId, now: DateTime<Utc>)
        -> Result<Turn, ChatError>;
}
// ChatError gains `SideFollowsParent` and `NotASide`.
```

## Behaviour

1. **Opening.** Owner or participant of the parent, on a turn of it they can read. The side
   thread: owner the caller, no participants or viewers of its own, empty title, origin `Side`
   with the anchor, and **the parent's own thread scope** (no new scope). A side chat of a side
   chat, or of a fork's audience-scoped turn the caller can't read, is refused (`UnknownTurn`).
2. **Roles.** For a side thread `load_thread` reads the parent through the caller's view: no
   parent, no side (`UnknownThread`). The caller's role is their role in the parent, except that
   the side's own creator is its owner for rename and delete. Viewers of the parent read side
   chats and cannot ask in them.
3. **Sharing.** `share`/`unshare` on a side is `SideFollowsParent` (409 `side_follows_parent`).
   Sharing the parent changes the scope both use, so the side follows in the same commit.
4. **Context.** Asking in a side: the history is the parent's turns with index ≤ the anchor's
   that the asker can read and still read in full (0218), then the side's own turns, the newest
   `history_turns` of that sequence, always keeping the anchor. Every parent turn used is in
   `sources`. The parent's summary is not used. Focus and last subjects come from that sequence.
5. **Listing.** `list_threads` leaves side threads out. `sides_of(parent)` returns the parent's
   sides the caller can read with their anchor and visible turn count, newest activity first.
6. **Bring back.** Owner or participant; the side has at least one turn the caller can read.
   One `Purpose::Summary` call over the side's readable turns (at most 120 words, what was worked
   out, JSON `{summary}`); stored as a new parent turn: asker the caller, message empty,
   standalone empty, intent `Other`, outcome `Noted { text }`, steps empty, focus the union of
   the side's turns' focus (cut to 12), `from_side: { thread, askers }`, labels the union of the
   summarised turns' labels, scopes their restrictive scopes (the parent scope among them). The
   parent's `updated_at` moves.
7. **Deleting.** Deleting the parent deletes its sides (turns, summaries, proposals, feedback) in
   the same commit, and the shared scope once. Deleting a side (its creator or the parent's owner)
   never deletes the scope. A forked parent's branch is unaffected (it never had the sides).
8. **Erasure.** `erase_person_text` blanks a turn whose `from_side.askers` holds the person.
9. **Forks.** Forking a parent copies none of its sides. Forking a side chat is refused.

### HTTP

10. `POST /v1/threads/{id}/sides` `{ "turn" }` → `201` the side's summary row plus `origin`.
11. `POST /v1/threads/{side}/bring-back` → `201` the stored turn's JSON (as `turn_json`) with
    `from_side: { thread, title }`; `422 nothing_to_bring` when nothing readable.
12. `GET /v1/threads/{parent}` adds `"sides": [{ "id", "turn", "title", "turns", "updated_at",
    "running" }]`. `GET /v1/threads/{side}` has `origin.kind = "side"` and the usual fields.
    Turn JSON gains `from_side: null | { thread, title }`.
13. Asking in a side uses `POST /v1/threads/{side}/ask` and is a run like any other (0229).

## Acceptance tests

ko-chat (`crates/chat/tests/sides.rs`): `side_uses_parent_turns_up_to_anchor_as_context`,
`side_follows_parent_sharing`, `side_cannot_be_shared_alone`, `viewer_reads_but_cannot_ask_in_side`,
`list_threads_leaves_sides_out`, `bring_back_posts_a_labelled_summary_turn`,
`bring_back_request_holds_only_readable_turns`, `deleting_parent_deletes_sides_once`,
`deleting_side_keeps_parent_scope`, `erasure_blanks_bring_back_turns_covering_the_person`,
`fork_of_side_is_refused`, `side_of_side_is_refused`.
ko-api (`crates/api/tests/chat_sides.rs`): `sides_route_opens_and_lists`,
`bring_back_route_returns_turn_with_from_side`, `side_share_is_409`, `side_of_unreadable_is_404`,
`ask_in_side_streams_as_a_run`.

## Out of scope

UI (0232). Side chats of side chats. Moving turns between conversations.
