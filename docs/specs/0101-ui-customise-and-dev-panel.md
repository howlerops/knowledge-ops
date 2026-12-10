# 0101: UI: apply customisations, the Customise screen, the dev panel

- **Wave:** 47
- **Crates:** none (`apps/ui`)
- **Depends on:** 0096, 0097, 0098
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (layers 1 and 3)

## Goal

The app applies what `GET /v1/custom/effective` returns, lets a person edit, share and
enable customisations, and shows a dev panel to people with dev access.

## Files you own

`apps/ui/**` (source, tests, docs screenshots, README). The mock API used by
`apps/ui/tests` is yours to extend. No server code.

## Behaviour

1. **Apply.** On start and after any change, fetch `effective` and apply: theme tokens
   (`setTheme`, both modes), settings (theme mode, density, text size, scale, sidebar,
   reduce motion, send on enter, start screen), keys (a command registry with the ids
   the server knows: read `crates/api/AGENTS.md`, "Customisation as data"; every listed
   command must really do its thing), layout (arrange the shell from the tree; with none,
   today's shell). Styles that must follow tokens use token classes (spike 0096). If
   `effective` fails or an item is listed under `skipped`, the app keeps working with
   the last good values and shows the reason in Customise, never a broken screen.
2. **Customise screen** (under Settings): per kind, what is in effect and where each
   part comes from (mandatory organisation, mine, team, organisation default, built-in);
   edit mine with a form for settings and keys, colour inputs for theme tokens, and a
   JSON editor for layout with the server's validation error shown at its path; live
   preview before saving; revert to last saved. Share one of mine with a team I am in;
   turn a team item on or off; mandatory items are shown locked. Tenant admins get the
   organisation items and the mandatory switch.
3. **Dev panel** (only when `me.dev_access`): a button in the shell opens a panel to
   describe a change; it attaches the current route and, if the person agrees each time,
   a screenshot of the app (say plainly what is captured; if nsh cannot capture one,
   say so in the panel and send none). It lists my requests with status, the pull
   request link when present, and, when a request has a `canary_id`, "Try this build" /
   "Back to normal" (`POST`/`DELETE /v1/dev/canary`, then reload). While a canary is
   active (`me.canary`), a persistent banner says so with the way back.
   The canary routes and the result fields are being built in spec 0100 at the same
   time: code against that spec's text and the mock; note anything that needs
   reconciling.
4. Works on phone width; keyboard reachable; labels for assistive technology as the
   other screens do.

## Acceptance tests

- Mock-API Playwright tests (`node apps/ui/tests/run.mjs` stays green and gains tests):
  theme and settings applied from `effective`; a key chord runs its command and a
  rebound chord replaces it; a layout rearranges the shell; a skipped item is reported
  and the app still renders; editing, validation error at a path, share, enable,
  mandatory locked; admin sees organisation controls and a member does not; the dev
  button is absent without `dev_access`; filing a request sends exactly the declared
  fields; the canary banner and switch.
- Screenshots of the new screens (light, dark, phone) in `apps/ui/docs/`.
- `tsc -p apps/ui` clean, as ADR 0008 describes.

## Out of scope

Code mods (layer 2), desktop app-home files, server changes.
