# apps/ui: the web UI (nsh, TSX)

The M1 screens (spec 0029) in the chat-first design of spec 0031: sign in, ask (streamed, with
evidence panel), interviews, open questions, conflicts, ontology (diff and merge), ledger. TSX on [nsh](https://github.com/longbridge/nsh), web
target, talking to the HTTP API of `crates/api`.

## Pinned toolchain

- **nsh 0.8.0** (`longbridge/nsh` tag `v0.8.0`, commit `01948fb`). The version is pinned
  here and in `docs/adr/0008-ui-build-notes.md`; `nsh.json` has no version field. Never
  track `main`.
- Node 22 and Playwright with Chromium (for the tests only). No npm dependencies.
- `tsc` (any recent TypeScript) can check types against `.nsh/types`: `tsc -p .` in this
  directory. `nsh check` itself could not be used where the proxy blocks its TypeScript
  download (see the ADR).

## Build (one command)

From `apps/ui`:

    nsh package App.tsx --target web

The static site is written to `apps/ui/.nsh/out/KnowledgeOps/` (git-ignored; about 6.8 MB,
`nsh.<hash>.wasm` about 5 MB raw). The API server serves it on its own origin (spec 0035):

    KO_UI_DIR=apps/ui/.nsh/out/KnowledgeOps ANTHROPIC_API_KEY=... KO_DEV_TOKEN=dev-secret \
        cargo run -p ko-api --bin ko-server

`KO_UI_DIR` is also read by `ko-server-omnigraph`. The server sends `application/wasm`, the
precompressed `.br`/`.gz` siblings, `immutable` caching for hashed files, `no-cache` for
`index.html` (also the answer for any deep link without a file extension), and a strict
content-security policy (`ko_api::UI_CSP`, reasons in ADR 0008). `/v1/*`, `/mcp` and `/healthz`
are never the app. The app calls the API with relative URLs (`/v1/...`), so no network
capability is declared.

The released `nsh` CLI could not download its web component through a TLS-inspecting
proxy, so the CLI and web runtime were built from source (ADR 0008 has the steps).

## Test (one command)

    node apps/ui/tests/run.mjs

It starts a mock API (`tests/mock-api.mjs`, Node standard library only, 127.0.0.1, random
port, also serves the built app) and runs the Playwright checks in `tests/ui.test.mjs`
against `.nsh/out/KnowledgeOps` (override with `UI_OUT_DIR`). The screenshots in
`docs/` are rewritten by the last test (deviceScaleFactor 2; the phone one is emulated by
device name). The tests need the
built app and Chromium, and are deliberately **not** part of `scripts/check.sh`: the
toolchain is too heavy for the default check. To look at the app by hand:
`node apps/ui/tests/mock-api.mjs "apps/ui/.nsh/out/KnowledgeOps"`, tokens `ann-token`
(member) and `lea-token` (admin).

## Run both suites on GitHub

Where Chromium or the nsh release cannot be downloaded, the workflow `.github/workflows/ui.yml`
runs both suites on GitHub: on a pull request that touches `apps/ui`, or on a push that changes
`apps/ui/tests/ui-request` (write any new line in it). After a green run from such a push it
commits the rewritten screenshots in `docs/` back to the branch. Pull before your next push.

## Test against the real server (one command)

    node apps/ui/tests/run-real.mjs

`tests/real.test.mjs` builds and starts `ko-server-scripted` (`crates/api/examples`: the
in-memory runtime, the scripted model of `crates/api/tests/common`, a seeded tenant, the built
app on one origin, loopback only, tokens `ada-token` admin, `ann-token` lead, `ben-token` and
`cara-token` members) and drives it with Playwright: sign in, ask and follow up, reload on a
deep link, memory, the capture offer and a second person citing it, "this is wrong" into the
Conflicts screen, sharing with a hidden turn, the locked Ledger, rename and delete. It also
fails on any console error or content-security violation. `mock-api.mjs` is kept to the same
payload shapes (the 0035 report lists every difference that was found); change both together.
Writes `docs/real-ask.png`, `real-thread.png`, `real-memory.png` (plus two more, and `real-attachment.png`). The Vault tests there upload, ask with an attachment, share then cite as another person, and erase.

## Design tokens and components (spec 0031)

- `theme.json`: colours, light and dark, as nsh theme tokens (`bg`, `surface`, `surface-2`,
  `border`, `text`, `text-2`, `accent`, `accent-soft`, `on-accent`, `warn`, `warn-soft`,
  `danger`, `danger-soft`, `ok`). Classes name them: `bg-surface`, `text-text-2`. Dark follows the
  system appearance by itself.
- `nsh.json` `"tailwind"`: type sizes (`text-meta` 13, `text-ui` 15, `text-prose` 16/1.65,
  `text-h2` 20, `text-h1` 28, `tracking-heading`), radii (`rounded-control` 8, `rounded-card` 12,
  `rounded-composer` 18, `rounded-bubble` 16) and shadows (`shadow-float`, `dark:shadow-float-dark`).
- `src/ui/tokens.ts`: widths, breakpoints, durations.
- Components: `ui/Button` (Button, IconButton, FOCUS ring), `ui/Field`, `ui/Composer`, `ui/Icon`
  (line icons drawn from SVG path data on a Canvas, coloured by a token), `ui/Parts` (Meter, Chip,
  Callout, Card, Skeleton, Empty, Column), `ui/Page`, `ui/Text`; `App.tsx` holds the shell
  (sidebar, rail, overlay, account menu); `screens/Evidence.tsx` is the evidence panel;
  `state/thread.ts` holds the open server thread, Recent, the stream, capture offers, corrections and ratings; `state/memory.ts` and `state/share.ts` hold personal memory and thread sharing; `screens/Memory.tsx`, `Share.tsx`, `Correction.tsx` are the spec 0033 surfaces.

## Glass theme, shell and palette (spec 0191)

- **Look.** Glass (iOS-style, light and dark) was the default until spec 0210 made Iron Rain the default (below); Glass
  and the flat theme of spec 0031, "Classic", are chosen in Customise > "Look on this device". Both go through `theme.json` and the customisation system (a person's own
  colours, shapes and keys apply to either). Glass adds tokens: `glass`, `glass-strong`, `glass-solid`,
  `glass-border`, `glass-hi` (the material: tinted fill, hairline, soft top highlight), `wash-1..3` (the coloured
  wash behind content), `radius-pill`, `fs-large`, `fs-title`. Classic is `src/ui/looks.ts` (`CLASSIC`), layered
  under the person's own items by `buildTheme`.
- **Blur** is `backdropFilter` (`blur(28px) saturate(1.8)`, `src/ui/Glass.tsx`). nsh 0.8.0 draws it on the web and
  Windows, a system blur material on iOS/macOS/Android (`ios.backdropMaterial`), and nothing on Linux, GPUI or the
  terminal: there (and with "Less transparency", Classic, or the OS's `prefers-reduced-transparency` where the runtime
  exposes it) the fill is the opaque `glass-solid` tint (`solidMaterial`). `prefers-reduced-motion` (and the existing
  motion setting) turn springs into instant changes. Look and Less transparency are kept per device (nsh `Storage`),
  because the server's customisation schema has no key for them.
- **Shell** (`src/shell/Chrome.tsx`): desktop has a floating glass sidebar (search, New question, capsule rows,
  recent, account) and a glass breadcrumb header; a phone has a floating glass tab bar (Ask, Vault, Conflicts,
  Interviews, More: a bottom sheet) and a large title that collapses into the navigation bar. Content scrolls under
  the bars (`UnderScroll` in `ui/Page.tsx`).
- **Command palette** (`state/palette.ts`, `screens/Palette.tsx`): Ctrl/Cmd+K or the sidebar search. Jumps to any
  screen, searches files (the server's name search) and conversations by title, runs actions, and its first row
  asks whatever was typed.
- **nsh elements used:** Command + Dialog (palette), Sheet (More, evidence), Menu (account, thread), Tabs
  (`ui/Tabs.tsx` Segmented: settings, customise kinds, look), Tree (ontology), DiffView (conflicts), Plot (ledger
  activity), Toast (save, upload and rename results), Progress (meters), Avatar (account, people).
  Not used: SplitView/NavStack (the app router owns addresses and back, and these would keep a second history),
  DataTable (the API returns no people, audit or jobs lists; erasures are a few three-field rows that read better as
  cards), Skeleton from nsh (the app's own `Skeleton` is kept).
- **Tests.** `ui_glass_text_on_glass_is_at_least_4_5_to_1...` computes text, text-2, accent and selected-row contrast over
  the glass at the lightest and darkest wash points in both modes from `theme.json`. `ui_glass_screenshots` writes
  `docs/glass-<screen>-<light|dark>-<desktop|phone>.png` at 2x.

## Phone polish: the bar, the page under it, and text in its box (spec 0197)

- **Why the tab bar looked cut off.** nsh 0.8.0 writes the page's own colours as fixed white and black (`html, body`
  background, `theme-color`, the manifest) and gives the app a `position: fixed; inset: 0` box. On an iPhone, Safari's
  floating toolbar leaves that box ending above it (the dynamic viewport), and what lies below the box is the page's
  own background: flat white, where the app's wash is a lavender gradient. The wash stopped in a straight line under the
  bar and a flat band filled the rest. The fix is on the page, in `host.js` (nsh.json `web.host`, which runs once on the
  web page with the DOM): the app's box is `100dvh` (`100vh` first for a browser without `dvh`; never a measured
  height), the `html` background is the wash's own colours along its bottom edge (and its top edge, under the status
  bar), and `theme-color` is the wash's top-edge colour. The colours are read from the app's drawing (the root's
  background and the three wash pools), so a customised theme and Classic (no wash) are followed. `viewport-fit=cover`
  was already in nsh's page template; the safe-area insets are read by `safeArea()`.
