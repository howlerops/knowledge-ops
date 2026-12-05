# ADR 0004: nsh TSX web build spike

- **Status:** accepted 2026-12-02 by the owner: option (a) for the M1 web UI under the listed conditions; conventional web UI remains the fallback
- **Date:** 2026-12-02

This ADR recommends; the owner decides. Every finding carries one tag:
**[run]** verified by running it, **[src]** read in the nsh source tree, **[docs]** read in the
nsh docs (as shipped in the repository, `website/docs`), **[nd]** not determined.
Subject: nsh 0.8.0 (`longbridge/nsh` commit `01948fb`, tag `v0.8.0` dated 2026-12-02), Apache-2.0.

## Context

`docs/PLAN.md` picks nsh with TSX as the UI for web, desktop and mobile (one codebase), and
lists nsh's immaturity as a risk (v0.8, no stability guarantee, little agent training data).
Spec 0003 asks whether it can deliver the web UI: streaming from the server, `fetch` to a JSON
API, long lists, multilingual text input, microphone capture, OAuth redirect sign-in, routing
and deep links, a component set, token storage, and what the maturity signals say.

Two corrections to the premise. First, on the web a TSX app does **not** run on QuickJS: it
runs as ES modules on the browser's own JavaScript engine, with the shared Rust engine (layout,
state, components) compiled to WebAssembly [docs: web.md "What runs where"]. Second, the web
output is not native DOM layout: every view is an absolutely positioned element at the frame
that nsh's Rust layout engine (Taffy) computed, and text is measured in Rust with the browser's
`measureText` [docs]. Only the desktop and mobile targets use QuickJS-style embedded VMs [nd].

## What was done

1. Read the installer (`https://nsh.dev/install.sh`, 8.5 KB, identical to
   `website/public/install.sh` in the clone) before running it. It downloads the GitHub release
   tarball for the platform, verifies a sha256 file, and extracts it into `$NSH_INSTALL_DIR`
   (default `~/.nsh`), symlinking `nsh` into `~/.local/bin`. Nothing else. I ran it with `HOME`
   and `NSH_INSTALL_DIR` pointed into the scratch directory. It installed `nsh 0.8.0 (9a8afff)`,
   513 MB on disk (Linux GTK runtime). [run]
2. `nsh init hello --template ts` worked. It creates `App.tsx`, `App.test.tsx`, `nsh.json`,
   `tsconfig.json`. [run]
3. `nsh package App.tsx --target web` with the **released** binary **failed**: the first web
   build downloads a `web` component from the GitHub release, and the CLI's own TLS stack
   rejected the sandbox proxy certificate (`io: invalid peer certificate: UnknownIssuer`). This
   is an environment problem, not an nsh defect, but it means the released CLI cannot build for
   web behind a TLS-inspecting proxy without trust configuration. I tried one documented fix
   (pointing the standard CA environment variable at the proxy bundle); the session's permission
   system denied it, so I did not retry or work around it. [run]
4. Built the CLI from source instead: `cargo build --release --locked -p nsh-cli` in a shallow
   clone, **24 min 40 s** on a shared 4-core machine that other agents were also building on;
   so treat the time as an upper bound. Then `nsh package App.tsx --target web` built the web
   runtime from source in **5 min 39 s**, and packaged the hello app in 12.7 s. Rebuilds after
   that took 0.5 to 1.4 s for the runtime and about 25 s for packaging. [run]
5. Built a probe app (`App.tsx`, about 45 lines) and served the static output with a 40-line
   Node server that also implements `/api/items` (JSON), `/api/sse` (chunked text) and a
   `/ws` WebSocket endpoint. Loaded it in Chromium via Playwright and read the DOM. [run]
   The probe source and server are in the scratch directory
   (`.../scratchpad/nsh-spike/work/probe/`), not in the repository.

## Findings per question

### 1. Create, build, serve; size

- Create: `nsh init <dir> --template ts|mixed|rust`. Build for web: `nsh package App.tsx
  --target web` writes a static site to `.nsh/out/<Name>/` (index.html, manifest, hashed
  `nsh.<digest>.wasm`, JS, precompressed `.br` and `.gz`). Dev server: `nsh run --target web`
  with hot updates for TSX [run for package; docs for dev server].
- Serving: any static host. Needs `application/wasm`, `Cache-Control` as documented, and a
  rewrite of extensionless HTML GETs to `index.html` for deep links [docs]. My Node server
  followed that rule and it worked [run].
- Size, measured, hello app (counter): `nsh.wasm` 4.46 MB raw, 1.53 MB gzip, 1.14 MB brotli;
  runtime JS 225 KB (72 KB gz). Total directory 5.8 MB including precompressed copies. [run]
  Matches the docs' "about 1.1 MB" claim only for brotli of the wasm [docs, run].
