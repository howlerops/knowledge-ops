# 0069: Erasing a person reaches Slack conversations and their own messages

- **Wave:** 32
- **Crates:** `ko-slack`, `ko-chat`, `ko-api`
- **Depends on:** 0066, 0068
- **Plan reference:** `docs/PLAN.md` §5 "Erasure"; `docs/adr/0014-erasure-in-raw-storage.md`

## Goal

`docs/HANDOFF.md` lists where erased text can remain. Two of those are text the erased
person wrote themselves: Slack conversation records (`SlackConversation`, no erase path at
all) and their own chat messages. After this spec, erasing a person blanks both, writes the
typed erasure marker (`ko_graph::ErasureMark`, spec 0068) so the purge rewrites the older
stored versions, and the erase response says how many of each were blanked.

## Files you own

`crates/slack/**`, `crates/chat/**`, `crates/api/src/slack.rs`, `crates/api/src/chat.rs`,
the person-erase handler in `crates/api/src/admin.rs` (that function and its helpers only),
`crates/api/tests/erase_person_text.rs` (new), `crates/api/AGENTS.md` (your section only).
`crates/graph/src/mark.rs` only if a new `ErasureOrigin` or field is unavoidable; say so.

## Behaviour

1. Erasing a person blanks every `SlackConversation` turn whose asker is that person: the
   question and the answer text become `[erased]`; ids, times, channel and thread stay.
2. It blanks every chat turn that person asked (question, rewritten question, answer text
   and quoted evidence) in threads of any owner; the thread stays, its title is blanked if
   the person owns it; memories of that person are deleted.
3. Each is written in a commit that carries an `ErasureMark` listing the blanked node ids,
   so `Graph::purge_erased` rewrites every older version. No erased text is readable from
   any commit, diff or `search_text` after the purge.
4. Other people's turns in a shared thread are untouched.
5. The erase response gains `slack_turns` and `chat_turns` counts. Nothing else in the
   response changes.
6. All access takes `&TenantCtx`; another tenant's records are never touched.

## Acceptance tests

- `erasing_a_person_blanks_their_slack_turns_and_the_purge_removes_them_from_history`
- `erasing_a_person_blanks_their_chat_turns_and_leaves_other_peoples`
- `the_erase_response_counts_what_was_blanked`
- `another_tenants_slack_and_chat_records_are_untouched`
- a scan helper like `crates/worker/tests/purge_paths.rs` `everything()`: every version of
  every changed node at every commit, the diffs and `search_text` hold none of the text.

## Out of scope

Interviewer messages, resolution notes, skill runs, feedback. The UI. A Slack-side delete
(calling Slack to delete the bot's posted messages): report whether it would be possible.