- **Not settable with nsh 0.8.0:** the manifest's `theme_color` and `background_color` (fixed `#ffffff`/`#000000`; they only
  matter once the app is installed to the home screen, where the page's `theme-color` still applies), the `index.html`
  template (no hook beyond `web.host`), and `apple-mobile-web-app-status-bar-style`. Safari from iOS 26 ignores
  `theme-color`, and tints its bars from the page's own background and fixed elements, which is why the `html`
  background matters most.
- **Tab bar** (`shell/Chrome.tsx`): a floating capsule with the same gap (12) left, right and bottom (the bottom one is
  `max(12, safe-area inset)`: `tabBarBottom()` in `state/shell.ts`), a corner radius of half its height, five equal
  cells whose selected fill is the cell (equal insets all round), one label weight in both states (selection is colour),
  one line, 12 points (11 below 360 wide). The count badge sits at the icon's top right, outside the icon, "99+" above 99.
  Under the bar a clear blur layer to the page's edge softens content that has passed beneath it. Every scrolling screen
  keeps `chromeBottom()` (bar, gap, and the same gap above it) clear at its foot (`UnderScroll`, `useLargeTitle` and
  `underChrome` in `ui/Page.tsx` for a `List` with a header).
- **Top bar:** glass with a mask that fades out below it (no hard edge), clear over a large title, and its own small title
  only once the page has scrolled under it (not on the empty Ask screen, whose greeting is its heading).
