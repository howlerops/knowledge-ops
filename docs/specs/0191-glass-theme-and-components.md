# 0191 (code): a glass theme and the gallery's components across the app

- **Wave:** 107
- **Crates:** none (`apps/ui`)
- **Depends on:** 0186
- **Plan reference:** the owner's request of 2026-12-10: "take and use things similar to
  this gallery https://nsh.dev/play/gallery/index.html but with a theme more like the
  iOS native glass theming"; ADR 0008 (nsh), ADR 0015 (customisation layers)

## Files you own

`apps/ui/**` only.

## References to study first

- The gallery, live (open it with Playwright at desktop and phone widths, click through
  the Apps demos and the Elements you will use) and its source in the local nsh 0.8.0
  checkout: `/var/tmp/nsh-0.8.0/src/examples/gallery`, `examples/nsh-gallery-ui`, and
  the skills under `/var/tmp/nsh-0.8.0/src/skills/` (`nsh`, `nsh-design-guides`).
  Use only what nsh 0.8.0 ships; do not vendor a newer nsh.
- This app's theme tokens (`apps/ui/src/ui/tokens.ts`), its customisation layer (theme
  and layout editors) and its tests. The existing theme stays selectable.

## What to build

1. **A "Glass" theme, light and dark, and make it the default.** The look of current
   iOS: content runs under translucent chrome; bars, the sidebar, the phone tab bar,
   menus, sheets, pills and floating buttons are a blurred, slightly tinted material
   with a hairline border and a soft top highlight; large continuous corner radii
   (capsules for controls); a soft coloured wash behind the content so the material has
   something to refract; the system font stack (`-apple-system`, SF, then the current
   fallback); one system-blue accent; restrained spring motion. Find out how nsh 0.8.0
   expresses backdrop blur on the web target (and say what happens on targets without
   it); where blur is not available the material falls back to a more opaque tint, and
   `prefers-reduced-transparency` and `prefers-reduced-motion` are honoured. Text on
   glass keeps at least 4.5:1 contrast over the wash in both modes (measure it in a
   test over the lightest and darkest wash points). It must go through the app's token
   and theme system, not one-off styles, so the customisation editors keep working and
   a customised theme still applies.
2. **The shell.** Desktop: a glass sidebar with search at the top (like the gallery's)
   and a breadcrumb header. Phone: a floating glass tab bar for the main destinations
   and a collapsing large-title header; the existing drawer goes if the tab bar covers
   it. A **command palette** (Ctrl/Cmd+K, and from the sidebar search) that jumps to any
   screen, searches files and threads by name, and starts an ask.
3. **Gallery components where they fit.** Go through the screens and replace hand-built
   parts with the nsh element that does the job, where it improves the screen. Expected
   at least: SplitView list/detail on desktop with NavStack on phone for files,
   conflicts and threads; Sheet for detail and filters on phone; DataTable for the
   admin lists (people, audit, jobs); Tabs/segmented controls for sub-views; Toast for
   the result of a save, upload or rename; Progress or skeletons while loading; Avatar
   for people; Tree for the ontology; a DiffView or two-column compare for a conflict's
   two values with their sources; Plot for whatever numeric series the API already
   returns (usage, counts over time). No new server routes: use what `/v1` returns
   today, and list in your report what a screen would need from the server to do more.
   Do not force a component where it does not help; list each gallery element as used
   (where) or not used (why).
4. **Keep working what works**: every route, the filters of 0183/0186, sign-in,
   customisation, phone layouts. Update tests whose selectors change rather than
   deleting them; one mock test
   (`ui_customise_edit_previews_before_saving_and_reverts_to_the_last_saved`) fails
   before this change: leave it, report its state.
5. **Evidence**: screenshots of every main screen in Glass light and dark, at desktop
   and phone widths, under `apps/ui/docs/glass-*.png`. Look at each one yourself and fix
   what a designer would reject (clipped text, low contrast, crowded bars, material
   with nothing behind it, misaligned icons). Regenerating the existing screenshots is
   expected for this item, since the default look changes.

## Acceptance

Mock suite and real-server suite pass (apart from the one known failure), `tsc -p
apps/ui` clean, the web build with the nsh 0.8.0 CLI
(`/var/tmp/nsh-0.8.0/src/target/release/nsh package App.tsx --target web` in `apps/ui`)
succeeds and the built page loads with no console error.
