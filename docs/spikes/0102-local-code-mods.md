# Spike 0102: personal code mods on desktop and mobile: how

Spec: `docs/specs/0102-local-code-mods-spike.md`. Feeds `docs/adr/0015-dev-access-and-editing-the-running-app.md`
(decision 5: personal code mods load from a local app home on a person's own desktop or mobile build, trusted, not
sandboxed, never shared as code from those targets). Builds on `docs/spikes/0096-nsh-runtime-loading.md`.

Tags as in ADR 0004: **[run]** verified by running it, **[src]** read in the source, **[docs]** read in the docs,
**[nd]** not determined. Subjects: nsh 0.8.0 (`01948fb`, the CLI built for spike 0096, not rebuilt), and Herdr
(`herdr-app`, commit `a5b0c75`, read-only reference, a native Rust app on GPUI). Probes are in the scratchpad
(`.../scratchpad/w102/`): `p1` run-time import refusals, `p2` folder polling and last-good reload, `p3` a second
QuickJS VM that runs a mod (standalone Rust, not inside nsh), `p4` what `nsh build` makes of a TSX mod. No repository
file other than this one was written. No GTK, WebKitGTK, Xcode, Android SDK or emulator exists here, so no desktop
or mobile host was run. `nsh test` (the embedded QuickJS VM, headless, hardened like a release build) was the only nsh
runtime used. [run] below means that, or standalone Rust for `p3`.

## Answer in short

1. **Where nsh refuses.** A TSX `import(path)` goes to QuickJS's module loader, which `nsh-js` replaces
   (`crates/nsh-js/src/modules.rs`, `Loader::load` line 992, `load` line 1044). It serves only two things: a registered
   native module (`nsh`, `nsh/*`, a Rust nshm) or a **chunk the host handed over** (`table.chunks.code`). Anything else
   throws at line 1072: `could not load module '<name>' (only registered native modules and bundle chunks can be
   imported at run time)`. The one door left open is the global `__nsh_import(id, needs)` (`chunks.rs`, line 87): it
   asks the **platform host** for a flat file `<stem>.js` and the host answers through `MountSink::load_chunk`
   (`nsh-engine/src/lib.rs` line 872), which **refuses by default**. Only the web page and the **macOS** surface
   implement it (`nsh-platform-macos/src/surface.rs` line 188, reading a directory `AppOptions.chunks`, whose doc comment
   says "a directory the app keeps its own delivered modules in"). Linux, Windows, iOS, Android, GPUI and TUI do not.
   [run] both refusals, [src] the code paths.
2. **No flag, capability or dev mode lifts it.** `nsh.json` `capabilities` has no module-loading grant (fields: process,
   fs, network, webview, status bar, clipboard, picker, share, speech, notifications, audio) [src]. `nsh build --split`
   only changes how the app's *own* dynamic imports are compiled. A development host (`nsh run`) only turns off
   hardening (`Policy::development()`: `eval` and `Function` come back); the loader refuses the same [src, docs]. In a
   hardened VM `eval` is undefined and `new Function` throws [run].
3. **The least invasive way that works on all three desktops and Android store builds, with no fork of nsh and no host
   of our own: option (a2), a Rust nshm in `ext/` that owns a second QuickJS VM per mod and returns a UI tree** (the
   pattern Herdr uses). The mod is plain JS in the app home, no build step. The VM part was run standalone and works
   (section 5). It costs a packaging change: the app becomes "TSX with Rust", packaged with a runner built with Cargo
   instead of the prebuilt runtime [docs].