- **Touch:** `touchUi()` (a coarse pointer or a narrow window) makes buttons, text buttons, icon buttons and fields at
  least 44 points tall and the suggestion chips a full-width list; `keyboardHints()` (no coarse pointer, 600+ wide)
  shows "Enter to send..." and the palette's key line. Interviews: Language is a `Select` of the languages the speech
  models name (the server takes any BCP 47 tag), defaulting to the device's language.
- **Tests (mock suite):** `ui_phone_tab_bar_floats_with_equal_cells_gaps_and_insets` (320, 390, 430 wide, several heights),
  `ui_phone_page_runs_under_the_bar_to_the_bottom_edge_*` (pixels under the bar, a live resize between 844, 760 and 664, and
  a shortened box standing for Safari's toolbar), `ui_phone_no_text_escapes_its_box_or_the_screen_at_*` (every main screen,
  the More sheet) with a self-test of the checker. Chromium cannot draw Safari's toolbar or WebKit's `dvh`; see the
  report of 0197 for what only a real iPhone confirms.

## Files: list and file side by side, content search (spec 0195)

- **Two panes** (`screens/Vault.tsx`). From 1100 wide the list stays loaded on the left and the open file shows on the
  right (about 40/60; nsh `ResizablePanelGroup`, drag the handle, the list keeps 300 to the window less 380). With no
  file open the list is the full-width page as before. Selected row: accent border; Up/Down move the selection (bound
  only while a file is open, `notEditing`, so the search box and open menus keep their arrows; no history entry per
  step); Escape or the close button closes the file. Below 1100 (a phone) the file is a bottom `Sheet` over the list,
  which stays mounted, so its scroll position and filters are as they were. Not SplitView/NavStack: the app router
  owns addresses and a second history is what this avoids.
- **Address.** `/vault?q=..&in=content&where=..&type=..&added=..&status=..&sort=..` for the list and
  `/vault/<file>?<same filters>` with a file open. The router (`state/router.ts`) asks `state/vault.ts` for the filter
  query whenever it writes a Files address (`setVaultQuery`), so opening or closing a file keeps the filters. Opening and
  closing push one history entry each; a filter change pushes (as in 0183), typing and the arrow keys replace. Back and
  forward therefore step file, file, list; a reload or a shared link brings back both the filters and the file.
- **Content search.** The search box asks `GET /v1/files?q=..&in=name|content|all` (`in` is left out for All); a
  Names / Contents / All control shows under the box while there is a search. A hit may carry
  `match: {in: "name"|"content", snippet}`: a content hit shows the snippet (two lines) with the words of the search
  marked (`snippetParts`, done here, whatever case). A missing `match`, or a server that ignores `in`, changes nothing
  but the missing snippet. The attach picker and the command palette keep searching names (`in=name`).
- **Erased account.** A 403 with code `person_erased` on any request (`api/client.ts`) signs out and shows "This account
  was erased. Ask an administrator." once on the sign-in screen.
- Mock: `GET /v1/files` takes `in` and sends `match` (`state.contentSearch = false` is a names-only server);
  `state.personErased = true` answers every request 403 `person_erased`. Screenshots:
  `docs/glass-vault-twopane-<light|dark>-<desktop|phone>.png` and `glass-vault-twopane-list-<light|dark>-phone.png`.

## Settings > Models (spec 0038)

`screens/Models.tsx` and `state/models.ts`: the current model, provider examples as radio cards (each with
our evaluation line, "Recommended" only on the preset the server marks `default`), the form in the open card
(model, base URL where editable, write-only API key, agreement), Test connection, Save (enabled only after a
passing test of the current values), "Save without testing", Reset to default. Every answer's footer names
`answer.model`. The mock (`tests/mock-api.mjs`) implements `/v1/settings/models[/test]` and `/v1/models/current`
(`mock.state.models`: `regulated`, `testPlan` of error kinds); the real suite drives the same page against
`ko-server-scripted` (its fake provider, and the `regco-admin-token` regulated tenant). Screenshots:
`settings-models*.png`, `answer-model-attribution.png`, `real-settings-*.png`.

## Erasure, roles, audit, search index, interviews to resume, voice (spec 0048)

- **Erase a source** (`state/erase.ts`, `SourceRow` in `screens/Evidence.tsx`): each citation in the
  evidence panel lists its underlying sources (the ids the answer cites) with an "Erase" action.
  It asks first and says what cannot be undone (the text and its key are destroyed, the statements
  resting on it are withdrawn); then `DELETE /v1/sources/{id}`. Anyone sees the action; the server
  refuses a source you did not write unless you are an admin, and the page says so in plain words.
  There is no screen that lists every source, because the API has no such route.
- **Settings** (`screens/Admin.tsx`, `state/admin.ts`, below the Models sections, admins only):
  *Who can read what* edits each role's clearances (`GET /v1/roles`, `PUT /v1/roles/{role}/clearances`);
  *Audit export* reads `GET /v1/audit` page by page (the cursor is in `X-Next-Cursor`) between two
  optional dates, and offers **Copy export**; *Search* has **Rebuild search index**
  (`POST /v1/admin/reindex`).
- **Audit file download.** nsh has no "save a file" call, and `openUrl` refuses `blob:` and `data:`
  addresses, so the page cannot hand over a file it built. What it can do: with a cookie session
  (OpenID Connect) **Download as file** opens `/v1/audit?...` in the browser, which the server
  sends as `Content-Disposition: attachment`. A dev-token session has no cookie, so it gets the
  copy button only.
