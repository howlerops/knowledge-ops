# 0102: Personal code mods on desktop and mobile: how (spike)

- **Wave:** 48
- **Crates:** none
- **Depends on:** 0096
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (decision 5), `docs/spikes/0096-nsh-runtime-loading.md`

## Goal

The owner allows personal code mods from a local folder on desktop and mobile. nsh 0.8
refuses a run-time import of a file from TSX. Find the least invasive way to do it.

## Files you own

`docs/spikes/0102-local-code-mods.md`. Probes live in scratch.

## Questions ([run], [src], [docs], [nd])

1. Exactly where and why nsh refuses a run-time import on the embedded-VM targets (the
   code path), and whether a build flag, a capability or a dev mode lifts it.
2. Options, each with what it takes, what it can draw, what access the mod has, and what
   breaks on an nsh upgrade:
   a. a native module (Rust) registered by our app that reads a file from the app home,
      compiles or evaluates it in the app's VM, and returns components;
   b. a host app that embeds nsh (`AppView`/`NshView`) and starts a second VM per mod;
   c. a small patch to nsh (carried as a fork or proposed upstream): size and risk;
   d. no code at run time: mods compiled into a personal build by `nsh run`/`nsh package`
      from the app home (the dev hot-reload path as the product feature on desktop);
   e. a mod as a local web view page talking to the app through messages.
3. Folder watching: polling `stat` versus a native watcher; reload that keeps the last
   good version on error.
4. Mobile specifics: where an app home can live on iOS and Android, how files get there,
   and what the platform stores forbid (downloading and executing code): say plainly what
   is not allowed in a store build.
5. What can be run here (headless VM via `nsh test`) to prove the chosen option's core.
6. Recommendation, with the order to build it and the warning a person sees before
   loading a mod ("this code can do anything you can do in the app").

## Report

Findings, an options table, a recommendation, what could not be run and why.
