# 0230: UI for conversations that answer in parallel

- **Wave:** 120
- **Crate:** `apps/ui`
- **Depends on:** 0229
- **Plan reference:** `docs/adr/0023-chat-forks-side-chats-and-runs.md` rule 5

## Goal

Ask in one conversation, open another and ask there too; both keep answering. Recent shows which
are working and which have a new answer; a finished answer elsewhere shows a small notice with
Open; coming back to the app picks up answers still running; Stop really stops.

## Files you own

`apps/ui/src/state/thread.ts`, `apps/ui/src/state/runs.ts` (new), `apps/ui/src/screens/Ask.tsx`,
`apps/ui/src/shell/Chrome.tsx`, `apps/ui/src/api/client.ts`, `apps/ui/src/api/types.ts`,
`apps/ui/src/ui/Toast.tsx` (an action button on a toast, if missing), `apps/ui/tests/mock-api.mjs`,
`apps/ui/tests/runs.test.mjs` (new), `apps/ui/tests/run.mjs`, `apps/ui/docs/runs-*.png`, this
spec, `work/items/0230.toml`.

## Behaviour

1. **Per-thread state.** The thread module keeps every opened thread's turns in a cache keyed by
   id, and one stream (and abort controller) per running thread. Opening another thread no longer
   aborts a stream; its events keep updating that thread's cached turns. `running` and `canAsk`
   are per thread: the composer of another thread is usable while one answers.
2. **Stop** calls `POST /v1/threads/{id}/stop`, then aborts the local stream; the turn shows
   "Stopped". A `409 finishing` leaves the stream running and the answer arrives.
3. **Reattach.** On sign-in, on returning to a visible tab after 30 s or more, and on opening a
   thread whose row says `running`, the UI reads `GET /v1/runs` and attaches (`GET
   /v1/threads/{id}/run`) to each working run it has no stream for; a turn rebuilt that way shows
   its question and steps so far. A `404` means it finished: the thread is read again.
   This replaces spec 0219's read-back for a turn whose run is still working.
4. **Limits.** `409 already_asking` cannot happen from the UI (the composer is disabled while
   that thread runs); `429 too_many_running` shows under the composer: "N answers are already
   running. Wait for one to finish." and the question stays in the composer.
5. **Recent.** A working row shows a small spinner (reduced motion: a dot) and the accessible
   label adds ", answering"; a row whose `last_turn_at` is newer than when the person last had it
   open shows an accent dot and ", new answer". Last-open times live in `localStorage` per person.
   On the phone the drawer button shows a dot when any row has a new answer.
6. **Notice.** An answer that finishes in a thread not on screen shows a toast "Answer ready:
   ‹title›" with **Open** (and nothing when the thread is on screen). One toast at a time; the
   latest replaces an earlier one.
7. **Working list.** When two or more runs are working, the top of Recent shows "Answering now"
   with those rows first.
8. No regressions in the existing suites; the 0219 network tests still pass.

## Acceptance tests

`apps/ui/tests/runs.test.mjs` (mock runs with a controllable delay):

- `ui_switching_threads_keeps_the_answer_coming` (1)
- `ui_two_threads_answer_at_once` (1)
- `ui_stop_stops_on_the_server` (2)
- `ui_late_stop_lets_the_answer_arrive` (2)
- `ui_reload_reattaches_a_running_answer` (3)
- `ui_too_many_running_keeps_the_question` (4)
- `ui_recent_shows_answering_and_new_answer` (5)
- `ui_answer_ready_toast_opens_the_thread` (6)
- `ui_runs_phone_light_and_dark_screens` (screenshots, overflow, touch targets)

## Out of scope

Side chats (0232). System notifications outside the app.
