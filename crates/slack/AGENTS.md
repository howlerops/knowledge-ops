# ko-slack

Slack as a surface: interviews by direct message and questions in channels. CLOSED.

Read the root `AGENTS.md` first. Spec: `docs/specs/0049-slack-surface.md`. Spec 0048 (`ko-api`)
mounts `router(surface)`.

## Commands

    cargo test -p ko-slack
    cargo clippy -p ko-slack --all-targets -- -D warnings

## Invariants

- Signature first (`verify.rs`): HMAC-SHA256 over `v0:{ts}:{body}`, constant-time compare, and
  a timestamp within 300 s of the surface's `Clock`. Nothing is read from the body before that;
  failures are an empty 401. `with_clock` takes a `ko_auth::Clock` (tests use `ManualClock`).
- Events are acknowledged in the request and handled on a spawned task; `drain()` awaits them
  (shutdown, tests). `event_id` is de-duplicated in memory (last 10 000).
- Identity: `SlackDirectory` maps team -> tenant and (tenant, user) -> person. Unmapped means
  one short reply and no read of any kind (no `Runtime::tenant`, no model call).
- Channels (mentions, `/ask` outside a DM) are answered with `AnswerEngine::ask_public`: the
  access of a plain member (role `member`, no team, no clearance, no personal scope), no Person
  node involved (spec 0050; the old hidden per-tenant person is no longer created, an existing
  one is harmless). The ctx passed is the asker's, which only attributes. Channel answers never
  queue a question and never use chat threads, memories or captures.
- Channel thread context (`conversation.rs`) is a `SlackConversation` node per (tenant, channel,
  thread_ts), id = UUIDv5, written by the system, label `internal` (no human reads it), no
  top-level string prop (never embedded), `turns` = last 6 public `{question, answer, focus}`
  entries (`focus` = ids of what the answer was about; spec 0065). A follow-up is given `history`,
  `focus` (newest first, at most 12) and `last_subjects` (the latest answer's), as `ko-chat` does for a
  thread, so the spec 0061 guard works in channels; ids the plain-member view cannot read are dropped.
  A dedicated node, not a chat thread: chat threads are a person's, carry turns/memories/
  popularity counts and queue `Remember` jobs. Nodes untouched for 14 days are deleted on the
  next write. Survives a restart.
- If the public answer is `Unanswered` but the asker's own read-only answer is `Answered`, the
  channel only gets "I can answer that in a direct message." Only that boolean leaves the probe.
- DMs: the asker's own ctx. One `ko-chat` thread per Slack thread, found by title
  `slack:{channel}:{thread_ts}` (no state kept here). A slash command's thread is renamed to its
  acknowledgement's ts once known.
- Interviews: a top-level DM while the person has an `Active` text interview and has not paused
  is one `Sessions::reply`. "stop"/"later" (exact word) is `Sessions::pause` (stored with the
  interview, survives a restart); `/interview` resumes it (`Sessions::resume`). `/interview [topic]` and `start_scheduled_interview` start the `Scheduled`
  one, resume the `Active` one, or `self_start` a new one. `done` completes through
  `TenantRuntime::complete_interview` (queues ingest, meters).
- Answers carry numbered sources (context block) and, per open conflict they touch, a note
  naming the conflict's owner, read through the view of the ctx the answer was made for.
- `SlackPost` (`slack.post`, args `channel`, `text`, optional `thread_ts`) is a `ko_skills::Action`.
  Who may use it is the tenant's allowed-actions list, enforced by `ko-skills`.
- Secrets: `bot_token` and `signing_secret` are `Secret`; `SlackError` messages never carry a
  token, URL, Slack message text or response body (Slack's own error code only if it is
  snake_case). No message text is logged; logs say what failed, never what was said.
- Tests are offline (`World::new_surface` simulates a restart): a fake Slack Web API on 127.0.0.1:0, a scripted `MockChat`, a manual
  clock, the router driven in-process with `tower::oneshot`.

- (0069) Each kept `SlackConversation` turn records `asker` (the person). `erase_person(tenant, ctx,
  person, now)` (needs `Action::Erase`) sets question and answer of that person's turns to `[erased]` in one
  commit with an `ErasureMark::text`; ids, focus, channel, thread and other askers' turns stay. A turn kept
  before 0069 has no asker and cannot be attributed (it ages out after 14 days). The purge gives older versions
  of the node the props of the blanked one, so in a shared thread an older version also shows the
  other people's later turns. `keep_exchange` is the public writer used by tests. Deleting the bot's posted
  messages is spec 0077, below.

- (0077) Every reply to a question (the acknowledgement that becomes the answer, or the answer
  posted whole; also the interviewer's lines in a DM) is recorded as a `SlackReply` node, id =
  UUIDv5(tenant, channel, ts), label `internal`, system-written, one prop `reply` =
  `{channel, ts, person, posted, attempts, last_error}` (ids and Slack's error code only, no
  top-level string). The ts is recorded when Slack returns it, so an acknowledgement whose update
  failed is still deletable. Static replies (errors, "I can answer that in a direct message",
  pause/finish notices) carry none of the person's text and are not recorded. Records are kept
  until deleted; they do not age out.
- `SlackSurface::erase_replies(tenant, ctx, person, now)` (needs `Action::Erase`) calls `chat.delete`
  for each of the person's records. `ok` or `message_not_found` = deleted, record removed. Any other
  refusal keeps the record, raises `attempts`, and is `pending`, or `failed` from 5 attempts.
  `retry_deletions` (admin, includes failed) and `retry_pending_deletions(now)` (all active tenants,
  not failed; for a host timer) retry. `recorded_replies` counts a person's records.
- Deletion needs the bot token's `chat:write` scope (the one posting needs). The bot cannot delete
  the person's own Slack messages (and the quote of a slash command is part of the bot's reply, so it
  goes with it); those are theirs to delete. Turns and replies made before 0077 have no record.
