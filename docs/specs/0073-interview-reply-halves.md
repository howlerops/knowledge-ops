# 0073: The interview crate offers the two halves of a reply

- **Wave:** 33
- **Crates:** `ko-interview`, `ko-worker`
- **Depends on:** 0062
- **Plan reference:** `docs/adr/0013-*` (interview replies are queued work)

## Goal

Since spec 0062 a reply is stored at once and the interviewer's next message is produced
by queued work. `crates/worker/src/tenant/interview_work.rs` therefore carries its own copy
of the interviewer prompt and next-message logic (`crates/worker/AGENTS.md`: "duplicates
`ko-interview`'s until that crate offers store-reply and next-message halves"). Two copies
of a prompt drift. After this spec there is one.

## Files you own

`crates/interview/src/session.rs` and other files of `crates/interview/**` except
`src/erase.rs` and the `mod`/`pub use` lines another worker (0072) adds to `src/lib.rs`;
`crates/worker/src/tenant/interview_work.rs`; `crates/worker/tests/` files that test
interview work; the AGENTS.md of both crates (your sections).

## Public API (contract)

`Sessions::store_reply(&self, ctx: &TenantCtx, session, text, now) -> Result<.., InterviewError>`
stores the interviewee's message and nothing else (no model call).
`Sessions::next_message(&self, ctx: &TenantCtx, session, upto, now) -> Result<.., InterviewError>`
makes the model call and stores the interviewer's next message. Choose the exact argument
and return types from what the worker needs today; `Sessions::reply` stays and is the two
in sequence.

## Behaviour

1. No behaviour change: the HTTP contract of spec 0062 (202, `work`, `?wait=`, `/retry`),
   the prompt text sent to the model and the stored nodes are the same as before. Show it:
   a test captures the model request before and after for the same session and compares.
2. The worker calls the two halves and holds no prompt text of its own.
3. A failed `next_message` leaves the stored reply in place and can be retried; a retry
   does not store the reply twice or produce two interviewer messages.

## Acceptance tests

- `store_reply_makes_no_model_call`
- `reply_is_store_reply_then_next_message`
- `the_worker_sends_the_same_request_the_interview_crate_does`
- `a_retried_next_message_does_not_duplicate`
- every existing interview and interview-work test passes unchanged.

## Out of scope

Changing the prompt. `complete`.