4. **Option (a) as the spec words it (a native module that evaluates the file in the app's own VM) is not possible with
   nsh's public module API**: `ModuleCx` and `System` give a module function no handle to the VM, to
   `Host::add_chunk_source` or to `EngineControl` [src]. It would need nsh changes, which is option (c).
5. **iOS store builds are the hard case.** Apple's rules (from memory, [nd], to verify) forbid downloading code that
   changes the app's features, except what runs in WebKit and a narrow interpreter clause; Google Play allows code in an
   interpreter or web view with indirect API access. Recommendation: build (a2) behind a Cargo feature, ship it on
   desktop and Android, and keep it **off in the iOS store build** until the owner decides (section 6).

## 1. Where and why nsh refuses a run-time import (the code path)

What was run: `p1/App.tsx` under `nsh test` (hardened, no `capabilities` limit except an fs grant to the probe folder),
after it wrote `mods/mod1.js` (`export const x = 1;`). [run]

| Attempt from TSX | Result [run] |
|---|---|
| `typeof globalThis.__nsh_import` | `function` (it exists in the app's realm) |
| `__nsh_import("mod1.js", [])` | `could not load chunk 'mod1.js': this host does not load chunks (the app was built split)` |
| `__nsh_import("/abs/path/mod1.js", [])` | `'/abs/path/mod1.js' is not a chunk of this app` |
| `import("/abs/path/mod1.js")` | `could not load module '/abs/...' (only registered native modules and bundle chunks can be imported at run time)` |
| `import("file:///abs/...")`, `import("./mods/mod1.js")` | same message (the relative one names `mods/mod1.js`) |
| `eval("1+1")` | `eval is not defined` |
| `new Function("return 2")` | `the Function constructor is disabled: nsh runs no code from strings (development builds allow it)` |
| `readFile(".../mod1.js", "utf8")` | works (19 bytes): the file is readable as **data** |

The path, in order [src]:

1. `import(x)` in the bundle is QuickJS `JS_LoadModule`. nsh installs `Resolver` (`modules.rs` line 948: standard names
   are mapped, everything else keeps its name through `normalize_chunk`) and `Loader` (line 992).
2. `Loader::load` makes a native module through `load_native`, which calls `load` (line 1044). `load` first asks the
   module table for the name's exports (`table.export_names(name)`: `nsh`, `nsh:rt`, `nsh/*`, the registries the
   runtime and the host's UI sets declare). If the name is not one, it takes a chunk the host gave
   (`table.chunks.code.remove(id)`) and compiles it with `compile_chunk` (an ES module, source or trusted bytecode).
3. If neither: `JS_ThrowReferenceError` at **line 1072**, the message above. This is the refusal for `import(path)`.
4. `__nsh_import(id, needs)` (`chunks.rs` line 87) is the bundler's rewrite of `import("./Screen")` in a split bundle.
   It checks that every id is a plain `<stem>.js` (`is_chunk_name`, line 122: no directory, scheme, query, escape), puts
   missing ones in a queue (line 109), and the engine asks the platform (`nsh-engine/src/lib.rs` `load_chunks`, line
   3950, `sink.load_chunk(&id)`). If the sink returns false the engine answers with the error in the table above
   (line 3956). `MountSink::load_chunk` defaults to `false` (line 872).
5. Implementations of `load_chunk`: the web page (it fetches) and `nsh-platform-macos` (reads `AppOptions.chunks/<id>`
   on a background queue, as **source**, "files can be replaced: bytecode only comes from trusted resources"). None in
   `nsh-platform-linux`, `-windows`, `-ios`, `-android`, `-gpui`, `-tui` (`grep "fn load_chunk"` finds only the engine,
   its test and macOS) [src].
6. Once a chunk is compiled it is an ES module in **the app's own VM**: it gets the full `nsh` surface the registries
   export, the app's grants, no isolation. Chunks the bundle carries are given before the entry runs (`Bundle::chunks`),
   so packaged native apps never ask.

What lifts it:

| Lever | Lifts the refusal? |
|---|---|
| `nsh.json` `capabilities` | No: no capability concerns modules [src]. |
| `nsh build` flags | No: `--split` only changes the app's own chunks. |
| Dev mode (`nsh run`, `Policy::development()`) | No for the loader. It restores `eval` and `Function` (and unfrozen prototypes) [src, docs]. Not run here (needs a host). |
| A host's `MountSink::load_chunk` + a directory | **Yes**: that is the intended seam. macOS has it; the others need a patch (option c). |
| A host's `Bundle::chunks` | Yes, but at bundle load time from the host's own code, not from TSX. |
| Signed package (`runPackage`, `nsh/updater`) | Yes, replaces or adds code, but only a verified, build-numbered package from a trusted root [docs]; not for a person's own folder. |

## 2. Herdr: how it does local mods, and what transfers

Read from `/home/user/herdrdev/herdr-app` (a5b0c75). Herdr is a native Rust desktop app on GPUI; nsh is not involved.
All [src] unless marked.

**File to running code.** A mod is a folder `mods/<name>/` in the app home (`~/.config/herdr-app`) with `mod.json`
(placement, title, optional palette entries) and `main.js` (`defaults/mods/pane/{mod.json,main.js}`). The code is **plain
JavaScript ES modules, no TypeScript step and no bundler**: the host reads the file as text (`read_module_source` in
`crates/herdr-shell/src/engine/quickjs/mod.rs`, 8 MiB cap) and declares it as a QuickJS module. Resolution is
`AppModules` (a `Resolver` and `Loader`): relative files inside the mod folder only (a path outside the application
directory throws `resolves outside the application directory`), bare names only for built-ins (`gpui-kit`, `gpui-base`,
`herdr`, and Rust functions the host registered at compile time, which become importable modules through generated stubs
so a wrong name fails at link time, `host_modules.rs`). Each load tags the module name `path?v=<generation>`, so a
reload imports a new module instead of hitting the cache. A code cache keyed by a fingerprint of the sources avoids
re-evaluation (`code_cache.rs`). The engine is `quickjs-jit` through an `rquickjs-compat` crate and a vendored
`quickjs-jit-runtime` (top-level `Cargo.toml`): the same QuickJS family nsh pins (`quickjs-jit =0.14.2`, nsh
`Cargo.toml` line 265).

**How a mod draws.** A mod exports a class `extends View` with `render(cx)` that returns element objects built with a
builder API (`div().p(3).on_click(...)`, `svg`, `image`). "The script describes, Rust draws" (`defaults/AGENTS.md`):
elements are JS objects with an integer `__id` recorded as operations in a spec arena; the Rust side turns the snapshot
into GPUI elements (`materialize`); callbacks are kept by id in an arena. `render` runs only when `cx.notify()`
invalidates the snapshot. No HTML, CSS, web view, Node APIs or `setTimeout` for mods.

**Reload and last good.** `ShellRuntime::watch` (`crates/herdr-shell/src/watch.rs`) **polls `stat` stamps on a 250 ms
timer** with a 200 ms debounce, at most 4096 files and 8 levels deep; it does *not* use `notify` for this (the file even
explains why: a real watcher would lower latency and see renames that keep size and time). The `notify` crate is used
only for the mod-visible `watchFolder(path)` API (`src/files.rs`). A reload does all fallible work (re-evaluate the
module, build the view) **before** touching the live entity, so a failed build keeps the last good snapshot on screen
with an error banner over it (`view.rs` `draw`); a view that never rendered shows an error surface. The entity (window,
focus, optional serialized state) survives. Layouts, keys and settings follow the same rule with `<name>.error` files,
and `ctrl-alt-shift-escape` is a reset that sets them aside.

**API surface and types.** `defaults/herdr.d.ts` ("Generated by Herdr; do not edit") describes what a mod may ask of
the app and the machine (`exec`, `hc`, `readTextFile`, `writeTextFile` with a stale-snapshot check, `pickFolder`,
`panes()`, `run(command)`, `theme()`, `props()`, `watchFolder`...). `gpui-kit.d.ts` is generated from the same tables
the runtime dispatches through (`typings.rs`), so a name that type-checks is a name the dispatcher accepts. Both, and a
1500-line `AGENTS.md` for the person's agent, are rewritten on every start. Shipped mods (`defaults/mods/*`) are
update-on-start; personal copies are not.

**`herdr-app check <mod>`.** The same binary in check mode (`src/main.rs`, `host.rs`): it installs a check policy
(shared state in memory, `checking()` true so a mod can skip side effects), loads the mod once and renders it once,
printing `check passed: <dir>` (exit 0) or the error and `check failed` (exit 1). It checks the initial description and
eager elements only: no layout, no deferred rows, no later async states ("it does not replace looking at the result").
It needs the toolkit to open a window (`check did not run: the window never opened`). Link-only mods are checked with
`ShellRuntime::check_module(dir, "link.js", "handleLink")`, which verifies the export without running the module.

**Trust model** (`docs/security.md`): "A mod is trusted JavaScript running inside Herdr. It can run programs with your
environment, fetch URLs and read files ... There is no permission prompt ... treat it like a shell script you would
run yourself." `capabilities()` in `src/mods.rs` grants unrestricted exec and network, read of the home, write of the app
home, storage and clipboard. Herdr has no per-mod permission list and no sharing.

**What maps onto our options.**

| Herdr piece | Our option |
|---|---|
| A host that owns the VM and draws what JS returns | (a2): a Rust nshm owns the VM; the TSX app draws the returned tree. (b) is the same idea one level out (our own host app). |
| Plain JS mods, no build, typed by a generated `.d.ts` and `// @ts-check` | Needed on mobile, where there is no `nsh` CLI: (a2) fits, (c) and (d) do not (they need `nsh build`). |
| Poll `stat` at 250 ms with debounce, last good kept, `.error` file | Provable in TSX today (section 4); nothing from Herdr's code is needed. |
| `check` command | In (a2) it can be **headless**, a small binary on the same crate, better than Herdr's (which needs a window). |
| Trusted, no prompts | Same trust decision as ADR 0015 decision 5; we add the warning text of section 9. |

**Does the Herdr approach need our own native host around nsh?** No. Herdr needs a host because its UI *is* the host.
Ours is nsh TSX, and nsh's own mechanism for native code, an nshm crate in `ext/` with `#[module]` and `#[native_module]`
(`async fn` returns a Promise, `blocking(..)` keeps work off the UI thread, [docs]), is enough to own VMs, threads and a
file watcher. What does not carry over is Herdr's tight loop (a callback arena and a spec arena inside one process
drawing straight into GPUI): ours crosses a Promise and JSON boundary into TSX, where the tree must be keyed and
re-rendered (shown cheap in 0096: 94 ms for a layout swap on the web). The real price is not a host but the packaging
change (the app needs a Cargo-built runner for each target). Option (b) is only worth it if we want a mod to draw with
real nsh components in a second VM, and then we own five hosts.

## 3. The options

Effort is rough engineering effort for us, [src] estimates unless run. "Draws" is what the mod can put on screen.

| | What it takes | Mod can draw | Mod access | Upgrade risk (nsh 0.8 to next) | Desktop | iOS | Android |
|---|---|---|---|---|---|---|---|
| **a** Native module that evaluates the file in the app's VM | Not possible with the public API: a module function has no VM handle ([src] `ModuleCx`, `System`). Needs an nsh change, so it collapses into (c). | n/a | n/a | n/a | n/a | n/a | n/a |
| **a2** Rust nshm in `ext/` that owns **one QuickJS VM per mod** (`rquickjs` pinned equal to nsh's `=0.14.2`), loads `main.js` from the app home with a confined loader, calls `render()`, returns a JSON tree; TSX renders it with a whitelist and sends events back by id; Rust `notify` or polling for reload. About 1500 to 2500 lines Rust, about 500 lines TSX (renderer, host-call relay, errors, settings screen), a mod `.d.ts` generator, a headless `check`. Packaging becomes Cargo-built runners. | Only what our renderer whitelists (View, Text, Button, Input, List, Image, token classes), themed like the app. No native views. | Only the host functions we expose (`search`, `ask`, API calls relayed through the app's session, files in a mod data folder). Own VM, no fs, process, network or timers unless exposed (run, section 5). This is **less** than "everything the person can do" until we expose it, which is the right default. | Medium: the nshm macro API and the pinned QuickJS must follow nsh (`nsh add` checks the `nsh-core` requirement [docs]); no `nsh:rt` or internal global is touched. Mods themselves (plain JS against our API) are unaffected by nsh upgrades. | Yes (packaged runner, Cargo) | Technically yes; **store rules unclear** (section 6) | Yes |
| **b** Host app that embeds nsh (`AppView`, `NshAppView`, `NshView`) and starts a second VM per mod | We write and sign five host apps: Rust for macOS, Windows, Linux and GPUI; Swift for iOS (`NshAppView.loadBundle`); Kotlin for Android (`NshView.loadAssetBundle`); the main UI in one view, each mod in another, placed through a host-registered native component ([docs] native-components, [nd] whether a view can nest). Per-view limits and grants exist (`setLimits`, `setGrantedCapabilities`). About 5 hosts x 1 to 2 months, plus the update and sign-in story. | Real nsh components in the mod's own view, its own theme tokens given by the host | Narrowed per view by grants; talks to the app by `nsh/host` messages | High: embed APIs are 0.x and per platform; Swift and Kotlin hosts load **built** bundles only | Yes (Rust hosts; no Swift/C# desktop view yet [docs]) | Yes | Yes |
| **c** Patch nsh: give `MountSink::load_chunk` to Linux, Windows, iOS, Android and GPUI hosts, reading `AppOptions.chunks` | macOS is the model: about 40 lines (message, handler, option). Estimate 40 to 60 lines per host, plus a `nsh.json` key the packager hands the runner (`"chunks": "${dataDir}/mods"`), docs and a Rust test (`nsh-engine/tests/engine/split.rs` has the pattern): **300 to 500 lines in five crates**. **Not built** (a full nsh build is 25 minutes, the machine was busy; we would also have to build every runtime ourselves instead of using the prebuilt ones). Could be proposed upstream: macOS already documents the use. | Anything the app draws: full `nsh` and TSX (built with `nsh build Mod.tsx --release`: 7 ms, 456 bytes [run, p4]) | **Everything the app has**: same VM, same grants, same session (matches "can do anything you can do in the app"; no sandbox possible) | High: a built mod's first line is `e.target?.("0.8.0")` plus `e.setup(null,null,null,null, appInfo)` and it imports `nsh:rt` (internal) [run, p4]; setup replaces the host's theme if the mod was built with one [run, 0096]. Rebuild every mod per nsh version. Carrying a fork adds merge cost. | Yes after patch (macOS today) | Patch, plus a built bundle must be copied in: no `nsh` CLI on a phone | Same |
| **d** No code at run time: a personal build made from the app home | Person installs the `nsh` CLI (prebuilt distribution [docs]); our UI source plus a `mods/` folder are built by `nsh run` (dev host, hot update, hardening off) or `nsh package` (TSX-only app: prebuilt runtime, seconds [docs]; 11 to 13 s on web [run, 0096]). Effort for us: a documented extension point in `apps/ui` (a generated `mods/index.ts`) and a script. | Anything (it is source of the app) | Everything, and it is no longer a mod: it is a fork of the UI | Highest: every product update means rebuilding, and a mod can break against changed internals | Yes (developers) | Needs Xcode and signing; a free profile expires in 7 days [nd]; not for a normal person | Sideloaded APK is easy; Play build can't carry it |
| **e** Mod as a local web page in a web view, talking by messages | `WebView html=` or `src=` with `window.nsh.postMessage(string)` and `ref.postMessage(string)` [docs, 0096]; app reads the mod's HTML/JS from the app home and mediates a capability API. About 600 lines TSX; **no Rust, no packaging change**. | Its own DOM and CSS in the OS web view (not nsh components, not themed by nsh: tokens must be passed in) | Whatever the page can do itself: network reach from inline HTML on native was **not tested** [nd]; `capabilities.webview.hosts` only governs navigation [docs]; plus the app's mediated API | Low: strings in and out. On the web target, the default frame's sandbox leaks through popups (0096), on native [nd] | Yes (WebKitGTK, WKWebView, WebView2: needs a host with web views; Linux needs the `webview` feature and WebKitGTK to build [docs]) | Yes, and **best placed for store rules** (code runs in WebKit) | Yes (Play allows JS in a web view) |

Notes on the table:

- (a2) is also the only option that gives a real boundary on native targets, which 0096 found impossible from TSX. It
  could therefore carry shared mods on desktop and mobile later; ADR 0015 decision 5 says not to, and this spike does
  not change that.
- (a2) was proven for its engine half only (section 5). The nsh-integration half (an `ext/` crate built into a runner)
  was **not built**: the first build of an `ext/` app compiles `nsh-core` and about 60 crates plus the app's runner
  (minutes, gigabytes of disk) [docs], and the machine was loaded. The pieces on the TSX side (tree renderer,
  keyed re-render, mediated calls, reload, last good) were shown in 0096 and section 4.
- (d) is "edit the app" (ADR 0015 layer 3 for a person), not a mod system. It is the cheapest thing to offer developers
  and the wrong answer for a person with a phone.

## 4. Folder watching

| | Polling `stat` | Native watcher |
|---|---|---|
| In TSX | **Only choice**: `fs/promises` has no watch; `typeof fs.watch` is `undefined` [run, 0096]. | None. |
| In a Rust nshm | Possible | `notify` crate: inotify, FSEvents, ReadDirectoryChangesW; Android has `FileObserver`; iOS has no reliable watcher for files changed by the Files app [nd]. |
| Latency | A 50 ms timer saw saves in 41 to 51 ms [run, p2]. Herdr uses 250 ms. | Milliseconds. |
| Cost | One `stat` per file per poll; fine for a handful of files (Herdr caps 4096 files, depth 8). | Event driven; needs de-bounce; editors write temp files and rename. |
| Misses | `mtimeMs` has sub-millisecond precision here (`1796491077713.6785`) [run]; two writes within one tick collapse to the last (shown: the last content won, one reload fewer) [run]; a rename that keeps size and time would be missed, so use `mtimeMs + size`, and also `readdir` the folder for added or removed files. | Misses nothing, but loses events on overflow and network drives. |

Recommendation: **poll `stat` at 250 ms (desktop) and only while the app is in the foreground (mobile), with a manual
"Reload mods" action and a reload on foreground**; add `notify` inside the (a2) crate on desktop later if latency or
battery asks for it (Herdr itself ships polling).

Reload that keeps the last good version, proved in `nsh test` (`p2`, TSX only, JSON mod standing in for code) [run]:

- poll `stat` every 50 ms; on a new `mtimeMs:size` read the file, **validate first**, then swap the shown value;
- on a parse error or a shape error: keep the shown value (it stayed `v1/a` through a syntax error and a type error),
  write `mod.error` beside the mod (it existed after the bad edit), and show the message;
- on the next good edit: shown value replaced (`v3`, via write-temp-then-rename), `mod.error` removed;
- back-to-back writes of the same size: the last one won (`v5`), one intermediate state skipped.

For code, the same rule is "construct the new VM, load, render once; only if all three pass, swap and drop the old VM"
(section 5 ran this: every failure kept the previous tree).

## 5. What was run for the core of the chosen option

`p3` is a standalone Rust program (`quickjs-jit =0.14.2`, no `jit-abi`, i.e. the interpreter, the same crate nsh pins,
built offline in 33 s at `-j1`). It is **not inside nsh**. It makes a runtime per mod with an 8 MiB heap limit, a 256 KiB
stack limit and an interrupt handler with a 200 ms budget per call; a module `Resolver` and `Loader` confined to the
mod folder; one global function `__host(capability, json)` that throws unless the capability was declared; then loads
`main.js`, calls the default export, and serialises the result. Results [run]:

| Case | Result |
|---|---|
| Good mod | tree returned, load plus render 2.1 ms (debug, opt-level 1) |
| Syntax error / throw at load / throw in `render` | error text, **last good tree kept** |
| `for(;;){}` | `interrupted` after 200 ms, last good kept |
| Memory bomb (1 MiB strings in a loop) | `out of memory` after 15 ms, last good kept |
| Unbounded recursion | `Maximum call stack size exceeded`, last good kept |
| `__host("files.read", ..)` undeclared | `capability not declared: files.read`; declared `search` returns, call counted |
| Globals in the mod VM | `require`, `process`, `fetch`, `XMLHttpRequest`, `WebSocket`, `std`, `os`, `setTimeout`, `console` all `undefined` |
| `import "./helper.js"` | works |
| `import "../secret.js"`, `import "/etc/hostname"` | refused: `Error resolving module` |
| `eval` and `new Function` in the mod VM | **work** (`Context::full`): harmless to the app (own VM) but a hardened context should be used so the mod cannot build code from strings, to match nsh |
| Good mod after errors | works, previous errors left no state |

Not shown by `p3`: one process holding nsh's VM and a second one (two `Runtime`s share the C library; Cargo unifies the
single `quickjs-jit-sys` if the versions match [src]; Herdr runs several mod VMs per process, so it is not new), event
callbacks from the tree, async host calls, the JSON-tree renderer in TSX on a native host, and per-platform builds.

