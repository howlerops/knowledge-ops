# ADR 0008: UI build notes (spec 0029)

- **Status:** informational, written by the worker for 0029
- **Date:** 2026-12-02

## Toolchain

nsh 0.8.0 (`longbridge/nsh` v0.8.0, commit `01948fb`), built from source in a scratch
directory outside the repository (`cargo build --release --locked -p nsh-cli`, about 20 min
on a shared 4-core machine). `nsh package App.tsx --target web` then builds the web
runtime from source on first use (4m19s to 5m, needs the `.cargo-lock` marker next to the
binary so the CLI recognises a checkout build, and the `wasm32-unknown-unknown` target that
the checkout's `rust-toolchain.toml` installs). Re-packaging the app takes about 11 s.
The released CLI cannot fetch its web component through the TLS-inspecting proxy
(`UnknownIssuer`); setting `SSL_CERT_FILE` to the proxy bundle did not help (the CLI does not
read it). `nsh check` has the same problem: it downloads TypeScript 7 from npm and fails
the same way. Types were checked with the preinstalled `tsc` 6.0.2 against `.nsh/types`
(`tsc -p apps/ui`, clean); nsh's own bundler reported no errors.

Build: `nsh package App.tsx --target web` in `apps/ui` (output `.nsh/out/KnowledgeOps`,
6.3 MB, 23 KB of app JS). Tests: `node apps/ui/tests/run.mjs`. See `apps/ui/README.md`.

## Differences from ADR 0004

- Same-origin relative `fetch` needs no `network` capability: the packaged page declares
  `capabilities: null` and the calls worked. (0004 declared `127.0.0.1` for its probe.)
- `fetch` with method, headers and body, and `response.body.getReader()` with
  `TextDecoder({stream: true})`, work as 0004 found; an SSE frame split mid-line across
  chunks parsed correctly.
- `UrlScheme.setUrl(path, {history: "push"})` makes real history entries: Playwright
  `goBack`/`goForward` and the `UrlScheme.on("change")` event drive the screens, and a deep
  link with a query (`/ontology?branch=...`) loads at once.
- Rendering is not DOM layout: text sits in absolutely positioned elements, and a label
  appears twice (an `aria-label` on the drawn text, and on the `<input>`). Tests therefore
  address fields as `input[aria-label=...]`. `Button` renders `role="button"` with its
  `accessibilityLabel`; `Switch` renders `role="switch"`.
- `List` virtualised 2000 questions and 200 ledger rows (checked: fewer than 1500 DOM
  nodes on the page).
- IME: a CDP-simulated composition followed by Enter did not submit even with the app's
  own guard removed (checked by temporarily disabling it), so nsh's `Input` itself does not
  fire `onSubmit` for that sequence. The guard in `src/state/composing.ts` stays as
  protection for real IMEs (Safari sends Enter just after the composition ends); a real OS
  IME was not tried.
- CSP: the packager still says the page needs `script-src 'self' 'wasm-unsafe-eval' blob:
  'unsafe-inline'` (G5 of ADR 0004 is not resolved by this app).

## API gaps found

- `GET /v1/branches`, `/v1/ledger` and branch diffs need the merge permission; a member sees
  a 403 on those screens (shown plainly). There is no "can I merge" flag on `/v1/me`, so the UI
  cannot hide the screens in advance.
- `POST /v1/interviews/{id}/start` takes `consent`; the UI sends `false` (text interviews
  do not need it). Voice consent UI is out of scope.
- No endpoint lists a person's interviews, so the Interview screen cannot resume one after
  a reload (it keeps the conversation only in memory).
- `ontology_diff` is rendered text, so the Ontology screen colours its `+`, `-` and `~`
  lines instead of using nsh's `DiffView` (which needs both versions).
- Ledger `actor` and `cause` are free-form JSON (string or one-key object); the UI prints
  them as `key value`.