- **Interviews** (`screens/Interview.tsx`, `state/interviews.ts`): "Your interviews" lists the
  caller's scheduled and active interviews from `GET /v1/interviews`. **Start** begins a scheduled
  one, **Resume** reopens an active one with the interviewer's last message (the API returns only that
  message and the number of replies, not the whole transcript, and the page says so).
- **Voice**: "Answer with a recording" opens the system file picker (`Picker.pickFiles`, audio
  extensions, 25 MB) and sends the file as the body of `POST /v1/interviews/{id}/voice`. The page
  shows what the server heard as your reply and the next question. **This app cannot record from a
  microphone**: nsh has no capture API. If the server returns audio, "Play" decodes it with nsh's
  `Sound` (short clips only: at most 5 seconds and 8 MB; a longer message says it cannot be played
  and the text is shown). `media-src` is not in the content-security policy, so an `<audio>` element
  (`AudioPlayer` on a `blob:` or `data:` address) would be blocked.
- **Vault** (spec 0052; `screens/Vault.tsx`, `state/vault.ts`, `ui/Attach.tsx`): `/vault` lists the files the
  caller may read (`GET /v1/files`: search, mine / shared with me, company / team, type) with each one's
  reading state ("Reading...", "Ready", "No text found", "Could not be read: why"); a file still being
  read is looked at again every two seconds. **Upload files** opens the system picker
  (`Picker.pickFiles`, up to 10 files, 25 MB each) and sends each as multipart form data with `FormData`
  and `fetch` (`api.uploadFile`; the browser sets the boundary, so no Content-Type is given). The person
  chooses who can read it (only me, the company, one of their teams from `/v1/me`) and optional labels.
  `/vault/<id>` is the item page: who can see it, share (company or a team) behind a confirmation,
  labels, the extracted text (40 lines, then "Show all"), views with their authors and an "Add your
  view" box that says views are not facts, where it is attached, the statements drawn from it, download
  and erase (asked twice, like sources). An item the caller cannot read is "not found".
  **Chat**: "Upload a file" / "From the Vault" above the composer; chips in the composer and on the turn;
  `[A1]` in an answer is a chip, "Read from A1 · name" opens the evidence panel, which lists the files
  read, and "An attachment you don't have access to" stands for one the reader may not see.
  **Interviews**: the same control; the transcript says "Shared a file: name". **Conflicts**: "Add
  evidence" under each side.
- **What nsh cannot do for the Vault.** No drag and drop (nsh has no event for files dropped on the
  window; the page says so and offers the button). **Download** is only offered to a cookie session
  (`openUrl` on `/v1/files/{id}/content`, which the server sends as an attachment); nsh cannot save a
  file it fetched itself, and a dev token is not a cookie. The picker reads the whole file into memory
  (nsh), which is why the size is capped at the server's default of 25 MB.
- Tests: the mock implements every new route (`mock.state.interviews`, `voice`, `erased`, `roles`,
  `auditPageSize`); one mock test per element in `tests/ui.test.mjs`, and two against the real
  server (`real_erase_a_source_...` erases a statement written in the browser and checks answers and
  search; `real_interviews_lists_...` resumes an interview made through the API). The real server
  has an in-memory vault for this.

## Layout

    App.tsx                  entry: mount(App)
    src/api/                 the only place that calls fetch
      types.ts               hand-written types for the API's JSON  <- update on API change
      client.ts              typed calls, bearer token (memory only), ApiError  <- and this
      sse.ts                 text/event-stream parser (no EventSource on nsh web)
    src/state/               router (paths + browser history), session, IME guard
    src/screens/             one file per screen; no screen calls fetch
    src/ui/                  small styled controls (Button, Field, text helpers)
    tests/                   mock API, Playwright checks, runner
    docs/                    screenshots

When the API changes, update `src/api/types.ts` and `src/api/client.ts` (routes in
`crates/api/src/routes.rs` and `chat.rs`, shapes in `views.rs`), then `tests/mock-api.mjs`, then run both suites. Auth is spec 0040: see below.

## Addresses

`/ask`, `/t/<thread id>` (a server thread; reload restores it), `/t/<thread id>?doc=<file id>` (the thread with a document
open beside it, spec 0212; `/ask/<thread id>?doc=` and `/ask?doc=` are read too), `/settings/models` (admins; account menu > Settings, spec 0038), `/memory`, `/interview`, `/questions`, `/conflicts`, `/ontology[?branch=<name>]`, `/ledger`.
Navigation uses browser history. A reload loses the token, so it shows sign-in first, then
opens the address that was loaded.

## Sign-in (spec 0040)

`state/session.ts`, `screens/SignIn.tsx`, `api/client.ts`. The card asks `GET /auth/config` and offers
"Continue with <provider>" when OIDC is on and the dev-token field only when dev tokens are on. nsh's web
target has no same-tab navigation, so the button opens the server's `/auth/login` in a new tab
(`openUrl`) and this tab polls `/v1/me` until the session cookie works; a blocked pop-up is said plainly.
After sign-in the app uses the HttpOnly cookie only (no token in memory), every request carries
`X-Requested-With: ko`, a reload or new tab restores the session, a 401 on a cookie session returns to the
card with "Your session ended", and Sign out calls `POST /auth/logout`. A refused sign-in arrives as
`/?signin_error=<code>` and the card shows the words for the code (unknown codes are named, other text is
never echoed); the address is cleaned afterwards. Mock: `mock.state.auth` (`oidc`, `devTokens`, `refuse`).
Screenshots: `signin-oidc.png`, `signin-refused.png` (mock), `real-signin-refused.png` (real server).

## Customise and the dev panel (spec 0101)