## 6. Mobile specifics

Where an app home can live [docs, src; no device was run]:

| | App home | How files get there | Notes |
|---|---|---|---|
| iOS | `${dataDir}`, host chosen (an app container directory); put the home in `Documents/` and set `UIFileSharingEnabled` and `LSSupportsOpeningDocumentsInPlace` in `nsh.json` `ios.infoPlist` [docs: `infoPlist` exists] so the folder appears in Files under "On My iPhone" | Files app copy or share sheet "Open in", Finder file sharing, iCloud Drive if we add the entitlement, an in-app "Import mod" using the picker, and a pull from the person's own git remote | `fs/promises` on iOS and Android: source says native files are available on every native OS (`access.rs` `native_files`), the docs sentence in "Files" about `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on iOS and Android contradicts it. **Not run on a device [nd].** |
| Android | `filesDir/nsh/<app id>` (`${dataDir}` default [docs]); app-specific external storage for a folder the person can reach with a file manager (limited from Android 11) | In-app import through the Storage Access Framework picker (a content URI, copied into the home, because `fs/promises` takes paths), `adb push`, a sync app | A path outside the declared roots is `ERR_ACCESS_DENIED` [run on the desktop VM] |
| Desktop | `~/.config/<product>` or `${dataDir}`; `fs.read`/`fs.write` roots must be fixed in `nsh.json` at build time (a token `${dataDir}` or `${homeDir}` works) | Any editor, git, an agent writing files | The grant must name the home folder, not "anywhere" |

