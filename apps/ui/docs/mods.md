# Local code mods: the contract (spec 0120)

A local mod is a small program a person puts on their own device to change how the app looks or works.
This page freezes **what a mod is, what it may draw and what it may call**, before any engine exists.
It follows `docs/adr/0015-dev-access-and-editing-the-running-app.md` (Decisions on local code mods) and
`docs/spikes/0102-local-code-mods.md` (sections 8 and 9).

**What exists today:** the contract, the renderer, the capability gate, the trust flow and a *stub*
engine in which a mod is a plain function (`src/mods/stub.ts`). **No code is loaded at run time**: nsh
refuses it (spike 0102 section 1) and nothing here works around that (no `eval`, no `new Function`, no
dynamic import; a test greps for them). The engine that will run a mod's JavaScript (QuickJS in a native
module) is a later item and plugs in behind `ModEngine` in `src/mods/manager.ts`.

## Files

| File | Purpose | Imports `nsh`? |
|---|---|---|
| `capabilities.ts` | the closed capability list and every host function: **the one source of truth** | no |
| `kops.d.ts` | the types a mod author codes against, **generated** from `capabilities.ts` | no |
| `manifest.ts` | `mod.json` validator | no |
| `tree.ts` | tree schema, token classes, limits, `checkTree` | no |
| `gate.ts` | `createHost`: the only object a mod receives | no |
| `trust.ts` | approval record, the warning text | no |
| `manager.ts` | what is listed, approved, on, drawn | no |
| `policy.ts` | the organisation switch | no |
| `stub.ts`, `examples.ts` | stub engine and the two hand-written mods | no |
| `relay.ts` | the port the gate calls: the app's `api` client | uses `../api` |
| `state.ts`, `render.tsx`, `ModsScreen.tsx`, `build.ts` | signals, drawing, Settings > Local mods, the build constants | yes (not `build.ts`) |

Everything marked "no" runs under plain Node, which is how the tests run.

## `mod.json`

```json
{
  "name": "quick-search",
  "version": "1.0.0",
  "author": "Example Author",
  "entry": "quick-search.js",
  "place": "panel",
  "title": "Quick search",
  "capabilities": ["search"]
}
```

