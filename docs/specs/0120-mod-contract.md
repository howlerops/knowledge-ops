# 0120: The local mod contract, with no engine

- **Wave:** 56
- **Crates:** none (UI: `apps/ui`)
- **Depends on:** 0101, 0102
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (Decisions on local code mods, 1 and 3); `docs/spikes/0102-local-code-mods.md` section 8 step 2 and section 9

## Files you own

`apps/ui/src/mods/**` (new), `apps/ui/tests/mods/**` (new), `apps/ui/docs/mods.md` (new),
and the smallest possible wiring in existing UI files to list and render mods from the
stub (name every existing file you touch and why).

## Goal

Freeze the API of a local code mod before any native code is written. A mod returns a
declarative tree that our TSX draws, and reaches the product only through host functions
that its `mod.json` declared and the person approved. This item builds the contract, the
renderer, the capability gate and the trust flow against a **stub engine** (a mod is a
plain function in the test, standing in for the future QuickJS VM). No run-time code
loading: nsh refuses it (spike 0102) and this item does not work around that.

## Behaviour

1. **`mod.json`**: `name`, `version`, `author`, `entry`, `place` (where it mounts; start
   with a panel and a command), `capabilities` (a closed list; propose it from what the
   app's API offers: search, read a record, read files, ask, save a note, network to
   named hosts). A validator with exact error messages; unknown capability or field is
   an error.
2. **Tree schema**: `type` (a closed list of elements), `class` (only token classes of
   the theme; anything else is dropped and reported), `text`, `children`, `on` (handler
   ids, never code). A renderer in TSX; depth and node-count limits; a broken tree shows
   the mod's error to its owner and keeps the last good tree.
3. **Host functions and the gate**: one typed function per capability. A call outside
   the declared and approved list is refused with a typed error and recorded; it never
   reaches the API client. Network is refused unless the host is in the declared list.
   The mod never receives the session token or any credential: calls are relayed by the
   app. Generate `kops.d.ts` from the same definitions (one source of truth) and check in
   the generated file with a test that it is current.
4. **Trust flow**: the warning before first load, naming the declared capabilities **as
   the limit** (ADR 0015 decision 3; reword spike 0102 section 9 accordingly); approval
   stored per device and per mod; asked again when the declared list grows; a "Local
   mods" list in Settings with a switch per mod and a kill switch for all; a persistent
   "Local mods on" marker.
5. **Organisation switch**: when the tenant setting `local_mods` is `off` (spec 0119, in
   work in parallel: code against `GET /v1/admin/local-mods` returning
   `{"local_mods":"allowed"|"off"}` behind your API layer, with a mock in tests) the
   loader UI is hidden, nothing loads, and Settings says the organisation turned it off.
6. **iOS store build**: a single build-time constant `LOCAL_MODS_AVAILABLE` gates the
   whole feature; document in `apps/ui/docs/mods.md` that the store build sets it false
   (ADR 0015 decision 1). With it false nothing of the feature is reachable (test).
7. Two example mods written by hand against the contract (one panel that searches, one
   command that saves a note) used by the tests.

## Acceptance tests (the UI's own test runner, as existing tests under `apps/ui/tests`)

- Validator: accepted and rejected manifests with exact messages.
- Renderer: the two examples render; a non-token class is dropped; an over-limit tree is
  refused; a broken update keeps the last good tree.
- Gate: an undeclared call, a declared but unapproved call, and network to an undeclared
  host are refused and recorded, and the API mock saw no request.
- Trust flow: first load asks; a grown list asks again; kill switch unloads all.
- Organisation `off` and `LOCAL_MODS_AVAILABLE = false` each make the feature unreachable.
- The existing UI tests pass unchanged. State exactly which commands you ran and their
  output tail; if the UI test runner cannot run in this environment, say so and what you
  ran instead.

## Out of scope

The native module and the QuickJS VM; file watching; Android and iOS packaging; sharing
mods (data sharing exists; code is never shared from these targets).