**Mobile cannot run `nsh build`.** So a mod that must be built (options c and d) arrives already built, from a
computer. Plain JS mods (a2) and web pages (e) can be written directly on the device or by an agent.

**What the platform stores allow.** From memory, **[nd] not checked against the current texts in this spike; the owner
or counsel must confirm before a store build ships a loader**:

- **Apple (App Store Review Guideline 2.5.2, and Developer Program License Agreement 3.3.2):** an app may not download,
  install or execute code that introduces or changes features or functionality. Interpreted code may be downloaded only
  if it does not change the app's primary purpose, does not create a store, and does not bypass signing or the sandbox;
  code run in WebKit or JavaScriptCore is the established path. Guideline 4.7 (mini apps, plug-ins) lets an app host
  software only if it runs in WebKit and does **not** expose native platform APIs to it without Apple's permission. Apps
  that are programming environments (educational, with viewable and editable source) have a narrow exception. Plugin
  hosts like Obsidian load JavaScript from a user's folder on iOS and run it in the web view. No JIT outside WebKit
  (nsh's `quickjs-jit` is built without the `jit-abi` feature, so it is an interpreter [src]).
  *Plainly:* a store build of ours must **not** download mod code. Code the person puts in their own folder is
  arguable and can be refused; code run in our own QuickJS with native API access (a2) is the riskiest reading; code in
  a web view (e) is the safest. A personal build (TestFlight, ad hoc, developer signing) is not subject to review.
- **Google Play (Device and Network Abuse policy):** apps may not modify, replace or update themselves except through
  Play, and may not download executable code (dex, JNI, native libraries) from outside Play; the restriction does not
  apply to code that runs in a virtual machine or interpreter that gives only indirect access to Android APIs, such as
  JavaScript in a web view. A QuickJS VM with a narrow host API (a2) fits that exception; a mod that is fetched from a
  server rather than put there by the person is the part to avoid.
- Neither store rule is a technical block: the loader works the same in a store build. The decision is whether to
  ship it enabled. Recommendation: compile it out of the iOS store build (Cargo feature `local-mods`), on in desktop
  and Android builds, on in iOS TestFlight/ad hoc builds.

## 7. What was proved and what was not

Proved by running [run]:

- the two refusals of a file import and their exact messages (section 1); `__nsh_import` exists and is gated by the
  host, not by TSX;
- data files are readable (and writable with a grant) from TSX; `stat` has sub-ms `mtimeMs`;
- poll, validate, keep last good, `.error` file, clear on fix, atomic rename: all in `nsh test`;
- a second QuickJS VM (same crate and version as nsh) loads a mod from a confined folder, enforces time, heap and stack
  limits, exposes only a declared host function, refuses imports outside the folder, and keeps the last good result on
  every failure (standalone Rust);
- `nsh build Mod.tsx --release` output shape: ES module importing `nsh:rt` and `nsh`, starting with
  `e.target?.("0.8.0")` and `e.setup(..., appInfo)` (456 bytes, 7 ms).

Not proved, and why:

- **No desktop or mobile host ran** (no GTK 4, WebKitGTK, Xcode, Android SDK): so the loader on a real host, a chunk
  directory on Linux or Windows, iOS or Android file permissions, web view network reach and message round trips are
  all [src] or [docs].
- **Option (c) was not built**: a full nsh build takes about 25 minutes and the machine was busy; the line count is an
  estimate from the macOS implementation (about 40 lines there).
- **Option (a2) was not built inside nsh**: an `ext/` crate needs a Cargo-built runner (not downloaded, not built: disk
  and CPU). Only its VM half was run.
- Dev-host `eval` (dev bundles allow it) was read in source and docs, not run.
- App store texts were not fetched; section 6 is from memory.
- Two VMs in one runner, symbol clashes, binary size (a quick estimate: QuickJS adds about 1 MB), iOS interpreter
  performance.

## 8. Recommendation

**Build (a2): a Rust nshm that owns a second QuickJS VM per mod, plain JS mods in the app home, a declarative tree drawn
by our TSX.** It needs no fork of nsh and no host of our own, it is the only option that gives limits and a capability
boundary on native targets, it needs no build step on a phone, and it is Herdr's proven shape. Keep (e) as the iOS
store fallback, offer (d) to developers as documentation only, and propose (c) upstream rather than carrying it.

Why not the others: (a) is impossible; (b) means writing five hosts; (c) is small in lines but means building and
carrying our own runtimes, gives mods the whole app with no boundary, and needs a built bundle that breaks on every nsh
upgrade; (d) is a fork of the UI; (e) is cheap but a second UI style and its native network reach is untested.

Order of work:

1. **App home and data mods first (already recommended in 0096)**: `settings.json`, `keys.json`, `layouts/`, `themes/`,
   an `AGENTS.md` for the person's agent, the 250 ms poll, validate-then-swap, `<name>.error`, a safe-mode escape.
   TSX only, all targets. Section 4 is its core.
2. **Mod contract, with no engine**: `mod.json` (name, version, entry, `capabilities`, `place`), the tree schema
   (`type`, `class`, `text`, `children`, `on:` ids; classes whitelisted to token classes), the host function list, and a
   generated `kops.d.ts`. Write mods by hand against it and render them with a stub in `nsh test`. This freezes the
   API before any Rust is written.
3. **The trust UI**: warning, per-folder trust record, "Local mods" list in Settings, kill switch, the organisation
   switch (section 9).
4. **The nshm crate on desktop**: VM per mod (hardened context: no `eval`), confined loader, limits, host-call relay
   through the TSX app (so the person's session is used by the app, not by the mod), reload with last good, a
   headless `kops-check <folder>`. Change packaging to the Cargo-built runner for desktop first.
5. **Android**, same crate; then **iOS personal builds**; **iOS store build** only after the owner's decision on section 6.
6. Optional: `notify`; (c) upstream; (e) for the iOS store.

Open decisions for the owner: whether the iOS store build carries a mod loader at all; whether a tenant admin may
forbid local mods for their organisation (a mod runs with the person's session and can read company knowledge; the
server can only refuse by client flag, so this is a policy and an audit entry, not a technical guarantee); whether mods
should get a general API relay ("anything you can do in the app") or the declared list. The warning below assumes the
broad relay, as decision 5 says.

## 9. The warning before a local mod loads

Shown the first time a folder or a mod is loaded on a device, and again when a mod's declared capabilities grow or a
new mod appears. Not on every edit (that would defeat hot reload); the edit history is the person's own files.

> **Load this mod?**
> **<mod name>** from **<folder path>**
>
> This code can do anything you can do in this app. It can read everything you can read, including your company's
> knowledge and your private notes, change or delete it, and send it to any address on the internet. It is not checked,
> not sandboxed, and not reviewed by us or by your organisation.
>
> Only load code you wrote, code you have read, or code from someone you trust. If an assistant wrote it for you, read
> what it changed first.
>
> Declared by the mod: search, read files, ask, network: example.com
>
> [Show the files]   [Cancel]   [Load on this device]

Rules around it: the choice is stored per device and per folder (a new device asks again); the Settings list shows
every active mod with its author field, its last change and a switch; the app shows a persistent "Local mods on"
marker, and a mod that fails shows its error only to its owner; starting the app with a flag or a key chord turns all
local mods off; a tenant policy "local mods: off" hides the loader. The list of declared capabilities is for the
person's information in a personal mod: it does not limit the mod if the broad relay is enabled.

## Not determined

Desktop and mobile hosts of any kind; two QuickJS runtimes in one packaged nsh runner; `nsh package` of an app with an
`ext/` crate for iOS and Android; web view network reach and CSP on native hosts; iOS Files-app visibility of the app
home; Android scoped-storage reach of an app-specific folder; current Apple and Google store texts; whether a native
view can host a second `NshAppView` inside our layout; `nsh run` dev host `eval` of a mod source; what the packager
passes a runner for a `chunks` directory (option c).

## Side effects

Scratch only. Built one standalone probe crate (`p3`, 33 s, `-j1`, `nice 19`, offline, 34 MB, removed with its
`target/`); ran `nsh test` and `nsh build` (the existing binary) three times; no change to nsh, to the proxy or the
certificates; no downloads. Herdr and nsh sources were read only. No process was left running.