Addresses: `/settings/customise` (everyone; account menu > Customise) and `/settings/models` (admins). Settings opens on
models for admins as before.

**Applying `GET /v1/custom/effective`** (`src/state/custom.ts`, read after sign-in and after every change; a failure keeps the
last good values and Customise says why; a `skipped` item is listed with its path and reason and everything else applies).
- Theme: colour tokens and the `theme` group (radii, fonts) go through `setTheme`, light and dark. nsh fixes scale
  classes at build, so text and radius classes were converted to tokens (`text-(length:--fs-ui)`, `rounded-(--radius-card)`,
  `h-(--control-h)`) that `setTheme` can change. A bad colour is dropped token by token.
- Settings: `theme_mode` (`setColorScheme`), `density` and `text_size` and `ui_scale_percent` (size tokens), `sidebar_collapsed`,
  `start_screen` (only when the app opens at `/`), `reduce_motion` (transitions, pulses and motion durations become empty or 0),
  `send_on_enter`.
- Keys: `src/state/commands.ts` is the registry of all 13 server ids (`nav.<screen>` x9, `thread.new`, `composer.focus`,
  `sidebar.toggle`, `evidence.toggle`); each really acts. Chords bind through `keymap.bind` (`?` is `shift+/`); a plain chord
  is off while typing, a modified one works in text fields; duplicates and unusable chords are reported in Customise.
- Layout: the tree draws the shell (`LayoutShell` in `App.tsx`). Containers are groups, `main` is the open screen, a screen id
  is that screen only when open, `thread` is the Ask conversation, `evidence` places the evidence panel. An open screen the
  tree does not place is added after it, a top bar is added if neither sidebar nor top bar is placed, below 700 wide groups stack.

**Customise screen** (`src/screens/Customise.tsx`, `src/state/customise.ts`): per kind, what is in effect with the source of each
part; mine (forms for settings and keys, colour fields, a JSON editor for layout with the server's error at its path), live
preview before saving (layout previews only on "Preview this layout", because the shell remounts), Revert to last saved,
Save (`If-Match`), share with my teams, team items on/off, mandatory items locked, organisation items and the mandatory
switch for tenant admins only.

**Dev panel** (`src/screens/DevPanel.tsx`, `src/state/dev.ts`): only when `me.dev_access`. Files `{title, description, route}`
and nothing else; nsh cannot capture a screenshot, so the panel says none is sent. Lists my requests with status and the pull
request; "Try this build" / "Back to normal" call `POST`/`DELETE /v1/dev/canary` and reload; a banner shows the way back while `me.canary` is set.
Coded against the text of spec 0100 (canary routes, `me.canary`, statuses `opened`, `check_failed`, `refused`); reconcile when it lands.

Mock: `tests/mock-custom.mjs` ports the server's validators and implements `/v1/custom/*` and `/v1/dev/*` (token `dan-token` has
dev access; knobs in `mock.state.dev` and `mock.state.custom`). Tests: `ui_custom_*`, `ui_customise_*`, `ui_dev_*`.
Screenshots (2x): `customise-{light,dark,phone}.png`, `customise-theme-editor-*`, `customise-layout-editor-*`, `dev-panel-*`, `canary-banner.png`.

## Local code mods (spec 0120)

The contract, renderer, capability gate and trust flow for local mods, against a stub engine (no code is
loaded at run time): `src/mods/`, documented in `docs/mods.md`. Settings > Local mods; the single build
constant `LOCAL_MODS_AVAILABLE` (`src/mods/build.ts`) is set false by the iOS store build. Tests:
`node apps/ui/tests/mods/run.mjs` (pure logic, needs no build) and `... --ui` (Playwright, needs the built app).

## Files screen filters (spec 0183)

`/vault` (the Files screen): a search box that searches 300 ms after typing stops (`SEARCH_PAUSE_MS`, Enter at once), one
row of menu pills (Where, Type with several choices, Added, Status, Sort; `ui/Filter.tsx` on nsh's `Menu`: a popup on a
wide screen, a sheet on a phone), the result count and a removable chip per filter. The filters are in the address,
`/vault?q=budget&where=mine&type=pdf,images&added=7d&status=ready&sort=name`, which `state/vault.ts` reads and writes itself
(`router.ts` only knows the path); unknown values are dropped. The Added window is computed from the browser's clock and
sent as `since`. The server side is `GET /v1/files` (see `crates/api/AGENTS.md`). Tests drive the pause with Playwright's
clock. Screenshots: `docs/vault-filters-*.png`.

## Markdown and block editing (spec 0198)

- **One viewer.** `ui/Markdown.tsx` wraps nsh's `TextView` (Markdown is read in Rust; no parser in the app). It
  shows answers (with the `[n]` and `[A1]` citation chips kept, as a `cite` pattern extension), the interviewer's
  messages, memories, evidence statements, conflict claims, ledger entries, ontology descriptions, a file's views
  and the capture offer. `options.html` and `options.images` are off: a tag in the text is shown as characters and
  an image shows its alt text, nothing is fetched. A press on a link shows where it goes and opens only after
  "Open" (`safeLink` in `ui/prose.ts`: `http`, `https`, `mailto`, `tel`; no scripts, paths or anchors).
- **File text** (`ui/DocumentText.tsx`): Markdown formatted, a small CSV as a table, code highlighted, anything else
  as paragraphs; a Raw toggle and Copy; long texts in pages (first 40 lines, then 24 KB, then 40 KB at a time).
  Read-only: the server has no route that saves a new version of a file's text.
- **Block editor** (`ui/BlockEditor.tsx`): nsh's `RichEditor` with Markdown in and out, a `/` menu and a toolbar
  (44-point keys on touch). Used for new and edited memories, corrections, a file view, a dev request and the
  ontology transcript. `onChange` only fires for edits, so unedited text is saved exactly as loaded.

