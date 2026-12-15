// The Iron Rain look (spec 0210): the colours of the owner's Iron Rain page as the app's default look.
// Plain data with no imports, so the contrast test (`tests/contrast.test.mjs`) reads the very values the app
// uses, under Node without a browser. `looks.ts` layers these over the shipped Glass tokens of `theme.json`
// (the glass structure of specs 0191 and 0197 stays: floating bars, blur, translucent material); a person's
// own colours still go on top (`buildTheme` in `state/custom.ts`).
//
// The page's palette, light and dark, and where this look departs from it:
//   - Muted text is the page's medium muted in dark (`#9A9088`: its plain muted `#6E6860` is 3.6:1 on the
//     background) and, in light, a step darker than its `#706860` (`#6B635B`), which is 4.3:1 on the hover
//     colour that fills chips and secondary panels here.
//   - Gold. One `accent` cannot be both the button's fill under `#130E00` text and text on the warm paper of
//     the light mode (no gold is 4.5:1 against both). So `accent-fill` is the filled gold (primary button,
//     send, switches) with `on-accent` `#130E00` on it: the page's gold `#C49B21` in dark, and in light a deeper
//     `#9C7A14` (4.8:1 under that text), so the button's own edge is also 3:1 on the paper and the cards, and `accent` is the gold of text, links,
//     icons, the active tab, focus rings and progress: the page's gold in dark (7.6:1 on the background, so any
//     size and weight), and in light a deeper dark gold than `#9A7A18` (3.9:1), `#70570F`, so it passes, also on a selected row's 15% gold.
//   - The tints of the accent are flat colours (the page's 12% and 10% gold over the card), not translucent,
//     because chips sit on cards, menus and glass alike.
//   - `control` is the edge of what can be pressed or typed in (secondary buttons, fields, the Share button,
//     filters): at least 3:1 on the background, the cards, the secondary fill and the gold tint, in both modes
//     (WCAG 1.4.11). `border` stays the faint line between parts of a page, which is decoration.
//   - Warnings are a warm orange-red and errors a crimson, both well apart from the gold in hue.
//   - Cards (`surface`) are the card colour, opaque: the same token fills menus and popovers, where a
//     translucent fill would show text under text. The translucent material is the glass of bars, the sidebar,
//     the tab bar and sheets (`glass`, `glass-strong`), in the card colour.
//   - The wash is the base colour with a faint gold glow (the page's glow tint) at one corner and a fainter one
//     at the foot; the blue and violet pools of Glass are gone.
//   - Charts: gold first, then blue, a rust (light) or vermillion (dark), a bluish green, a magenta and a warm
//     grey (charcoal in light), chosen with the Okabe-Ito hues as a start and spread in lightness so that no two
//     collapse with protanopia, deuteranopia or tritanopia; each mark is at least 3:1 on the card.
// Type stays the system font stack: the page's DM Sans, Instrument Serif and Fira Code are not bundled (see
// `apps/ui/README.md`, spec 0210).

/** The `theme` group: radii of the page (18 cards, 12 controls, 8 small), capsules kept for the glass controls. */
export const IRON_RAIN_THEME = {
  radius: "8px",
  "radius-control": "12px",
  "radius-card": "18px",
  "radius-bubble": "18px",
  "radius-composer": "18px",
} as const;

export const IRON_RAIN_LIGHT = {
  bg: "#FAFAF7",
  background: "#FAFAF7",
  surface: "#F1EDE6",
  "surface-2": "#E8E4DC",
  border: "#DDD9D0",
  control: "#7D766C",
  text: "#0E0D0B",
  foreground: "#0E0D0B",
  "text-2": "#6B635B",
  accent: "#70570F",
  "accent-fill": "#9C7A14",
  "accent-soft": "#ECE5D2",
  "on-accent": "#130E00",
  warn: "#A63A10",
  "warn-soft": "#F9D9C8",
  danger: "#B0173F",
  "danger-soft": "#FAE1E7",
  ok: "#2E6B3A",
  glass: "#F1EDE6B8",
  "glass-strong": "#F1EDE6EB",
  "glass-solid": "#F1EDE6",
  "glass-border": "#DDD9D0",
  "glass-hi": "#FFFFFFCC",
  "wash-1": "#C49B210D",
  "wash-2": "#00000000",
  "wash-3": "#C49B2108",
  "chart-1": "#9A7A18",
  "chart-2": "#1F5FB8",
  "chart-3": "#6E300C",
  "chart-4": "#2A9572",
  "chart-5": "#A02C7C",
  "chart-6": "#34302C",
} as const;

export const IRON_RAIN_DARK = {
  bg: "#09090A",
  background: "#09090A",
  surface: "#111013",
  "surface-2": "#181620",
  border: "#1E1C22",
  control: "#757068",
  text: "#F0ECE2",
  foreground: "#F0ECE2",
  "text-2": "#9A9088",
  accent: "#C49B21",
  "accent-fill": "#C49B21",
  "accent-soft": "#272115",
  "on-accent": "#130E00",
  warn: "#F2804A",
  "warn-soft": "#34190E",
  danger: "#FF6F86",
  "danger-soft": "#3A1520",
  ok: "#6CC495",
  glass: "#111013B8",
  "glass-strong": "#111013E6",
  "glass-solid": "#111013",
  "glass-border": "#1E1C22",
  "glass-hi": "#F0ECE224",
  "wash-1": "#C49B2112",
  "wash-2": "#00000000",
  "wash-3": "#C49B210A",
  "chart-1": "#C49B21",
  "chart-2": "#4A93F0",
  "chart-3": "#D0583A",
  "chart-4": "#86E0C2",
  "chart-5": "#C850A8",
  "chart-6": "#A29884",
} as const;

export const IRON_RAIN = { theme: IRON_RAIN_THEME, light: IRON_RAIN_LIGHT, dark: IRON_RAIN_DARK } as const;
