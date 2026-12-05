# 0049: Slack as a surface

Wave 20. Depends on 0033 (chat), 0015 (interviews), 0021 (skills actions). Closed crate.

People ask the company brain where they already talk, and interviews can run by direct
message. This spec builds `ko-slack` as a library with an axum router; spec 0048 mounts it.

## Files you own

- `crates/slack/**`

`ko-slack` may depend on any crate below it in the layering (see `AGENTS.md`), including
`ko-worker`, `ko-chat`, `ko-interview`, `ko-answer`.

## Public API

    pub struct SlackConfig { pub signing_secret: Secret, pub bot_token: Secret, pub api_base: Url }
    pub trait SlackDirectory   // maps (team_id) -> TenantId and (tenant, slack user id) -> PersonId
    pub struct SlackSurface    // new(config, runtime, directory), with_clock(..)
    pub fn router(surface: SlackSurface) -> axum::Router   // POST /slack/events, POST /slack/commands
    pub struct SlackPost       // an outbound action "slack.post" for skills and briefs

## Behaviour

1. **Signature first.** Verify `X-Slack-Signature` (HMAC-SHA256 over `v0:{timestamp}:{body}`,
   constant-time compare) and reject a timestamp more than five minutes from the clock,
   before parsing the body. Failures answer 401 and do nothing.
2. **URL verification** challenge is answered. Events are acknowledged within the request and
   handled on a spawned task; `event_id` is de-duplicated (Slack retries).
3. **Identity.** The Slack team maps to exactly one tenant and the Slack user to a person
   through `SlackDirectory` (by verified email match, done by the caller of the trait). An
   unmapped team or user gets a short "I don't know who you are here" reply and nothing is
   read. Every read and write uses that person's `TenantCtx`: Slack never widens access.
4. **Questions.** An app mention or `/ask` in a channel, or a direct message that is not part
   of an interview: one chat thread per Slack thread (`thread_ts`), so follow-ups carry
   context. Post the tailored acknowledgement at once, then replace it with the cited answer
   (numbered sources as a context block). **Channel answers use only knowledge every member
   of the tenant may read** (the public clearance profile): a channel is an audience, not
   one person. A direct message uses the asker's own access. If the public answer is empty
   but the asker's own would not be, say "I can answer that in a direct message."
5. **Interviews by direct message.** `/interview` or a scheduled invitation starts or resumes
   the person's interview session; each direct-message reply is one interview turn. "stop"
   or "later" pauses it.
6. **Conflicts.** An answer that carries an open disagreement says so and names who is asked.
7. **`slack.post`.** An outbound action posting a message to a channel id, registered the
   way other actions are; subject to the tenant's allowed-actions list.
8. No message text is logged. Bot tokens are `Secret` and never appear in errors or `Debug`.

## Acceptance tests (offline; a fake Slack Web API on a local axum server)

`bad_signature_and_stale_timestamp_are_401_and_do_nothing`, `url_verification`,
`duplicate_event_is_handled_once`, `unmapped_user_reads_nothing`,
`mention_gets_ack_then_cited_answer_in_thread`, `follow_up_in_thread_carries_context`,
`channel_answer_never_uses_restricted_knowledge_but_dm_does`,
`dm_interview_turns_and_pause`, `two_workspaces_two_tenants_do_not_mix`,
`slack_post_action_respects_allowed_actions`, `tokens_never_in_debug_or_errors`.
