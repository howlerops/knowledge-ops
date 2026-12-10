# 0029: Web UI (nsh, TSX): the M1 screens

- **Wave:** 10
- **Kind:** code (TSX, no Rust crate)
- **Depends on:** 0018; ADR 0004 (accepted)
- **Plan reference:** `docs/PLAN.md` sections 2 (UI), 6.1; `docs/adr/0004-nsh-web-spike.md`

## Goal

The first screens a person uses: ask a question and watch the acknowledgement, tool steps
and cited answer arrive; do a text interview; see and resolve conflicts; review and merge an
ontology proposal; read the ledger. Built with nsh in TSX for the web target, against the
existing HTTP API. Unstyled components are acceptable; correct behaviour and a typed client
are the point.

## Files you own

- `apps/ui/**`
- `docs/adr/0008-ui-build-notes.md` (new, short: toolchain version, how to build, what you
  found that differs from ADR 0004)

Do not edit any crate. If the API lacks something a screen needs, do not work around it
silently: list it in your report.

## Constraints (from ADR 0004)

1. Pin the nsh version (record it in `apps/ui/README.md` and wherever nsh's project file
   pins it). ADR 0004 verified v0.8.0 by building from source in this environment; the
   released CLI could not fetch its web component through the proxy.
2. Streaming uses `fetch` with a stream reader (there is no `EventSource`): parse
   `text/event-stream` yourself.
3. All API access goes through one typed client module (`apps/ui/src/api/`), written
   against the routes in `crates/api/src/routes.rs` and the payloads in `views.rs`. No screen
   calls `fetch` directly. Types are hand-written to match (a generator is out of scope) and
   listed in the README as the place to update when the API changes.
4. Auth for now: the app is served same-origin with the API. It asks for a dev token once,
   keeps it in memory only (not in storage: nsh's web storage is plaintext `localStorage`),
   and sends it as a bearer header. Cookie sessions arrive with spec 0030; isolate token
   handling in the client module so that change is one file.
5. Long lists use nsh's virtualised `List`.
6. Text inputs must work with IME composition (do not submit on Enter during composition).

## Screens

| Screen | Behaviour |
|---|---|
| Sign in | Token field; calls `GET /v1/me`; shows the person's name and roles or the error. |
| Ask | Question box; `POST /v1/ask`; renders the `ack` immediately, each `tool` step as a line as it arrives, then the answer with numbered citations (statement, probability, kind) and a "disagreement" note when open conflicts are reported; `clarify` shows the question back; `unanswered` says it was queued. A failed stream shows the error and keeps what arrived. |
| Interview | Start (topic, language) via `POST /v1/interviews` then `/start`; chat view; reply box with a "confidential" toggle; "finish" calls `/complete`. |
| Questions | `GET /v1/questions`, ranked, virtualised. |
| Conflicts | `GET /v1/conflicts`; each shows both statements; resolve with a chosen winner or "both stand" and a note (`POST /v1/conflicts/{id}/resolve`); permission errors shown plainly. |
| Ontology | Current types and relations (`GET /v1/ontology`); branches (`GET /v1/branches`); for an `ontology/*` branch the rendered diff and a merge button (`POST /v1/branches/{name}/merge`); propose form (transcript, slug). |
| Ledger | `GET /v1/ledger`: time, actor, cause, message; virtualised. |

Navigation between screens with deep links (each screen has a URL that survives reload,
except that reload requires signing in again).

## Acceptance

- The pinned nsh toolchain builds `apps/ui` for the web target with one documented command
  (`apps/ui/README.md`), and the output is a static directory.
- `apps/ui/tests/`: a Node script starts a small mock API (Node standard library only) that
  implements the routes the screens use, including a `/v1/ask` stream that sends `ack`,
  pauses, then sends two `tool` events and an `answer`; and a Playwright script (Chromium is
  preinstalled in this environment: `require('playwright')`, `chromium.launch()` with no
  options) that loads the built app and checks:
  - `ui_sign_in_shows_person`
  - `ui_ask_shows_ack_before_answer` (the ack text is visible while the stream is paused,
    before any answer text exists), then both tool lines, then the answer and a citation
  - `ui_interview_reply_roundtrip` including the confidential toggle reaching the API
  - `ui_conflict_resolve_sends_winner_and_note`
  - `ui_ontology_diff_and_merge`
  - `ui_ledger_lists_commits`
  - `ui_deep_link_survives_navigation`
  - `ui_api_error_is_shown_not_swallowed` (a 403 from resolve)
  One command runs them (`apps/ui/README.md`). They are not added to `scripts/check.sh`
  (the toolchain is too heavy for the default check); say so in the README.
- A screenshot of the Ask screen mid-stream and of the Conflicts screen saved under
  `apps/ui/docs/` (taken at deviceScaleFactor 2).
- If the toolchain cannot be built or the web target cannot do something a screen needs,
  stop, keep what works, and report precisely what failed. The fallback (a conventional
  web UI) is the owner's decision, not yours.

## Out of scope

Styling and design system, desktop and mobile builds, voice, skills and connector screens,
cookie sessions, internationalisation of the UI itself.
