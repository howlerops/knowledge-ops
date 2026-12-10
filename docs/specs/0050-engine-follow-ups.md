# 0050: Engine follow-ups found while wiring (public answers, paused interviews, index in ingest, conflicts after erasure)

Wave 21. Depends on 0041, 0047, 0049. Runs beside 0048, which owns `crates/api`.

Four gaps reported by the agents of 0041 and 0049. Each is small; together they remove the
workarounds those specs had to make.

## Files you own

- `crates/answer/**`, `crates/interview/**`, `crates/conflict/**`, `crates/slack/**`
- `crates/worker/src/worker.rs`, `crates/worker/src/tenant.rs`, `crates/worker/src/runtime.rs`,
  `crates/worker/tests/**`
- `crates/graph/**` only if item 1 cannot be done without it; say why.

Do not touch `crates/api/**`, `apps/ui/**`, `backends/**`, `deploy/**` (spec 0048 is changing
them now). Additive API only: do not change or remove an existing public signature.

## What to build

1. **Asking as "any member".** An entry point on the answer engine (and whatever it needs
   below it) that answers with the access of a plain member of the tenant with no teams, no
   extra clearances and no personal scope, without a Person node standing in for it.
   `ko-slack` `public.rs` then uses it; the hidden per-tenant Person is no longer created
   (an existing one is harmless and may stay). The commit attribution of anything written on
   the asker's behalf stays the asker's.
2. **Slack channel context and interview pause survive a restart.** Channel follow-up context
   is stored in the graph (a chat thread owned by the system actor for the channel thread,
   holding only the public answers, or a dedicated node: your choice, justify it) instead of
   process memory. Interview sessions gain a `Paused` state in `ko-interview`
   (`Sessions::pause`, `Sessions::resume`; a paused session takes no reply), stored with the
   session; `ko-slack` uses it for "stop" / "later".
3. **Index inside ingest.** `Pipeline::with_index(index, embedder)` so conflict checks during
   ingest use the index like `Detect` jobs do; the runtime passes it when it has one.
4. **Conflicts after erasure or retraction.** When settle runs after claims were retracted
   (erasure, correction): a conflict left with fewer than two living sides is closed with the
   reason "a side was withdrawn" (not "resolved": nobody decided), its open follow-up
   question is closed, and beliefs recompute. A conflict with two or more living sides stays
   open without the retracted claim.

## Acceptance tests

- answer: `public_ask_never_reads_restricted_or_personal_knowledge`,
  `public_ask_needs_no_person_node` (no commit is made by a read-only public ask).
- slack: the existing 14 tests still pass; `channel_context_survives_a_new_surface`,
  `paused_interview_stays_paused_across_a_new_surface`.
- interview: `paused_session_refuses_replies_until_resumed`,
  `ingest_conflict_check_uses_the_index` (a contradiction with no shared word and no shared
  subject is found during ingest only with the index).
- worker: `erasing_one_side_closes_the_conflict_as_withdrawn_and_its_question`,
  `three_sided_conflict_stays_open_after_one_side_is_erased`.
