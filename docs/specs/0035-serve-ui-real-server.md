# 0035: Serve the UI from the server and run it against the real API

- **Wave:** 15
- **Crates:** `ko-api`; `apps/ui`
- **Depends on:** 0033, 0034; ADR 0004 (same-origin requirement)

## Goal

The UI has only ever talked to a mock. This spec serves the built UI from the API server on
the same origin, aligns the UI with the real payloads, and adds a browser test that drives
the real server (with a scripted model) so mock and server can no longer drift apart.

## Files you own

- `crates/api/**`, `apps/ui/**`, `docs/adr/0008-ui-build-notes.md`

## Changes

1. `ko-api`: when `KO_UI_DIR` is set (or `ApiState.ui_dir`), serve that directory's files at
   `/`, with `index.html` for any path that is not `/v1/*`, `/mcp` or `/healthz` and does
   not match a file (so deep links work). Correct content types (including `.wasm` and
   precompressed `.br`/`.gz` siblings when the client accepts them), `Cache-Control:
   immutable` for content-hashed files and `no-cache` for `index.html`. API routes are
   unaffected. A missing directory is a startup error, not a silent 404.
2. Security headers on UI responses: `X-Content-Type-Options: nosniff`,
   `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, and the tightest
   `Content-Security-Policy` the nsh bundle runs under (ADR 0004 found it needs
   `'wasm-unsafe-eval'`, `blob:` and `'unsafe-inline'` for scripts; verify and record what
   is really required; `connect-src 'self'`).
3. A test-only binary or example in `ko-api` (`ko-server-scripted`): the in-memory runtime
   with a scripted model (the handler from `tests/common`), `KO_UI_DIR`, and a small
   seeded tenant (people with different roles, an ontology, a few claims including a
   confidential one, an open conflict, a shared thread). Not for production use; says so
   on startup.
4. `apps/ui`: align `src/api/types.ts` and the client with the real responses (the server
   agent's notes in the 0033 landing and `crates/api/src/chat.rs`, `views.rs` are the
   truth): the `noted` event's `kind` from spec 0034 replaces polling `/v1/memory`; real
   field names for threads, turns, captures, ratings, people. Then align `mock-api.mjs` to
   the same shapes so both suites test one contract.
5. `apps/ui/tests/real.test.mjs`: Playwright against `ko-server-scripted` serving the built
   UI on one origin: sign in; ask and see ack, steps, answer, citations; follow-up in the
   thread; a preference shows "I'll remember that" and appears on the Memory page; a company
   statement shows the save card, and after saving a second person's question cites it;
   "this is wrong" opens a conflict that appears on the Conflicts screen; share a thread
   and view it as the viewer, including a hidden turn; a member sees the Ledger row locked;
   reload on a deep link restores the thread. One command runs it (README).
6. Add thread rename and delete to the UI (routes exist): inline rename in the thread
   header, delete from a menu with a confirm step.
7. Screenshots from the real-server run: `real-ask.png`, `real-thread.png`,
   `real-memory.png`; look at them and iterate as in spec 0031.

## Acceptance

- Root workspace fmt, clippy and tests green; the static-serving behaviour has unit tests
  (file, deep-link fallback, API precedence, content types, headers, missing directory).
- `node apps/ui/tests/run.mjs` (mock) and the real-server suite both pass; every difference
  found between mock and server is listed in the report.

## Out of scope

Cookie sessions and real sign-in, production deployment, a CDN.
