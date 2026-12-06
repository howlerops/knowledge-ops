# ADR 0015: Dev access and editing the running app

- **Status:** accepted 2026-12-05 by the owner, with the decisions recorded at the end (layer 2 changed from the proposal)
- **Date:** 2026-12-05

## Context

The owner asked for two things.

1. A way to flag certain people as having dev access (`hasDevAccess`), so they can change the
   app from inside the live application: build canaries, edit the app, and open pull requests.
   Reference: Expo's agentic workflows (`expo.dev/blog/agentic-workflows-with-expo-simulators`):
   an event or a comment starts an agent, the agent changes a branch, a preview of that branch
   is built and driven, evidence (screenshots) is posted on the pull request, a person merges.
2. Hot local edits to the app itself, as the Herdr app does: layouts, panels ("mods"), keys and
   themes are plain files in an app home; saving one reloads the window; a broken edit keeps
   the last good version and reports the error; an `AGENTS.md` in the home explains the files
   to the person's agent. This is part of why nsh was chosen for the UI.

Two facts shape the design. This product is multi-tenant and holds company knowledge, so code
that runs in a signed-in session can read what that person can read. And Herdr's own
documentation says its mods are trusted code with the user's access, not sandboxed.

## Decision (proposed)

Three layers, from least to most powerful. Each is useful without the next.

### Layer 1: personal customisation as data (everyone)

- An app home per person: `settings.json`, `keys.json`, `themes/*.json`, `layouts/*.json`,
  and `AGENTS.md` describing them. On desktop it is a folder on disk that the app watches;
  on the web it is stored per person on the server and edited in a "Customise" screen (or by
  asking the assistant).
- Layouts and themes are declarative: they arrange and style screens and panels the app
  already ships. No code runs, so there is nothing to sandbox.
- Reload on save; a file that does not validate keeps the last good version and shows the error.

### Layer 2: mods (code), gated

- A mod is a small TSX/JS module that draws a panel, a menu entry or a command, against a
  typed mod API (`ko.d.ts`) that exposes the same HTTP API the person's session can already call.
- On the user's own desktop build, personal mods load from the app home, as in Herdr: trusted
  code, the person's own access, no more.
- On the hosted web app, a mod runs in other people's sessions only after it is published to
  the tenant by a tenant admin, and only people with dev access may author one. Feasibility
  (can nsh load a module at run time on the web and on desktop; can it be isolated in a
  worker or frame) is spike 0096; until it reports, layer 2 is not specified further.

### Layer 3: dev access (change the product itself)

- `dev_access` is a flag on a person, set only by a platform operator (not by a tenant admin,
  not by SCIM groups), written to the audit ledger when set or cleared, and visible in the
  session (`GET /v1/me` -> `dev_access: true`). It grants nothing over tenant data.
- With it, the app shows a dev panel: describe a change (with the current screen, route and
  a screenshot attached), and the server opens a **change request**.
- A change request is carried out outside the server, by a workflow in the repository's CI
  (`workflow_dispatch`): a coding agent works the request as a normal ADLC item on a branch
  `dev/<request id>`, runs `scripts/check.sh`, builds the UI and server images for that
  branch, and opens a pull request with evidence (Playwright screenshots before and after).
  The server holds a narrowly scoped token that can only dispatch that workflow; it never
  holds a token that can write code or merge.
- **Canary:** the branch's UI build is published as a static bundle under an immutable id.
  A person with dev access can switch their own session to it (`?canary=<id>`, remembered
  per person), against the same API. Server-side changes get a preview deployment (chart
  install into a namespace per request, scripted or empty tenant data, never production
  data). Nobody else sees a canary until the pull request merges.
- Merging stays a human act on the pull request, by the repository's normal rules.
- A UI canary runs with the dev person's own session, so a pull request branch is code that
  can read what they can read. The canary bundle is built only from branches created by this
  flow, in CI, and the request, the commit and who switched to it are in the audit ledger.

## Consequences

- Layer 1 can be built now from what exists (theme and layout are already data in `nsh.json`
  and `theme.json`), without waiting on nsh run-time loading.
- Layer 3 needs: the flag and its audit (small), a change-request API and panel, a CI
  workflow that runs an agent (needs a model key as a repository secret, which only the
  owner can add), canary bundle hosting and the per-person switch, a preview deployment.
- The agent in CI is given the request text written by a person in the app. That text is
  untrusted input to the agent: the workflow runs with a token limited to its branch and
  pull request, and cannot touch secrets, deployments or other branches.

## Alternatives considered

- **The server edits its own code and restarts.** Rejected: a production process with write
  access to its source and deploy path, in a multi-tenant product.
- **Dev access as a tenant role granted by SCIM groups.** Rejected as the default: a
  customer's identity provider could then grant the power to change the product.
- **Unsandboxed mods for everyone on the hosted app (Herdr's model as is).** Rejected: a
  shared mod would run with every viewer's access to their tenant's knowledge.

## Decisions (owner, 2026-12-05)

1. **Dev access:** operator staff only, set by a platform operator.
2. **Canary:** the person's own session on the live API for UI-only changes; a separate
   preview deployment with test data for server changes.
3. **Agent host:** the repository's CI.
4. **Mods (changes layer 2 above):** any person can write mods, share them with their
   team, and an organisation can set mandatory defaults. So a mod is not limited to
   dev-access authors or to admin publication.

### What decision 4 requires

A shared mod runs in other people's sessions, and people in one tenant do not all see the
same knowledge (personal memory, confidential claims, private threads). So:

- **A mod never gets the session.** It runs isolated (a worker or sandboxed frame, per
  spike 0096) and reaches the product only through a mod API that the app mediates.
- **Declared capabilities.** A mod's manifest lists what it reads and does (for example
  `search`, `read:files`, `ask`, `write:capture`, `network:<host>`); the API refuses the
  rest. Network access to other hosts is off unless declared, and an organisation can
  forbid it outright.
