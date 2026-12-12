# Spike 0213: recording through the page host

- **Date:** 2026-12-12
- **Question (spec 0213, rule 1):** can the app call `host.call("record.start")` and get an async
  result back from `record.stop`, with the recording's bytes? If not, the host would upload the
  recording itself.
- **Answer:** yes, as base64 in a JSON answer. It needs `capabilities.host` in `apps/ui/nsh.json`,
  and declaring capabilities changes what the app is allowed, so the declaration lists everything
  the app had before. Checked by running the whole existing UI suite on a build with the
  declaration (below).

## How a host call works in nsh 0.8.0 (read in `/var/tmp/nsh-0.8.0/src`)

- TSX: `import { host } from "nsh"`, then `host.call(name, data, { timeout })` returns a
  `Promise`. `host.available()` says whether the page has a host. The default timeout is 30 s;
  `timeout: 0` waits as long as the host takes (used for `record.start`, which waits on the
  browser's microphone prompt).
- Web: `nsh.js` `hostCall` awaits `options.host.call(name, args)`, the object the page's
  `host.js` `createHost()` returns. The answer crosses as JSON only: no `ArrayBuffer`, no `Blob`.
  So the recording goes back as base64 (a 120 s, 16 kHz mono WAV is 3.8 MB, about 5.1 MB of
  base64; well inside what a JSON answer carries). A throw or a rejection in the host reaches the
  app as an error with the thrown message (code `ERR_NSH_HOST_ERROR`); the recorder throws short
  codes (`denied`, `no_microphone`, `busy`, `unavailable`) that `Mic.tsx` turns into sentences.
- Names: 1 to 128 of `[A-Za-z0-9_.:-]`, never `..`. `record.start`, `record.status`,
  `record.stop`, `record.cancel` qualify.
- **Every host function needs a declaration** (`crates/nsh-core/src/access.rs`,
  `allows_host`; "the host's functions are never granted without a declaration", also for apps
  without `capabilities`). Without one, a call fails as denied before it reaches `host.js`.
- **Declaring any capability turns on declared mode.** An app without `capabilities` has
  everything of `Capabilities::all()` (network, web views, status bar, clipboard, picker, share,
  speech, notifications, audio, application, home directory, opening URLs, windows). With a
  `capabilities` object, only what it lists is allowed, and the access is no longer
  "unrestricted": `fetch` uses `redirect: "manual"` and checks each redirect, and media and canvas
  URLs are checked against `network`. So the declaration in `nsh.json` lists all of those, plus
  `"host": ["record.*"]`.
- Alternatives that need no declaration, kept in case the declaration ever breaks something:
  a native component (`player.registerComponent(name, factory)` in the host, `nativeComponent`
  in the app, commands by `ref.command` and answers by `ctx.emit`), or host events
  (`player.hostEvent`, which need no grant). Both are more code for the same result.

## What was checked

1. A copy of `apps/ui` with the declaration (and nothing else changed) was built with
   `nsh package App.tsx --target web`. The build printed no warning about the capabilities.
2. The existing UI suite (`ui.test.mjs`, `docs.test.mjs`, `members.test.mjs`, 249 tests) ran on
   that build: 247 passed, 2 failed. A build of the same sources **without** the declaration
   fails the same two tests, so neither is caused by it:
   - `ui_markdown_links_ask_first_and_open_in_a_new_tab_only_when_told`: the new tab's address is
     `chrome-error://`, because this machine's proxy refuses `example.com`;
   - `panel_sources_a_saved_chart_keeps_its_citations_opens_the_same_evidence_and_marks_edits`:
     fails on the shared working tree with or without the declaration (other work in progress).
3. In Chromium with a fake microphone, `record.start` / `record.stop` round-trip: the app got
   16 kHz mono 16-bit WAV (RIFF header checked) of the expected length, uploaded it, and put the
   words at the cursor. This is `apps/ui/tests/voice.test.mjs`.

Playwright's own Chromium is not installed on this machine (downloads are switched off), so these
runs used a Chromium 158 binary at `/tmp/chromium` through a launch shim outside the repository.
The tests themselves launch Playwright's default Chromium.

## Not checked

- Safari on an iPhone (MediaRecorder gives `audio/mp4` there; the page decodes it with
  `OfflineAudioContext.decodeAudioData`, which Safari supports for AAC). Spec 0213's acceptance
  includes one live check on an iPhone after deploy.
- The native apps (nsh's iOS and Android players): the `record.*` functions exist only in the web
  page's `host.js`. Where a player has no host, `host.available()` is false and the mic is not
  shown; where it has a host without these functions, a press reads "This browser can't record
  here. You can keep typing." Not tried on a device.
