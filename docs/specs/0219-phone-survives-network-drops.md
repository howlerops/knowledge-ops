# 0219 (code): the phone app survives ordinary network and session hiccups

- **Wave:** 115
- **Crates:** none (`apps/ui`)
- **Depends on:** 0208, 0212
- **Plan reference:** gap audit 2026-12-14, gap 7 and `areas/05-ui-ux.md` #1-6 and #9; the draft item of gap 4

## Goal

A person on a train, in a lift or with the phone in a pocket keeps working. A failed first look at the
server is not "signed out", a session that ends mid-question keeps the question, a locked phone does not
turn a finished answer into an error and a paid second ask, every request gives up after a sensible time,
an offline phone says so, and errors read as plain sentences with a way to try again. Unsaved document
drafts belong to the person who wrote them and leave the device on sign-out. On an iPhone, fields do not
zoom the page, the keyboard does not hide Save in the document editor, and the controls the audit measured
at 32 points are 44 under a finger.

## Files you own

`apps/ui/src/state/**`, `apps/ui/src/api/client.ts` (shared with another worker: kept separate),
`apps/ui/src/screens/**` except `SignIn*.tsx`, `DevPanel.tsx` and the Settings MCP token section,
`apps/ui/src/ui/**` (the brief's "components"), `apps/ui/host.js`, `apps/ui/tests/network.test.mjs`,
`apps/ui/tests/run.mjs`, `apps/ui/tests/mock-api.mjs` (shared), and a one-line mount in `apps/ui/src/App.tsx`
(see Deviations in the report).

## Public API (contract)

TypeScript, `apps/ui/src/api/client.ts`:

    export function describeError(e: unknown): string          // plain sentences (rule 7)
    export function isNetworkError(e: unknown): boolean        // status 0 and not an abort
    export const REQUEST_TIMEOUT_MS: number                    // 30 000, JSON and raw requests
    export const STREAM_IDLE_MS: number                        // 60 000 without a byte ends a stream
    export function setRequestTimeouts(request: number, streamIdle: number): void  // tests and slow links

`apps/ui/src/state/session.ts`:

    export const serverUnreachable: Signal<boolean>   // the first look could not reach the server
    export function retryStart(): void                // "Try again" on the unreachable card

`apps/ui/src/state/net.ts` (new):

    export const online: Signal<boolean>              // navigator.onLine, followed
    export const keyboardInset: Signal<number>        // points the on-screen keyboard covers
    export function onResume(fn: (awayMs: number) => void): () => void

`apps/ui/src/state/thread.ts`: `recoverTurn(turnId: number): Promise<boolean>`, `heldQuestion()`.

`apps/ui/src/state/docs.ts`: `setDraftOwner(person: string | null)`, `forgetAllDrafts(): Promise<void>`.

## Behaviour

1. **First load.** `GET /auth/config` that fails with no answer (network, timeout) or a 5xx is not "an older
   server": the screen shows "Can't reach the server" with Try again, never the Dev token box. Only a 404
   means an older server (dev tokens only). The first look is tried again by itself with backoff (1, 2, 4,
   8, 16, then every 30 seconds) and at once when the browser comes back online.
2. **Only a 401 is signed out.** `GET /v1/me` on the first look that fails with no answer or a 5xx shows the
   same card and retries; a 401 (or another refusal) shows the sign-in card as before.
3. **A session that ends mid-send** keeps the question just typed and its attached files in memory, keyed
   by the person. After the same person signs in again they are back in the composer with a note "Your
   question was kept. Send it when you're ready."; a different person never sees them; signing out drops
   them.
4. **A broken answer stream** (the connection dropped, or the stream ended without an answer) reads the
   thread from the server: if the turn was saved, it replaces the error. "Try again" reads the saved
   answer first and asks again only when there is none. When the tab becomes visible again, any turn that
   broke is recovered the same way.
5. **Back to the tab after a while** (30 seconds hidden) refreshes the conflict count, the Recent list, the
   open thread (when nothing is running) and the open Vault list.
6. **Timeouts.** Every JSON or raw request gives up after `REQUEST_TIMEOUT_MS`; an answer stream gives up
   after `STREAM_IDLE_MS` without a byte. A file upload has no total limit.
7. **Plain errors.** No answer: "Can't reach the server. Check your connection and try again." Offline:
   "You're offline. Check your connection and try again." Timeout: "The server took too long to answer.
   Try again." 5xx: "The server had a problem. Try again in a moment." 429: "Too many tries. Try again in a
   moment." A 4xx with no message of the server's gets a plain sentence by status; a 4xx the server
   explained keeps the server's words.
8. **Offline.** While `navigator.onLine` is false a calm banner says "You're offline. Changes will need a
   connection." and the screens keep what they have.
9. **Retry.** Loading the thread, the questions, the ontology, the members list, the interviews list,
   the memory list and the model settings each offer Try again when they fail.
10. **Drafts.** Unsaved document drafts are kept under the person's id (`ko.doc-draft.<person>.<item>`); a
   draft of someone else, or from before this change, is never shown. Signing out removes every document
   draft from the device; a session that ends by itself keeps them for the same person.
11. **iPhone.** Text fields are 16 px on a phone or touch device (Safari zooms below 16). While the
   on-screen keyboard covers the page, the document editor's Save version row sits just above it. The
   thread and block "..." menus, the Members row menu, the phone Share button, the Confidential lock, the
   lock toggle, the toast close, the Share role and remove controls and the answer's Try again are at least
   44 by 44 under a finger.

## Acceptance tests (`apps/ui/tests/network.test.mjs`)

- `net_config_network_failure_shows_cant_reach_not_dev_token` (1)
- `net_config_502_then_recovers_by_itself` (1)
- `net_me_502_keeps_signed_in_person_out_of_sign_in_card` (2)
- `net_me_401_shows_sign_in` (2)
- `net_session_end_keeps_question_and_files_for_that_person` (3)
- `net_session_end_question_not_shown_to_someone_else` (3)
- `net_broken_stream_reads_the_saved_answer` (4)
- `net_try_again_reads_saved_answer_before_asking` (4)
- `net_tab_visible_again_refreshes_lists` (5)
- `net_broken_stream_is_recovered_when_the_tab_is_shown` (4)
- `net_request_timeout_gives_plain_error_and_retry` (6, 7, 9)
- `net_stream_idle_timeout_marks_the_turn_broken_and_try_again_asks_again` (4, 6)
- `net_offline_banner_and_plain_error` (7, 8)
- `net_502_error_text_is_plain_and_retry_loads` (7, 9)
- `net_doc_drafts_keyed_by_person_and_cleared_on_sign_out` (10)
- `net_phone_fields_are_16px` (11)
- `net_phone_tap_targets_are_44` (11)
- `net_keyboard_keeps_save_above_it` (11)

## Out of scope

A resumable answer stream (`Last-Event-ID`), undo in toasts, screen-reader announcements (audit #7-8), and
hiding the tab bar under the keyboard (the shell is not in this item's files). A test on a real iPhone.
