# 0229: Answers run on the server: leave, come back, run several, stop for real

- **Wave:** 120
- **Crates:** `ko-chat` (a stop signal), `ko-worker` (passes it through), `ko-api` (the run registry)
- **Depends on:** 0227, 0219 (phone survives network drops)
- **Plan reference:** `docs/adr/0023-chat-forks-side-chats-and-runs.md` rule 5

## Goal

An answer is a run the server owns. Leaving the thread, locking the phone or opening another
thread does not stop it; coming back shows the work so far and the answer when it lands; several
threads can be answering at once; Stop stops the run on the server so no turn is stored.

## Files you own

`crates/chat/src/{ask.rs,types.rs,lib.rs}`, `crates/chat/tests/stop.rs` (new),
`crates/worker/src/tenant.rs` (the two chat ask methods only), `crates/api/src/runs.rs` (new),
`crates/api/src/chat.rs`, `crates/api/src/lib.rs` (routes, state wiring),
`crates/api/tests/chat_runs.rs` (new), `docs/DEPLOY.md` (one row: `KO_MAX_RUNS_PER_PERSON`),
`docs/DEPLOY-FLY.md` (the same row), this spec, `work/items/0229.toml`.

## Public API (contract)

`ko-chat`:

```rust
/// Asks a running `ask` to stop. Cloning shares the signal.
#[derive(Clone, Debug, Default)]
pub struct Stop { /* tokio::sync::watch based */ }
impl Stop {
    pub fn new() -> Self;
    pub fn stop(&self);
    pub fn is_stopped(&self) -> bool;
    /// Resolves once `stop` was called.
    pub async fn stopped(&self);
}
impl ChatEngine {
    pub async fn ask_stoppable(&self, ctx: &TenantCtx, thread: ThreadId, message: &str,
        sink: &dyn StepSink, stop: &Stop, now: DateTime<Utc>) -> Result<Asked, ChatError>;
}
// ChatError gains `Stopped`.
```

`ask` calls `ask_stoppable` with a `Stop` never stopped. `ko-worker`: `chat_ask` and
`chat_ask_with_files` gain a `stop: &Stop` argument (callers updated).

## Behaviour

1. **Stopping.** In `ask_stoppable` the answer phase races `stop.stopped()`; a stop before the
   answer engine returns is `Stopped` and nothing is stored. A stop after it returned and before
   `store_turn` began is also `Stopped`. Once `store_turn` began the turn is stored and the run
   ends normally (the registry reports `finishing` to a late stop).
2. **The registry** (`runs.rs`, process-local, in `ApiExtras`): one entry per run keyed by
   `(tenant, person, thread)` holding `started_at`, the message, the events sent so far (the same
   `{event, data}` frames the stream sends, steps included), the terminal state (`working`,
   `done`, `error`, `stopped`), the stored turn id when done, a `broadcast` sender and the
   `Stop`. A finished entry is kept 10 minutes (so a phone that comes back gets the end), then
   dropped; at most 50 finished entries per person are kept.
3. **Ask** (`POST /v1/threads/{id}/ask`) registers the run before spawning it. The SSE response
   is a subscription: the frames so far, then new ones, then it closes after the terminal frame.
   A closed response never stops the run. A second ask by the same person in the same thread while
   theirs is working is `409` code `already_asking`. More than `KO_MAX_RUNS_PER_PERSON` (default
   3, 1 to 20) working runs for the person is `429` code `too_many_running` with a message naming
   the limit. Other people in a shared thread ask as before (each has their own run).
4. `GET /v1/runs` → `{ "runs": [{ "thread", "started_at", "state", "turn": null | id,
   "message" }] }`, the caller's own runs (working first, then finished, newest first). Never
   another person's.
5. `GET /v1/threads/{id}/run` → the same SSE as rule 3 for the caller's own newest run in that
   thread (working or finished and kept); `404` when there is none.
6. `POST /v1/threads/{id}/stop` → `202 {"state":"stopping"}` when the caller has a working run
   there; `409 {"code":"finishing"}` once storing began; `404` otherwise. After a stop the stream
   sends `event: stopped` with `{}` and closes.
7. `GET /v1/threads` rows add `"running": bool` (the caller has a working run there) and
   `"last_turn_at": null | time` (the newest stored turn the caller can see). `GET
   /v1/threads/{id}` adds `"running": bool`.
8. Quota and audit are as today (counted once per ask). Erasure of a person stops their working
   runs and drops their entries.
9. A restart loses working runs (as today). `/v1/runs` after a restart is empty.

## Acceptance tests

- ko-chat: `stop_before_the_answer_stores_nothing`, `stop_after_storing_began_keeps_the_turn`,
  `ask_is_ask_stoppable_without_a_stop`.
- ko-api: `closing_the_stream_keeps_the_run_and_stores_the_turn` (3),
  `reattach_replays_steps_and_follows_to_the_end` (5), `runs_lists_only_my_runs` (4),
  `stop_stops_and_stores_no_turn` (6), `late_stop_is_finishing` (6),
  `same_thread_second_ask_is_409` (3), `run_cap_is_429` (3), `two_threads_run_at_once` (3),
  `shared_thread_other_person_cannot_watch_or_stop_my_run` (4, 5, 6),
  `thread_rows_show_running_and_last_turn_at` (7), `erasure_stops_runs` (8),
  `finished_entries_expire` (2, clock injected).

## Out of scope

UI (0230). Runs that survive a restart or move between Machines. Watching another person's run.