- Size, probe app (List, DataTable, TextView, DiffView, Input, fetch, WebSocket): `nsh.wasm`
  8.38 MB raw, 2.68 MB gzip, 1.92 MB brotli, plus a 1.8 MB (0.38 MB brotli) math side module
  and a 0.92 MB syntax bundle fetched only when code is highlighted. Uncompressed total
  11.8 MB; the packager reported 11.3 MB. First paint with all probes finished took about
  4.1 s in headless Chromium on a loaded machine (not a benchmark). [run]
- `--shared-runtime` lets several apps share one runtime for a site [docs].
- `nsh package` printed that even the hello app needs a CSP of `script-src 'self'
  'wasm-unsafe-eval' blob: 'unsafe-inline'` ("it loads a native module whole"). A stricter
  policy needs `'wasm-unsafe-eval'` only if the app avoids whole-module imports [run, docs].

### 2. Capabilities we need

| Need | Result | Evidence |
|---|---|---|
| Plain `fetch` to a JSON API | Works. Relative URLs resolve against the page. | [run] |
| Streaming (SSE-style) | Works through `fetch` + `response.body.getReader()`: 4 chunks received incrementally and fed to a markdown view. There is **no `EventSource`** global. Request-body streams are buffered, not streamed, on web. | [run] chunks; [docs] no EventSource, request bodies |
| WebSocket | Works: `new WebSocket("ws://...")` received two server frames and sent one. Needs a `network` capability naming the host. Docs are inconsistent: `globals.md` says WebSocket is a native-host global, `standard-modules.md` says browser apps get it too; the latter is correct. `location` is not available inside the TSX realm (my first attempt used `location.host` and failed); use absolute URLs or `host.call`. | [run] |
| Long scrolling lists | `List` is virtualized and recycling: 20,000 rows produced 703 DOM nodes in total. `DataTable` over 20,000 rows rendered. Frame rate and memory under fast scroll were not measured. | [run] DOM count; [nd] performance |
| Text input with IME | `Input` is a real DOM input. A CDP-simulated IME composition ("ni" then commit "你") fired `onCompositionChange` (`composing=true:ni`, then `false`) and committed text reached `onChange`. Simulated by Chromium's `Input.imeSetComposition`, not a real OS IME. CJK line breaking is implemented; **no bidirectional reordering** beyond paragraph direction (Arabic/Hebrew mixed text is a risk). | [run] simulated; [docs] bidi |
| Microphone capture | **Gap.** The only audio feature is `Speech` (dictation in the optional `nsh-extra` crate, `--features speech`), which wraps the browser's Web Speech API and returns *text*. There is no raw audio capture, recording or upload API in TSX. In Chrome the recognition runs on Google's online service; Safari uses its own. A WebView can request `getUserMedia`, but that is another page. Rust components can call browser APIs through wasm-bindgen (`MediaRecorder`, `getUserMedia`), which would work in principle but needs Rust in the app. I did not build `nsh-extra` or any audio path. | [docs]; capture via Rust [nd] |
| OAuth redirect sign-in | **No helper.** There is no OAuth/OIDC module. On web, a full-page redirect works mechanically: the app can be loaded at any path (`web.base` + SPA rewrite), and `UrlScheme.url()` returned the deep path. On native, `next_url_scheme_open_for` (Rust) waits for a custom-scheme callback. The sign-in flow itself was not built. | [run] deep-path load; [docs] native flow; OAuth [nd] |
| Routing and deep links | Works. With `"web": {"base": "/"}` loading `/sports/football` started the app and `UrlScheme.url()` returned `http://127.0.0.1:8931/sports/football`. Pushed pages and dialogs become browser history entries; `UrlScheme.setUrl` sets addresses. Without `web.base` the relative asset URLs break on nested paths. | [run] |

### 3. Component set

Present in the source and docs [src, docs]: `List`, `DataTable` (virtual rows and columns, sort,
resize, selection, paged serving), `Table` (a11y semantic table for small tables), `Dialog`,
`AlertDialog`, `Sheet`, `Popover`, `Menu`, `Tabs`, `Select`, `Combobox`, `Command`, `Tree`,
`DatePicker`, `Input`, `NumberInput`, `Editor` (code editor), `RichEditor`, `TextView`
(Markdown/HTML, built for streaming AI replies), `DiffView` (side-by-side/unified, word-level,
per-hunk accept/revert, review annotations), `Plot`, `Toast`, `Terminal`, `Canvas`, `WebView`.
Rendered in Chromium and looked at: `List`, `DataTable`, `TextView` (streamed markdown with
heading, bold, bullet), `DiffView` (side by side, changed line and added line coloured),
`Input`. [run] Not rendered: forms with validation, `Dialog`, `Tabs`, `Select`, `Combobox`.
Design is app-owned: components are unstyled behaviour plus Tailwind classes and a theme, so
the product needs its own design system on top [docs].

