# 0096: Can nsh reload and load app code at run time (spike)

- **Wave:** 44
- **Crates:** none
- **Depends on:** 0003
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md`, `docs/adr/0004-nsh-web-spike.md`, `docs/adr/0008-ui-build-notes.md`

## Goal

ADR 0015 proposes personal layouts and themes as data, mods as code, and a per-person
switch to a canary build of the UI. Find out, by running it, what nsh 0.8 allows.

## Files you own

`docs/spikes/0096-nsh-runtime-loading.md`. Probe apps live in your scratch directory, not
in the repository. `apps/ui/**` is read-only for you.

## Questions (answer each with [run], [src], [docs] or [nd] as ADR 0004 does)

1. **Dev hot reload.** What does `nsh run --target web` (and desktop, if it can run here)
   do when a source file is saved: full reload or state-preserving? How fast for our app?
2. **Data-driven UI.** Can a running app re-read theme and layout data and re-render
   without a rebuild (theme tokens from JSON at run time; a screen arranged from a JSON
   description)? What in `nsh.json`/`theme.json` is build-time only?
3. **Loading code at run time on the web.** Can the packaged web app `import()` a module
   fetched from the server after start (a TSX mod compiled separately) and render its
   components? What must be compiled how; what content-security policy does it need?
4. **Isolation.** Can such a module run in a Worker or an iframe and still draw (through
   messages)? What would a mod API need to look like for that?
5. **Desktop and mobile.** Same questions for the embedded-VM targets, from source and
   docs if they cannot be run here: loading a file from disk at run time, watching a folder.
6. **Two bundles, one origin.** Can the server serve a second build of the app under a
   path prefix (`/canary/<id>/`) and have it work (`web.base`, hashed assets, routing,
   the session cookie)? Try it with two builds of the probe app.
7. What nsh would need upstream for anything answered "no".

## Report

Findings per question with evidence, a table of what is possible today on web, desktop
and mobile, and a recommendation for ADR 0015's layers 1 and 2 and the canary switch.
