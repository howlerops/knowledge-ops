# ADR 0015: Dev access and editing the running app

- **Status:** proposed 2026-12-05 (the owner decides; open decisions are listed at the end)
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

## Open decisions (owner)

1. Who can hold dev access: only the operator's own staff (proposed), or also people in
   customer tenants (then: what they can change, and for whom).
2. Canary scope: a per-person switch on the production API (proposed for UI-only changes),
   or always a separate preview deployment.
3. Where the agent runs: the repository's CI (proposed), or a hosted agent service.
4. Mods on the hosted web app: admin-published and dev-authored (proposed), or desktop only.
