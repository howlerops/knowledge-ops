# 0210 (code): the Iron Rain colours as the app's default theme

- **Wave:** 113
- **Crates:** none (`apps/ui`)
- **Depends on:** 0209

## Files you own

`apps/ui/**`.

## Why

The owner: "color wise, can we reuse a theme more like https://howlerops.github.io/iron-rain/".
That page is the owner's own product. Its palette (from its stylesheet, 2026-12-11):

| Role | Dark (its default) | Light |
|---|---|---|
| Background | `#09090a` | `#fafaf7` |
| Text | `#f0ece2` | `#0e0d0b` |
| Muted text | `#6e6860`, medium `#9a9088` | `#706860`, medium `#908880` |
| Card | `#111013`, hover `#181620` | `#f1ede6`, hover `#e8e4dc` |
| Border | `#1e1c22`, subtle `#141318` | `#ddd9d0`, subtle `#e8e4dc` |
| Accent (gold) | `#c49b21`, bright `#d4b820`, dark `#9a7a18`, light `#d4c066`, soft `#e8d48b` | same |
| Accent gradient | `linear-gradient(135deg, #d4c066, #c49b21, #9a7a18)` | same |
| Accent tints | fill `rgba(196,155,33,.12)`, border `.28`, glow `.07` | fill `.10`, glow `.05` |
| Text on gold | `#130e00` | same |

Character: near-black warm surfaces with warm off-white text, one gold accent used
sparingly (primary button, active tab, links, focus ring, badges), thin warm borders,
18 / 12 / 8 px radii, a faint gold glow rather than coloured washes. Type on that page:
DM Sans for text, Instrument Serif for display headings, Fira Code for mono.

## What to build

1. A new look, "Iron Rain", in `tokens.ts` / `looks.ts`, built from the table above for
   dark and light, and made the default look for a person who has not chosen one
   (existing choices are kept; the current glass look and Classic stay selectable in
   Settings). Follow the system light/dark setting as today.
2. Keep the glass structure of spec 0197 (floating tab bar, translucent cards, blur)
   but in these colours: the background wash becomes the near-black (or warm paper)
   base with at most a faint gold glow; cards are the card colour at a translucency
   that keeps text contrast; the primary button is gold with `#130e00` text; the active
   tab, links, toggles, progress bars, focus rings and the conflict badge use gold;
   the blue accent is gone from this look. Warning and error colours must stay
   distinguishable from the gold accent (the "People disagree" callout and the conflict
   scales icon are amber today: give warnings a distinct hue, for example a warm
   orange-red, and check them side by side with gold).
3. Contrast: body text and muted text meet WCAG AA (4.5:1) on background and card in
   both modes; gold on the dark background is used for text only at sizes and weights
   where it passes, and gold text on the light background uses the dark gold
   (`#9a7a18`) or darker so it passes. Add a test that computes the ratios from the
   tokens.
4. Charts (spec 0207) get a series palette that fits: gold first, then hues that are
   told apart in both modes and by people with colour-vision deficiency.
5. Type: headings in the display serif only if nsh can load it bundled with the build
   (no font CDN at run time; the 0203 text measuring must hold: run the overflow check).
   If bundling is not possible, keep the current fonts and say so.
6. `host.js` edge colours and `theme-color` follow the new look (they read the app's
   drawing already: verify on the phone screenshots). Update every screenshot in
   `apps/ui/docs/` and add `iron-rain-*.png` for Ask, Vault, Conflicts, a document, the
   sign-in screen and Settings, phone and desktop, dark and light.

## Acceptance

`npx tsc -p .` clean, web build ok, both test suites pass including the contrast test and
the overflow check under the new look, `scripts/adlc lane 0210 --owned-only`.