## Conflicts: the count, pages and the re-check (spec 0202)

- **Badge.** The tab bar and sidebar read `GET /v1/conflicts?count=1` (`openCount` in `state/shell.ts`): after sign-in, when the
  Conflicts screen loads and after a resolve, an attached file or an erase. The list is never read for the badge. Features that
  need the sides of conflicts (the answer's disagreement callout, "Part of an open disagreement" on a citation, the "From a
  disagreement" chip on Open questions) call `ensureConflicts()`, which loads the first page once.
- **Pages.** The list asks `?limit=50` (and `include=closed`), then `&cursor=<next_cursor>` while one is sent: "Show more
  conflicts" and, through `Page`'s `onNearEnd`, when the end of the page scrolls into view. Pages are concatenated in order; a
  refresh reloads as many pages as were showing. Closed conflicts show below the open ones, once those are all loaded.
- **Re-check** (admins; `state/recheck.ts`). "Check saved statements again" posts `{}`; "Check everything again" first says it
  costs model calls, then posts `{full: true}`. Progress is read every 3 s only while `running` and the Conflicts screen is open;
  the end is worded (finished, stopped at the limit with the statements not reached, failed). 409 `recheck_running` shows the
  running pass. Members see nothing and never read the route. Mock: `mock.recheckSet(patch)`, `setOpenConflicts(n)`,
  `setClosedConflicts(n)`. Screenshots: `docs/conflicts-recheck-<state>-<desktop|phone>.png`.

## Phone layout: text measured as drawn, the share list, step lines (spec 0203)

- **Why text was drawn wider than its box on an iPhone.** nsh 0.8.0 lays text out from canvas measurements and draws it in DOM
  runs. `measureWidth` (`crates/nsh-platform-web/web/nsh.js`) sets the measuring context's font to the run's size TIMES
  `devicePixelRatio` and divides the width by the ratio (a fix for hinted fonts). The DOM draws the run at the plain size. For a
  font whose widths are not proportional to its size, the two disagree: the system font of an iPhone (`-apple-system`, SF) changes
  optical size and tracking with the size, so 16 px text (ratio 3) is measured as 48 px text, the larger and tighter cut. Runs are
  placed and wrapped at that narrower width and drawn wider: past the edge of the card, over the chip or icon after them.
  `host.js` (`measureTextInTheDom`) answers the engine's measuring context with the DOM's own width for the same string. Proven in
  Chromium with a variable font that has an `opsz` axis (`ui_text_is_measured_as_the_dom_draws_it`) and, for every screen, with a
  forced narrow measure (`tests/forced.mjs`). Not provable without an iPhone: that SF is the font that differs by size in iOS
  Safari's canvas, which is inferred from the symptoms in `docs/feedback/2026-12-11-phone/` (a few percent, every run, on a ratio-3
  screen only).
- **Overflow check.** `tests/overflow.mjs` fails when a visible text run passes the right edge of the box it was laid out in, of
  its card, or of the viewport. It runs on every screen of the glass screenshot test and, at 320, 375, 393 and 430 wide under the
  forced narrow measure, on every screen and flow in `ui_no_text_leaves_its_box_on_any_screen_at_any_phone_width`.
- **Share** (`ui/AudiencePicker.tsx`): one "Share" button, a popover on a wide window and a bottom sheet on a phone, over a
  searchable list with a check on the audiences that already have the file; the current audience is chips beside the button. Used
  for a file's teams and for sharing a custom item with a team. Sharing a file can only widen it (the API has no call to narrow
  it), so a checked row takes no press and a new audience is still confirmed before the call.
- **Steps** (`stepDetail` in `state/thread.ts`): a title line and, only when the server's detail adds something, the specific part
  in a quieter colour on its own line ("Reading the summary" / "Tallyworks").

## Answer blocks and Vault documents (spec 0207)

- **Blocks** (`blocks/model.ts`, `ui/Blocks.tsx`, `ui/Charts.tsx`). `parseBlocks` mirrors the server's `parse_blocks`: Markdown and
  fenced `ko:<type>` blocks in order. A valid block is drawn by the app (table, chart, figures, steps); an invalid or unknown fence
  shows nothing; an unclosed fence of a known type shows a quiet placeholder ("A table is being written"), never JSON. The server
  sends an answer whole in one `answer` event, so the placeholder shows for an unclosed fence in an answer, not token by token.
  Tables sort by header (ascending, descending, original), hold the first column and scroll the rest sideways in the card.
  Charts use `nsh/base/plot`; each series has a marker shape, a bar pattern, a dash and a dot shape as well as a colour
  (`chart-1..6` in `theme.json`, both themes), a value readout on hover or touch, and a Chart/Table switch. Every block has a menu
  (copy as Markdown, Save to the Vault), a note and citation chips that open the same evidence as `[n]` in the text.
- **Save to the Vault** (`state/docs.ts`, `screens/SaveSheet.tsx`). The answer menu saves the answer as a Markdown document (blocks
  as their fallback Markdown); a block's menu saves a table as CSV, a chart as its block JSON, figures and steps as Markdown. The
  sheet has a name (suggested from the question), where it goes (personal or a team, `AudiencePicker`) and a note; it posts
  `origin: {thread, message}`. A chip then links to the document. "New document" in the Vault makes an empty Markdown, table or
  chart. Since spec 0212 the chips come from the server (`GET /v1/files?origin_thread=`), see below.
