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

## Spec 0031 (redesign): what nsh's web target can and cannot do

Built with: a theme file (`"theme": "theme.json"`, shadcn `cssVars` with our own token names)
plus `"tailwind"` sizes/radii/shadows in `nsh.json`; light/dark switch by themselves with the
system appearance. Worked as documented: `focus-visible:ring-*`, `hover:`, `active:`,
`transition-*`, `animate-pulse` with `animationDuration`, `createMotion` (fade and rise, slide),
`Tooltip` via the `tooltip` prop (hover and keyboard focus), `Sheet` (side left/right), `Menu`,
`Toggle` (`aria-pressed:`), `keymap.bind("/", ..., { when: "notEditing" })`, grid with
`repeat(n, 1fr)`, `windowSize()` for breakpoints, `AbortController` on `fetch` (the server sees
the stream close), inline `View`s inside `Text` (citation chips wrap with the words), multiline
`Input` with `submitBehavior="submit"` (Enter sends, Shift+Enter newline) and
`onContentSizeChange` for growth, `ViewRef.reveal` for scrolling to an element.

Equivalents and gaps:
- No inline `<svg>`: icons are SVG path data painted on a `Canvas` with `Path2D`, coloured by a
  theme token (not `currentColor`). Nothing is fetched. (Importing .svg files with `tint-*` is the
  other documented route.)
- `Button` has no `onFocus`; the citation chip is a focusable `View role="button"` with `onPress`.
- `View selectable` and `Text selectable` are not supported props in this build (warning at run
  time); answer text is selectable by the browser's default.
- No fixed sticky composer: the composer is an absolutely positioned overlay with a `bg-linear-to-t`
  fade; the thread has a spacer at its end so the last line clears it. "Pinned to bottom" is done
  with `reveal` on that spacer and `onScroll`; programmatic scrolls are ignored for 600 ms so they
  do not unpin.
- API gap: a question has only an optional `target` node id, no origin. The "From a disagreement"
  tag is shown when the target is a claim in an open conflict. `unanswered.question` is the queued
  question id or null, used for the "added to the questions" line.
- API gap: nothing tells the UI a screen is forbidden before it asks. Ledger gets its lock after
  its first 403. Ontology stays usable for reading; its proposals area says who can see them.
- The Ontology row is not locked (types are readable by members); only Ledger is.

## Spec 0033 part B (threads, learning loop, memory, sharing)

- `Popover` (nsh/base) gives the anchored Share panel, with a bottom `Sheet` below 900 px.
  `Switch` renders `role="switch"` with `aria-checked`; its track and thumb take `checked:` classes.
- An `effect` that calls into state reads that state: the address-to-thread sync in `App.tsx`
  must wrap the call in `untracked`, or a thread change re-runs it and clears the thread.
- A nested button is not possible (a source card cannot hold a "This is wrong" button inside a
  button), so the card is a bordered `View` with the press area and the text button as siblings.
  The correction form opens under the sources row, not inside the 170 px card.
- The server remembers in the background after a "noted" turn; the UI looks at `GET /v1/memory`
  up to three times (0, 1.5, 4 s) and compares ids and `updated_at` to say "I'll remember that".
- The disk of the shared build machine filled up twice during the work (parallel cargo builds):
  Playwright then failed with ENOSPC or a sign-in timeout; a rerun passed.

## Spec 0035: served by the API, tested against it

- **Same origin.** `ko-api` serves `KO_UI_DIR` as the router's fallback (`crates/api/src/ui.rs`).
  `ApiState` has no `ui_dir` field (adding one would break `backends/omnigraph`, outside this
  lane): `serve()` reads `KO_UI_DIR`, and `router_with_ui(state, dir)` is the library entry.
- **Content-security policy**, found by removing each directive and running sign-in and an ask in
  Chromium (`default-src 'none'` as the base):
  - `script-src 'self' 'wasm-unsafe-eval' blob: 'unsafe-inline'`. All three relaxations are
    needed: without `'unsafe-inline'` the page stops at "Failed to resolve module specifier
    nsh" (the runtime injects an inline import map; its text differs on every load, so a hash or
    nonce cannot name it); without `blob:` the app code (loaded from a blob URL) is refused;
    without `'wasm-unsafe-eval'` the runtime never starts. This is ADR 0004's G5, still open.
  - `style-src 'self'` is enough: nsh sets styles through the CSSOM, no inline `style`
    attributes are parsed.
  - `connect-src 'self'`: the wasm, the data files and the API. With `default-src 'none'` and no
    `connect-src` the wasm fetch is refused.
  - `img-src`, `font-src`, `worker-src` are not needed (removing them changed nothing; they are
    not granted). `manifest-src 'self'`, `base-uri 'none'`, `form-action 'none'`,
    `frame-ancestors 'none'` are kept as hardening.
  - Plus `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`.
- The packager's own message (`script-src ... 'unsafe-inline'; img-src 'self' blob: data:`) is
  stricter on images than needed and matches on scripts.
- A missing file with an extension is a 404, not `index.html` (a broken bundle must not look like
  the app); any other unmatched path is the app, so deep links work.
- The browser suite runs against `ko-server-scripted` and asserts no CSP violation or page error.
- `Composer` is a `textarea`, other fields are `input`: address both when probing the page
  (`input[aria-label=...], textarea[aria-label=...]`).

## Spec 0038 part B (Settings > Models)

- `Radio` and `RadioGroup` give the preset cards role `radio`; `Checkbox` takes its box through
  `indicatorClass` and an `indicator` child. `role="status"` is not an accepted `AccessibilityRole`
  in this build, so notices are plain text rows.
- The saved API key is never part of any state the page reads back: the field is a `masked` input
  (`type=password`), cleared after a save, and replaced by "A key is saved" plus Replace. A saved key is
  shown only for the example it was saved for.
- The answer footer cannot hold the model name on a phone (it was cut to "Answere..."): below 600 px wide the
  attribution has its own line (`windowSize`); `font-mono` did not change the face of model names, so they
  are in the normal face.
- Under load (the other agent's cargo builds), existing sign-in-on-a-deep-link checks timed out now and
  then in both suites and passed on a rerun.
