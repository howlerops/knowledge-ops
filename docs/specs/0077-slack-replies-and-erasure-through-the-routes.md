# 0077: Erasing a person deletes the bot's replies in Slack; erasure tested through the routes

- **Wave:** 34
- **Crates:** `ko-slack`, `ko-api`
- **Depends on:** 0069, 0072
- **Plan reference:** `docs/adr/0014-erasure-in-raw-storage.md`

## Goal

Two gaps left by 0069 and 0072. (a) The bot's replies inside Slack still show answer text
after the person who asked is erased: reply ids (`ts`) were never stored, so they cannot be
deleted. (b) The 0072 tests seed capture proposals, feedback, skill runs and interviews
directly in the graph, so nothing shows that records made the way the product makes them
are found by the erasure.

## Files you own

`crates/slack/**`, `crates/api/src/slack.rs`, the person-erase handler in
`crates/api/src/admin.rs`, `crates/api/tests/erase_person_*.rs`, the AGENTS.md of both
crates (your sections). Other workers in this wave own `crates/api/src/config.rs`,
`crates/api/src/serve.rs`, `crates/models`, `crates/control`, `crates/control-pg`,
`crates/worker`: do not touch those.

## Behaviour

1. Every reply the bot posts is recorded with its channel and `ts` beside the turn it
   answers (ids only).
2. Erasing a person calls Slack's `chat.delete` for each recorded reply to that person's
   turns, through the existing Slack client and its mock. A reply already gone counts as
   deleted. A failure (rate limit, missing scope, network) is retried by queued work and
   reported: the erase response gains `slack_replies: {deleted, pending, failed}` and
   nothing claims deletion that did not happen.
3. The person's own messages in Slack are theirs to delete; the bot cannot. Say so in the
   response documentation and AGENTS.md.
4. The 0072 acceptance scenario is repeated with every record made through HTTP routes or
   the engines' public write paths (a capture offered and dismissed in chat, feedback given
   on an answer, a skill run started, an interview held), then erased, purged and scanned.
   If a kind cannot be made that way, say so.

## Acceptance tests

- `the_bots_replies_are_recorded_with_their_ids`
- `erasing_a_person_deletes_the_bots_replies_to_them_in_slack`
- `a_reply_slack_refuses_to_delete_is_reported_pending_and_retried`
- `records_made_through_the_product_are_found_blanked_and_purged`

## Out of scope

Deleting the person's own Slack messages. Turns stored before spec 0069.