- **Document view** (`screens/Doc.tsx`, `ui/GridEditor.tsx`). Shown in the Vault where the text of a file was: beside the list on a
  wide window, in the file's sheet on a phone. Markdown uses `BlockEditor`; a table uses the grid editor (cells, rows, columns,
  paste from a spreadsheet, a type per column that sets alignment and marks cells that do not fit; the type is a view over the CSV,
  not stored); a chart shows the drawing, kind/title/x label/unit fields and its data in the grid, updating as you type. "Save
  version" sends `base_version` and an optional note. Unsaved changes are marked and kept per document and version in memory and in
  local storage (guarded). A 409 `version_conflict` offers "See their version", "Save mine as the next version" (sent again on the
  new base) and "Discard mine". The versions list opens any version read-only, compares it with the current one (changed lines or
  cells marked, with words as well as colour) and restores it as a new version; a 410 says the version is no longer kept.
  `editable: false` says why. `origin` shows "Made from a chat". "Ask about this" and "Ask for a change" start a chat with the
  document attached; for a change, the answer offers "Save as the next version" (text, or the table or chart block).
- **Tests.** `tests/docs.test.mjs` (mock, run by `tests/run.mjs` after `ui.test.mjs`), including the overflow check at 320, 375,
  393 and 430 wide on every new surface; `real_a_document_made_from_an_answer_is_edited_twice_and_version_1_is_restored` in
  `tests/real.test.mjs`. Screenshots: `docs/block-*.png`, `save-sheet.png`, `doc-*.png`.

## The document panel beside the chat, saved chips that last, sources kept (spec 0212)

- **Panel** (`screens/DocPanel.tsx`, the panel half of `state/docs.ts`). A document opened from a conversation (a "Saved in the
  Vault" chip, a file attached to a question, "Saved as version n: open it") opens at the right of the conversation from 1000
  points wide, as Claude shows artifacts: name, kind and version, the same `DocView` as the Vault page (editor or drawing, Save
  version, Versions, compare, restore), "Open in the Vault" and Close (Escape). The conversation keeps its own scroll and composer.
  The divider (`ResizablePanelGroup`, "Resize the conversation and the document") is dragged between 340 and the room less 360 for
  the conversation; the width is kept per viewer in local storage (`ko.doc-panel-width.<person>`). Narrower (a phone, a tablet
  upright) the document is a sheet over the chat, 90% high, closed by a swipe or Close. The address is the thread's with
  `?doc=<id>`, so a reload, a link and back/forward open and close it; a document that was erased or cannot be read says "This
  document was not found", and a file that is not a document points to the Vault. While the panel is open, the evidence panel
  opens as a sheet.
- **Ask for a change in the panel** asks in the same conversation (the document attached, the person's own draft and attached
  files left as they were). When the answer comes, the panel shows "The change you asked for" as a compare with the current
  version and "Save as the next version" (`base_version` sent); the chat's own offer stays under the answer. "Ask about this"
  attaches the document to the composer of this conversation.
- **Saved chips that last.** Opening a thread reads `GET /v1/files?origin_thread=<id>` (pages of 200, at most 5) and shows
  "Saved in the Vault: name" under each answer whose server message id matches the row's `origin.message`, after a reload and on
  another device. The server only lists documents this person can read, so an erased or unreadable one shows no chip. The server
  records the answer, not the block, so the chips sit under the answer.
- **Sources kept** (`blocks/sources.ts`). A chart saved from an answer keeps its series' `cite` arrays and adds `sources`: for
  each cited number its claim id, source ids and label (the statement as the answer showed it, kind and probability). The
  document view draws a chip per cited number under the chart, which opens that evidence in a sheet, in any later session. A
  table gets a trailing "Sources" column with the labels of each row's citations; a Markdown save (the whole answer, figures,
  steps) gets a "Sources" list at the end with the labels its `[n]` marks refer to. Editing keeps the sources of untouched rows
  and series and marks edited ones "edited, not from a source" (a chart series: `edited: true`, `cite: []`). A table cell can
  hold only text, so a table's sources are labels (no claim ids) and open nothing.
- **Tests.** In `tests/docs.test.mjs` (mock; the mock answers `origin_thread`): `panel_*` (chip after a reload, attached file,
  erased or unreadable document, divider and kept width, ask for a change in the same thread, chart and table sources, the
  phone sheet, the 0203 overflow check at 1024, 1280 and 1440 with the panel at its narrowest and widest). In
  `tests/real.test.mjs`: `real_northwind_*` against the scripted Northwind questions of spec 0211 (every block type, the
  invented-number answer shows only its lead sentence, the third block as Markdown; a real chart and table saved, the chips after
  a reload, opened in the panel, edited, a version saved, the sources still opening the evidence). Screenshots: `docs/panel-*.png`.

## Sign-in by link and Members (spec 0209, server spec 0208)

- **Sign-in card** (`screens/SignIn.tsx`, `state/session.ts`): with `magic_link: true` in `/auth/config` (the key is absent when
  off) the email box and "Email me a sign-in link" are the main action; "Check your email" is the same for any address and
  "Send again" waits 30 s; the dev token folds under "Sign in with a token". 400 and 429 (`retry_after_seconds`) are said in words.
- **Link landing**: `/?magic=<token>` shows "Sign in to Knowledge Ops" and one "Sign in" button (never automatic), then
  `POST /auth/magic/finish`. The token lives in one module variable: never in web storage, never logged, and removed from the
  address bar when the link is used or refused. 410 `link_invalid` and `/?signin_error=link_invalid` show "This link has been used or
  has expired". The card says "Knowledge Ops", not the workspace: the server cannot say which workspace a link is for before sign-in.
