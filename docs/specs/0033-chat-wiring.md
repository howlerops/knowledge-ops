# 0033: Chat over the API, the learning loop wired, and the UI on real threads

- **Wave:** 13
- **Crates:** `ko-interview` (agenda only), `ko-worker`, `ko-api`; `apps/ui`
- **Depends on:** 0026, 0030, 0031, 0032

## Goal

Expose spec 0032 to people and close the loops it opened: thread, memory, capture,
correction and rating endpoints; the worker running the slow parts; gaps and popularity
feeding the agenda and the summaries; and the UI using server threads instead of an
in-memory list. Ends with the M3 demo test.

## Files you own

Two agents, disjoint lanes:

- **A (Rust):** `crates/interview/src/agenda.rs`, `crates/interview/tests/agenda_*.rs`,
  `crates/worker/**`, `crates/api/**`
- **B (UI):** `apps/ui/**`, working against the routes below (mock API first; then the
  real server if A has landed)

## A. Server

`ko-worker`:

- `TenantRuntime` gains `chat: ChatEngine`. New jobs: `Remember { tenant, turn }`
  (calls `ChatEngine::remember`), and `Detect { tenant, claims }` (conflict detection for
  given claims, then settle; used after a correction).
- `TenantRuntime::chat_ask(ctx, thread, message, sink, now)`: `ChatEngine::ask`, meters
  `Questions`, enqueues `Remember` for the turn.
- `save_capture` enqueues `Ingest` for the returned source (`Cause::Human`); `correct`
  enqueues `Detect` for the returned claim.
- **Popular topics get fresher summaries:** when the worker refreshes packs after a commit,
  it builds stale packs in order of `ChatEngine::popular_subjects` (most asked first), and
  `Job::Tick` additionally rebuilds the Node packs of the top 20 subjects whose packs are
  older than 24 hours.
- **Gaps drive interviews:** `Agenda::ranked` adds `0.3 * ln(asks)` to a question's score
  (so a gap hit five times outranks a fresh one), capped at +1.0.

`ko-api` (under `/v1`, same auth and error rules; a thread the caller is not in is 404):

| Method and path | Does |
|---|---|
| `POST /v1/threads` `{title?}` / `GET /v1/threads` | create / list (with role) |
| `GET /v1/threads/{id}` | thread with turns; hidden turns as `{hidden: true, index, asker, at}` |
| `PATCH /v1/threads/{id}` `{title}` / `DELETE /v1/threads/{id}` | owner only |
| `PUT /v1/threads/{id}/people/{person}` `{role: "viewer"\|"participant"}` / `DELETE ...` | share, invite, remove (owner only) |
| `POST /v1/threads/{id}/ask` `{message}` | SSE as `/v1/ask`, plus final events `turn` (the stored turn) and, when offered, `capture` (the proposal) |
| `POST /v1/captures/{id}/save` `{confidential}` / `POST /v1/captures/{id}/dismiss` | one-click save or dismiss |
| `POST /v1/turns/{id}/corrections` `{claim, correction, confidential}` | "this is wrong" |
| `PUT /v1/turns/{id}/rating` `{rating, comment?}` | helpful / not helpful |
| `GET /v1/memory` / `POST /v1/memory` / `PATCH /v1/memory/{id}` / `DELETE /v1/memory/{id}` | the caller's memories |
| `GET /v1/memory/settings` / `PUT /v1/memory/settings` `{enabled}` | on / off |
| `GET /v1/people?q=` | people to share with: id and display name only |

`POST /v1/ask` remains (a one-shot, threadless question). `/v1/me` gains `can`: the list of
actions the person holds (`merge`, `resolve_conflict`, `manage_skill`, `admin`), so the UI
can stop guessing. MCP: `ask` accepts an optional `thread` id and returns it.

**`m3_demo`** (`crates/api/tests/m3_demo.rs`, over HTTP only): Ann asks about a customer
and then "what about their rebate?" and the second answer is about that customer; she says
"I run renewals, keep answers short" and it is noted, a memory appears in `/v1/memory`, and
her next question's model request carries it; she states a new fact, gets a capture offer,
nothing is in the graph until she saves, and after saving Ben's question is answered from
it citing her as the source; Ben flags a cited claim as wrong with a correction and a
conflict opens with a follow-up question; a gap asked three times outranks a newer gap in
`/v1/questions`; Ann shares the thread with Ben as viewer: he can read the turns he is
cleared for, sees a hidden placeholder for the one citing confidential knowledge, cannot
ask, and cannot see Ann's memories anywhere; an admin who is not in the thread gets 404
for it; Ann deletes a memory and the next request no longer carries it.

## B. UI

- Threads come from the server: the sidebar's Recent list is `GET /v1/threads` (with a
  shared marker), a thread URL is `/t/<id>`, and reload restores the conversation.
- Under a message that produced a capture offer: a quiet card "Save this to company
  knowledge?" with the text, Save, a confidential toggle, and Dismiss; after saving,
  "Saved. It will be checked against what's already known."
- "Noted" turns render as a short assistant line; when a memory was created the line reads
  "I'll remember that" with a link to Memory.
- On each source card and in the evidence panel: "This is wrong" opens a small form (what
  is right, confidential toggle); on success, "Thanks. This is now an open disagreement
  for the owner to settle."
- Helpful / not helpful buttons in the answer's footer; not helpful reveals an optional
  comment.
- A Share button in the thread header: search people, add as viewer or participant, list
  and remove. Hidden turns render as a muted row "You don't have access to this answer".
  Viewers see no composer, with the reason.
- A Memory page in the sidebar: the list grouped by kind, edit and delete inline, add one
  by hand, and the on/off switch with a plain explanation of what is remembered, that only
  the person can see it, and what happens when it is off.
- Navigation uses `/v1/me`'s `can` instead of waiting for a 403.

Playwright checks for each of the above against the mock API, and the screenshots
`thread-follow-up.png`, `capture-offer.png`, `memory.png`, `share.png`, `hidden-turn.png`.

## Out of scope

Real-time presence in shared threads, notifications, token streaming.