### 4. Auth tokens and storage on web

- `Storage` is `localStorage` under keys `nsh:<app id>:...`, strings only, **5 MB** cap, shared
  across tabs, plaintext. Round trip verified. [run, docs]
- There is **no secure or keychain storage module** in the TSX API surface I read; the
  desktop/mobile equivalents of `Storage` are plain `storage.json` files [docs, src grep; a
  module I did not find is possible: nd].
- Cookies: requests carry cookies to the page's own origin only (`credentials:
  "same-origin"`), so an HttpOnly session cookie works if the API is **same-origin** with the
  app (reverse proxy or path routing). A cross-origin API needs CORS and bearer tokens held in
  JS-readable `localStorage`/memory [docs]. This interacts with the plan's single `api` crate
  edge and its tenancy invariant: choose same-origin hosting.
- Capabilities (`nsh.json` `network.hosts`) restrict which hosts the app may call and add a
  `connect-src` CSP. Host patterns take no ports (a `127.0.0.1:*` pattern was rejected with a
  warning and not granted); a hostname grants all its ports. [run]

### 5. Maturity signals

- Tag dates (read from git): v0.1.0 2026-10-17, v0.2.0 10-22, v0.3.0 10-26, v0.4.0 11-04,
  v0.5.0 11-11, v0.6.0 11-18, v0.7.0 11-25, v0.7.2 11-27, **v0.8.0 12-02**. Fourteen tags
  including a nightly in about **six and a half weeks**; the project is under two months old.
  [src]
- Compatibility: `docs/compatibility.md` promises that an app built for a compatible release
  runs on every later one and describes enforcement via a separate repo `nsh-compat`. That
  repo's README on `main` says **"No release is recorded yet: nothing is frozen."** and
  `docs`: "Between releases, an API that only main has may still change." So the promise is
  designed but not yet in force. [src]
- Breaking changes between 0.7 and 0.8: not determined (no changelog file in the tree and the
  GitHub releases/issues API was blocked for this session: HTTP 403 "GitHub access ... not
  enabled", so I could not read release notes, open issues or the web-target issue labels).
  [nd]
- Documentation: broad and detailed (about 55 doc pages, one per element, per platform, plus
  `llms.txt`, an MCP docs server at `mcp.nsh.dev`, and agent skills in `skills/nsh`). It is
  strong for agent use. Docs were occasionally inconsistent with behaviour (WebSocket note
  above). [src, docs, run]
- Known limits listed by the docs for web [docs]: screen-reader status not detectable;
  `WebView` of other sites is a restricted iframe; clipboard read needs HTTPS; no bidi
  reordering; native components must be registered by the host page; no browsers before Safari
  16.4 / Chrome 97 / Firefox 108.
- Build cost: no prebuilt web runtime reachable here (item 3), source build total about 30
  minutes cold on shared CPUs [run]. CI will need caching or the released CLI.

### 6. Hello-world build (what happened, in order)

Installer ok; init ok; package with released CLI failed on TLS (proxy CA); source build of the
CLI ok (24 m 40 s); web runtime built from source ok (5 m 39 s); hello packaged (5.8 MB); probe
app packaged (11.3 MB), served, loaded and exercised in Chromium. First probe build failed on
import and prop mistakes of mine (`Input` lives in `nsh/base`, not `nsh`; `DiffView` takes
`oldValue`/`newValue`), which the compiler reported clearly. All [run].

## Gaps, by severity

| # | Severity | Gap | Evidence |
|---|---|---|---|
| G1 | High | **Voice interviews**: no raw audio capture in TSX; `Speech` is browser dictation (Chrome sends audio to a third-party service), which conflicts with tenant data-region and consent controls in the plan, and gives no audio for our own STT/diarisation. Needs Rust + wasm-bindgen or a plain-web side page. | docs |
| G2 | High | **Maturity**: under two months old, 14 tags, nothing frozen in `nsh-compat`, breaking changes possible at any release; agent training data is thin. | src |
| G3 | High | **No secure token storage on web**; sign-in design must use same-origin HttpOnly cookies, and the API must be served same-origin. No OAuth helper. | docs, run |
| G4 | Medium | **Payload**: 1.1 MB brotli for a counter, 1.9 MB brotli (8.4 MB raw) for a data-heavy screen set, single-digit seconds to first paint on a loaded machine. Acceptable for an authenticated app, poor for anything public. | run |
| G5 | Medium | **CSP**: packaged apps need `'unsafe-inline' blob:` for scripts when a native module is loaded whole (the hello app was told so). Weakens the strict CSP we would want for ISO 27001/HIPAA evidence. Whether avoidable in a real app: not determined. | run |
| G6 | Medium | **Accessibility and browser integration**: layout is absolutely positioned elements, ARIA is generated from props, `screenReaderEnabled()` is always false. No screen reader, browser translate, find-in-page or password-manager test was done. | docs; nd |
| G7 | Medium | **Release CLI cannot fetch the web component through a TLS-inspecting proxy**; source build is about 30 minutes. | run |
| G8 | Medium | No `EventSource` and no bidi text reordering; streaming works via `fetch` only and reconnect logic is ours. | docs, run |
| G9 | Low | Docs inconsistencies (WebSocket global), `location` unavailable in the app realm. | run |
| G10 | Low | Everything in the product UI (design system, forms, i18n glue) is ours to write: components are unstyled. | docs |

## Decision

Proposed, not decided; the owner chooses. Recommendation **(a) for the M1 web UI only, under
conditions, with (c) as the pre-agreed fallback; do not adopt (b)**.

- The web target does what the M1 UI needs: JSON `fetch`, streamed text into a markdown view,
  WebSocket, virtualised lists and tables, a diff view, IME-capable inputs, deep links. This is
  verified by running, not just read.
- The risks are not technical blockers for M1 but stability, voice and auth design. They are
  real enough that the UI must be isolated: the TSX app should talk to the API only through the
  generated OpenAPI/TypeScript client the plan already calls for, keep business logic out of
  the UI, and pin the nsh version (no tracking of `main`).
- (b) is the most expensive option: two UIs. It only makes sense if voice capture (G1) or
  stability (G2) fails the gates below, and M4 (desktop/mobile) is far enough away to wait.
  Native targets were **not** tested in this spike, so (a) "for all targets" is unproven.
- Conditions, to be checked before M1 UI specs are frozen: (1) serve the UI and API
  same-origin and use HttpOnly cookies, no tokens in `Storage`; (2) confirm in a follow-up
  that `nsh package` can emit a CSP without `'unsafe-inline'` for the real app; (3) decide the
  voice path before M2 (a small Rust component using `getUserMedia` or a non-nsh page), with a
  one-day proof of concept; (4) re-check `nsh-compat` has a recorded release, or accept
  upgrade work at each bump; (5) keep a thin UI so that the fallback (conventional web UI on
  the same API) costs weeks, not months.

## Consequences

- If accepted: the UI spec can assume `fetch` + `fetch`-stream + WebSocket, `List`/`DataTable`,
  `TextView`, `DiffView`, `Dialog`; it must specify its own design tokens and form patterns.
- Hosting is constrained to same-origin API and static UI behind one edge; deep links need an
  SPA rewrite and `web.base`.
- CI needs either the released CLI with CA trust, or a cached source build (about 30 min cold).
- Wave plan impact: add a voice proof of concept task before M2; add a tracked task for the
  CSP check; the plan's nsh risk stays open.
- If the owner rejects (a): (c) uses the same API and the generated TypeScript types; nothing
  in the crates changes.

## Alternatives considered

- **(a) nsh TSX for all targets**: unproven off the web, and G1/G2 apply to every target.
  Recommended only for the M1 web UI.
- **(b) nsh for desktop/mobile, conventional web UI**: two codebases from M1; weaker payoff
  while desktop/mobile is an M4 item.
- **(c) conventional web UI only**: lowest risk and most agent training data; loses the
  single-codebase goal. The fallback; the owner's call.

## What was not verified

Fast-scroll frame rate and memory; real OS IME; a real OAuth round trip; `nsh-extra` Speech or
any microphone path; a screen reader; Safari and Firefox (only Chromium run); iOS, Android,
desktop builds; release notes, open issues and the web-target issue list (GitHub API blocked
for this session); `v0.7` to `v0.8` breaking changes; `Dialog`, `Tabs`, `Select`, forms.

## Side effects of the spike (disclosed)

- Installed the toolchain only under a scratch `HOME`. Large build output was removed.
- Running `rustup target list` inside the nsh clone triggered its `rust-toolchain.toml`: the
  shared machine's `stable` Rust toolchain was updated from 1.97 to 1.100.1 and mobile
  targets plus `wasm32-unknown-unknown` were added to the global rustup. `1.97.1` is still
  installed. Other agents building in this checkout may have used the new compiler.
- No file in this repository other than this ADR was written; no git state was changed.