- **Settings > Members** (`screens/Members.tsx`, `state/members.ts`; admins only): list, search, add, make/remove admin,
  deactivate/reactivate, rename, "Copy a sign-in link" (shown once). The last active admin's "Remove admin" and "Deactivate" are
  disabled with the reason; changing your own row asks first; SCIM-owned actions are disabled with the reason.
- **Tests**: `tests/members.test.mjs` (mock; `tests/mock-members.mjs` holds the server's shapes), and the last test of
  `tests/real.test.mjs` (add a member, make a link, finish it in a fresh browser, sign out). Screenshots: `docs/members-*.png`.

## The Iron Rain look (spec 0210)

- **Default look.** "Iron Rain" takes the colours of the owner's Iron Rain page: warm near-black (dark) or warm paper
  (light) surfaces, warm off-white or near-black text, one gold accent, thin warm borders, radii 18 (cards, bubbles, the
  composer), 12 (controls) and 8, and a faint gold glow for the wash. The glass structure of 0191 and 0197 stays (floating
  tab bar and sidebar, translucent blurred material in the card colour, the large title). The tokens are
  `src/ui/ironRain.ts` (plain data), layered over the Glass tokens of `theme.json` by `lookTokens` in `src/ui/looks.ts` and
  `buildTheme` in `state/custom.ts`, so a person's own colours still apply on top. A device that never chose a look gets
  Iron Rain; a stored "glass" or "classic" (nsh `Storage`, `ko.look`) is kept. Customise > "Look on this device" offers
  Iron Rain, Glass and Classic; the command palette offers "Switch to the ... look" for the two not in use. The theme is
  now applied from the app's root (`installTheme`), so the sign-in screen is in the look as well.
- **Two golds.** No one gold is 4.5:1 both under `#130E00` text and as text on the light mode's paper, so the look has
  `accent-fill` (the filled gold `#C49B21`: primary button, send and stop, the "New question" buttons, switches and
  check boxes, the conflict count) with `on-accent` `#130E00` on it, and `accent` (text, links, icons, the active tab,
  focus rings, progress): `#C49B21` in dark (7.6:1 on the background, so any size and weight) and a deeper dark gold,
  `#70570F`, in light (6.6:1 on the background, 4.8:1 on a selected row). `accent-fill` is a new token of `theme.json`
  (equal to `accent` in Glass and Classic); the server's customisation schema does not know it, so a person's own accent
  colours the fill too (`buildTheme`). The conflict count on the tab bar and sidebar is filled gold in Iron Rain and stays
  amber in Glass and Classic.
- **Warnings and errors** are a warm orange-red (`warn`, the "People disagree" callout and the scales icon) and a crimson
  (`danger`), 26 to 61 degrees of hue from the gold. Muted text is the page's medium muted in dark (`#9A9088`; its plain
  `#6E6860` is 3.6:1) and `#6B635B` in light (the page's `#706860` is 4.3:1 on the hover colour that fills chips).
- **Cards** are the card colour, opaque: `surface` also fills menus and popovers, where a translucent fill would show text
  under text; on the near-black base a translucent card would look the same. The translucent material is the glass.
- **Charts** (`chart-1..6`): gold first, then blue, rust (light) or vermillion (dark), bluish green, magenta and a warm grey
  (charcoal in light), spread in lightness so no two collapse with protanopia, deuteranopia or tritanopia (closest pair
  at least 19.9 CIE76 in every case); each mark is at least 3:1 on the card. Markers, patterns and dashes (spec 0207) still
  tell series apart without colour.
- **Type: not changed.** The page uses DM Sans, Instrument Serif (display headings) and Fira Code. nsh 0.8.0 can bundle a
  font with the build (import a `.ttf`, `.otf`, `.woff` or `.woff2` file from TSX: it is registered before the first frame,
  no font CDN at run time), but none of the three font files is in the repository or on the build machine, and they could
  not be downloaded there. The system font stack of Glass stays, which also keeps the text measuring of spec 0203 as it was
  proven. To adopt the page's fonts later: add the font files (all three are SIL Open Font License, which allows bundling)
  under `apps/ui/fonts/`, import them for their side effect from `looks.ts` (`ironRain.ts` stays free of imports for the
  contrast test), set `font-sans`/`font-mono` (and a
  display family for headings) in `IRON_RAIN_THEME`, and run the overflow check at every phone width.
- **Page edges.** `host.js` already reads the edge colours and `theme-color` from the app's drawing, so it follows the look
  with no change: the base colour with the faint glow at the top-left corner.
- **Tests.** `tests/contrast.test.mjs` (plain `node --test`, no browser, first in `tests/run.mjs`) computes from the tokens:
  text and muted text 4.5:1 on the background, card, hover colour, glass, accent tint and (text) a selected row, over the
  plain base and the glow, both modes; gold text 4.5:1 on the same; `#130E00` on the gold fill; warn, danger and ok text;
  warn and danger apart from the gold in hue and colour difference (the colour-vision numbers are reported); every
  colour token set (nothing of Glass's blue shows); and the chart palette. Mock suite: `ui_iron_rain_screenshots`
  (`docs/iron-rain-<signin|ask|answer|vault|conflicts|document|settings>-<light|dark>-<desktop|phone>.png`, each screen
  through the 0203 overflow check, `theme-color` near the page colour), `ui_look_iron_rain_is_the_default_...` (the
  default, the gold button, Glass and Classic selectable, the choice kept over a reload), `ui_dark_mode_tokens_applied`
  (Iron Rain's dark values). `ui_glass_screenshots` and `ui_glass_vault_twopane_screenshots` now choose Glass first
  (`useLook`, which writes nsh's storage key) and check the page colour, so `glass-*.png` still shows Glass.