| Field | Rule |
|---|---|
| `name` | required; 2 to 40 characters, lower-case letters, digits and `-`, starting with a letter. The key of the approval. |
| `version` | required; `1.2.3`. |
| `author` | required; 1 to 80 characters. |
| `entry` | required; relative path to a `.js` file in the mod's folder; no `..`, `.` or empty parts. |
| `place` | required; `"panel"` (a pane in Settings > Local mods; it returns a tree) or `"command"` (a command the person runs). |
| `title` | optional; what lists show. Defaults to `name`. (An addition to the spec's field list: a command needs a human name.) |
| `capabilities` | required; a list, possibly empty, from the closed list below. |

An unknown field, an unknown capability, a duplicate, or a wrongly shaped value is an error, with an
exact message (`mod.json: unknown field "icon" (known: ...)`). All errors are reported, not just the
first. A refused manifest is listed in Settings with its errors and never loads.

### Capabilities (closed list)

| Spelling | Host functions it grants | What the app does for it |
|---|---|---|
| `search` | `search(query, {limit?})` | `GET /v1/search`, at most 50 hits, reshaped to `{id, type, title, score}` |
| `read_record` | `readRecord(id)` | `GET /v1/nodes/{id}`; `null` when missing or unreadable |
| `read_files` | `listFiles(query?)`, `readFile(id)` | `GET /v1/files`, `/v1/files/{id}`, `/text` |
| `ask` | `ask(question)` | `POST /v1/ask` (one-shot, no thread); returns `{text, citations}` |
| `save_note` | `saveNote(text)` | `POST /v1/memory` as a working-context note |
| `network:<host>` | `fetch(url)` | one entry per host; GET of an https address on exactly that host |

Everything a mod can read is read **as the signed-in person**, so the server's own access rules apply.

**Network in this build.** The web build's content-security policy is `connect-src 'self'`, so the page
cannot reach another host. `fetch` passes every gate check and is then answered with "network requests
are not available in this build". The native module (later item) relays declared hosts.

## The tree

A panel mod's `view()` returns data; the app draws it. Nothing the mod returns is run, styled or
evaluated by nsh as given.

```
{ type, class?, text?, label?, value?, on?, children? }
```

* `type`: one of `column`, `row`, `text`, `heading`, `button`, `input`, `list`, `divider`, `badge`, `callout`.
  Anything else refuses the whole tree.
* `class`: space-separated **theme token classes** only: `bg-`, `text-` and `border-` plus a colour token
  of `theme.json` (`bg-surface`, `text-text-2`, `border-border` ...), the type sizes `text-meta`,
  `text-ui`, `text-prose`, `text-h2`, `text-h1`, and the radii `rounded-control`, `rounded-card`,
  `rounded-bubble`. A test checks the table against `theme.json`. Any other class is **dropped and
  reported** (`root.class: "p-4" is not a theme token class (dropped)`); the person sees the report under
  the mod. The renderer never passes the mod's string to nsh: it looks each token up in a table of
  literal classes.
* `text`, `label`, `value`: strings up to 2000 characters. `label` is the accessible name of an `input`
  (required) or `button`; `value` is an input's current text (the mod keeps its own state).
* `on`: handler **ids**, never code: `{ press }` on a `button`, `{ change, submit }` on an `input`. An id is
  lower-case letters, digits, `-` and `_`, starting with a letter, at most 48. Anything else (a function,
  a string with spaces or brackets) refuses the tree. The host runs a handler only if the last good tree
  named its id.
* `children`: on `column`, `row`, `list`, `callout` only.
* Limits: depth 8, 200 nodes, 8 classes per node, 3 handlers per node. A field outside the schema is
  dropped and reported. A getter that throws, a cycle (it is just too deep) or a non-object node refuses
  the tree.

**A broken update keeps the last good tree.** If `view()` throws or returns a refused tree after a
handler ran, the panel keeps drawing the previous tree, and the mod's card in Settings shows the error
(only the person on this device sees it; nothing is sent).

An `input` is drawn once per structure: a redraw that only changes typed text does not remount it, so the
field keeps the keyboard.

## The gate (what a mod can reach)

`createHost` (`gate.ts`) builds `kops`, the one object a mod is given. For every call it checks, in order:

1. the mod is still loaded (else `unloaded`);
2. the capability is **declared** in `mod.json` (else `undeclared`);
3. it is **approved** on this device (else `unapproved`; approval counts only where also declared);
4. the arguments (types, lengths, ranges; else `bad_arguments`);
5. for `fetch`: the URL is `https` on port 443 with no user name, and its host is exactly one of the
   declared `network:<host>` entries, no sub-domains (else `bad_arguments` or `host_not_declared`).

A refused call rejects with a typed `KopsError`, is **recorded** (function, capability, outcome, code; a
counter, not a clock; never the mod's text) and **does not call the port**. Only after every check does
the gate call the `ModApiPort`, a closure variable the mod cannot name; `relay.ts` implements the port
over the app's own `api` client, which holds the session (cookie, or the in-memory dev token). So:

* the mod never receives the session token, a header or a response object; results are JSON copies, at
  most 256 KB, reshaped to the small types in `kops.d.ts`;
* `kops` is frozen; there is no way from it to the port;
* the kill switch, a switch off and the organisation's switch make every later call fail with `unloaded`
  even if the mod kept a reference.

**What this does not do.** The stub engine has no VM, so there is nothing yet to stop a mod from using
other globals. The real engine must run a mod in a context that has `kops` and no other host access
(no `fetch`, no `eval`; spike 0102 section 8 step 4). The gate is the app-side half of that boundary.

## Trust flow

* **First load asks.** The warning (below) names the declared capabilities **as the limit**.
* **Per device, per mod.** The approval is stored in the device's `Storage` (`kops.local-mods.trust.v1`),
  keyed by `name`; a new device asks again. A write that fails is said in Settings and holds for this run.
* **A grown list asks again**, naming what is new. A list that shrinks needs no question and narrows what
  is stored, so growing it back asks again. A new version with the same list is not asked again.
* **Settings > Local mods**: every mod with a switch, what it declares, its error, what was left out of
  its drawing, the refused calls, and **Turn all local mods off** (the kill switch; it is stored and
  survives a restart until "Turn local mods back on").
* **"Local mods on"** shows at the top of the app while any mod is running, with a Manage button.

### The warning (spike 0102 section 9, reworded for ADR 0015 decision 3)

Section 9 of the spike assumed a broad relay ("This code can do anything you can do in this app ... The
list of declared capabilities is for the person's information"). ADR 0015 decision 3 replaced that, so
the text is now:

> **Load this mod?**
> **<title> (<name> <version>) by <author>**
>
> This mod can use only what it declares below, and only through this app. Each item is a limit: a call to
> anything else is refused and recorded, and you can see the refusals under Local mods.
>
> What it declares, it can do as you. Anything it reads is read with your access, and what it sends to a
> named address leaves your organisation. The mod's code is not reviewed by us or by your organisation.
>
> Only load code you wrote, code you have read, or code from someone you trust. If an assistant wrote it
> for you, read what it changed first. You will be asked again if the list grows.
>
> What it declares (the most it can do through the app): <one line per capability>
>
> [Cancel]  [Load on this device]

When the list grew the title is "This mod now asks for more" and the new lines are listed again under
"New since you last approved it". The strings are in `trust.ts` (`warningFor`). The spike file itself
is outside this item's lane: its section 9 still has the old wording and needs the same change.

## The organisation switch

`GET /v1/admin/local-mods` returns `{"local_mods": "allowed" | "off"}` (spec 0119). The app asks once
after sign-in, through `api.localMods()` (`src/api/client.ts`). Only `allowed` lets anything load or show:

* `off`: the list and controls are hidden, nothing loads (what was running is unloaded), and Settings >
  Local mods says "Your organisation has turned local mods off ... This is a policy this app follows; a
  modified app could ignore it, so it is not a technical guarantee."
* A failed request or any other answer **fails closed** (`org_unreachable`): mods stay off, Settings says
  the setting could not be read.

## The iOS store build

`LOCAL_MODS_AVAILABLE` in `src/mods/build.ts` is the single build-time constant that gates the whole
feature (ADR 0015 decision 1: the store build leaves the loader out). **The iOS store build must set it
to `false`** (change that one line; it is `export const LOCAL_MODS_AVAILABLE = true;`). With it `false`:

* no Settings tab, no `/settings/mods` address (it falls back to Models), no marker;
* `startMods` returns before reading storage or asking the server; the manager ignores every call;
* the route for the organisation's switch is never requested.

A test runs the manager with `available: false` and checks all of this, and that `api.localMods()` has one
caller, behind the constant. **Not checked:** that nsh's bundler removes the unreachable code from the
store bundle (dead-code elimination was not verified; the feature is unreachable, not necessarily absent
from the binary). Verify that in the store build if "absent" is required.

`STUB_EXAMPLE_MODS` (same file) lists the two example mods through the stub engine while there is no
engine. **Set it to `false` when the native module lands** (and before any build where listing example
mods would be wrong).

## `kops.d.ts`

Generated; a test fails if it is stale:

    node --import ./apps/ui/tests/mods/register.mjs apps/ui/tests/mods/gen-dts.mjs

`src/mods/contract-check.ts` (type-checked by `tsc -p .`, never imported) fails to compile when the
hand-written host types and the generated file disagree.

## Tests

    node apps/ui/tests/mods/run.mjs          # pure logic under Node: no build, no browser (38 checks)
    node apps/ui/tests/mods/run.mjs --ui     # plus the Playwright checks against the built app

`contract.test.mjs` covers the validator (exact messages), the tree (examples, dropped classes, limits,
code-as-handler, last good tree kept), the gate (undeclared, unapproved, host not declared, bad arguments,
no credential, the mock API's request log), the trust flow, the kill switch, the organisation switch and
`LOCAL_MODS_AVAILABLE = false`. `ui.test.mjs` drives Settings > Local mods in the built app.
`tests/mock-api.mjs` gained `GET /v1/admin/local-mods`, `GET /v1/search` and the `localMods` and
`localModsFail` knobs.

## Out of scope here

The native module and QuickJS; file watching; Android and iOS packaging; sharing mods (code is never
shared from these targets); reporting loaded mods to the server (`POST /v1/me/local-mods/loaded` of
spec 0119; not required by spec 0120).