- **Scopes:** personal (only me), team (shared by its author with a team they belong to;
  each member sees what it asks for and who wrote it, and can turn it off), organisation
  (set by a tenant admin; may be mandatory, then members cannot turn it off). Layouts,
  themes and keys follow the same three scopes, as data.
- **Every version is recorded:** author, content hash, capabilities, who shared it and to
  whom, in the audit ledger; a shared mod is pinned to the version that was shared, and a
  new version is shared again. An admin can disable any mod for the tenant.
- **A broken mod keeps the last good version** and reports its error to its author, not
  to everyone.
- If spike 0096 finds that nsh cannot isolate a mod on some target, code mods are personal
  only on that target until it can, and sharing there is limited to data (layouts, themes).

## Addendum 2026-12-05: what nsh 0.8 allows (spike 0096)

Full findings: `docs/spikes/0096-nsh-runtime-loading.md`. Run on the web target; desktop
and mobile from the embedded VM run headless, source and docs (no desktop or mobile host
could be run).

- **Layer 1 works on every target.** A running app re-themes from fetched JSON
  (`setTheme`) and re-renders a JSON layout. Customisable styles must use token classes
  (`rounded-(--radius-card)`), not Tailwind scale classes, which are fixed at build time.
- **Shared mods on the web must run in an isolated frame or worker** whose own response
  carries a sandboxing content-security policy (`sandbox allow-scripts; default-src 'none';
  connect-src 'none'`), drawing through a relay and a mediated message API with declared
  capabilities. Shown working. Not safe for shared mods: nsh's default `WebView html=`
  (its sandbox allows popups, which carried the session cookie out), a plain or `blob:`
  worker, and the in-realm module loader (full access to the session).
- **Desktop and mobile cannot isolate or load a code mod from TSX today** (no worker, no
  second VM from TSX, run-time import of a file is refused). So there, code mods are not
  available and sharing is data only (layouts, themes, keys), as decision 4's fallback says.
  Lifting this needs nsh upstream changes or native host code.
- **Canary:** a second UI build served at the same paths and selected by a cookie works
  and needs no router change; a path prefix does not (the app's router and the sign-in
  redirect escape it). Each canary is built with its own app `id` so storage is separate.
- Dev hot reload on the web is state-preserving, 170 to 290 ms from save to screen on our UI.

## Decision 5 (owner, 2026-12-05): personal code mods on desktop and mobile

Allowed. On a person's own desktop or mobile build, code mods load from their local app
home, as in Herdr: trusted code with that person's own access, not sandboxed, never shared
as code from those targets (sharing stays data there, and isolated mods on the web).
nsh 0.8 cannot do this from TSX today (spike 0096), so it needs engineering first: spike
0102 finds the way (native host code that runs a mod in a second VM or the app's VM, or an
upstream nsh change) and what the person is told before they load one.

## Addendum 2026-12-05: local code mods on desktop and mobile (spike 0102)

Full findings: `docs/spikes/0102-local-code-mods.md`. Herdr's app (read at commit `a5b0c75`)
can load a local file as code because it is a native app that owns its JavaScript engine;
our UI runs inside nsh, which refuses a run-time import and has no flag that lifts it.

- **Recommended route:** a Rust native module in our app that owns one QuickJS VM per mod.
  A mod is plain JS in the app home; it returns a declarative tree that our TSX renders,
  and reaches the product through host functions the app relays. No nsh fork and no host
  app of our own. The engine half was proven standalone (load, render, keep last good on
  error, time, memory and stack limits, a confined loader); it was not built inside nsh.
- **Cost:** the app must be packaged with Cargo-built runners per target instead of nsh's
  prebuilt runtime.
- **Reload:** poll file stamps (Herdr does the same), validate, then swap; a broken edit
  keeps the last good version and writes an error file. Proven in the headless VM.
- **Not run:** any desktop or mobile host. Store rules were written from memory and must
  be confirmed before a store build carries a loader.

Open decisions (owner): whether the iOS store build carries the loader; whether a tenant
admin may turn local mods off (policy and audit only: a client flag, not a guarantee);
whether a local mod gets everything the person can do, or only what it declares.

## Decisions on local code mods (owner, 2026-12-06)

1. **The iOS store build does not carry the loader.** Local code mods run on desktop, on
   Android and on personal or development iOS builds. The loader is a build feature that
   the store build leaves out.
2. **A tenant admin can turn local mods off** for the organisation. It is a tenant
   setting the client obeys, with an audit entry on each change; it is a policy, not a
   technical guarantee (a modified client can ignore it), and the UI says so.
3. **A local mod gets only what it declares.** `mod.json` lists capabilities; the person
   approves them when the mod is first loaded and again when the list grows; the relay
   refuses any host call outside the list. This replaces the broad relay assumed in
   decision 5 and in spike 0102 section 9: the warning names the declared capabilities as
   the limit, not as information.
