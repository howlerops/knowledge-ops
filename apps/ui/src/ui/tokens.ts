// Numbers the design fixes once. Colours, radii, type sizes and control heights live in
// theme.json as tokens (spec 0101: a person's customisation changes them while the app runs, with
// `setTheme`), and classes name the tokens: `bg-surface`, `rounded-(--radius-card)`,
// `text-(length:--fs-ui) leading-(--lh-ui)`, `h-(--control-h)`. A Tailwind-scale class such as
// `rounded-card` is fixed when the app is built and would not follow (spike 0096), so none is used for
// what can be customised. Shadows and tracking stay in nsh.json. Screens never write a literal colour or size.

/** Widths and breakpoints, in points. */
export const LAYOUT = {
  column: 760, // reading column and composer
  sidebar: 264,
  rail: 56,
  evidence: 400,
  /** Below this window width the sidebar is an overlay opened from a top bar. */
  overlayBelow: 900,
  /** Below this window width the evidence panel is a full-height sheet. */
  sheetBelow: 1100,
  /** Below this window width conflict statements stack. */
  stackBelow: 700,
  /** Height of the phone's floating tab bar and its gap to the screen's edge. */
  tabBar: 64,
  tabBarGap: 12,
  /** Height of the phone's navigation bar (the large title sits under it). */
  navBar: 48,
  /** Height of the desktop header with the breadcrumb. */
  header: 52,
} as const;

/** Durations in milliseconds. */
export const MOTION = {
  row: 120, // fade and rise of a new row
  panel: 180, // slide of a panel
  pulse: 1200, // the active step's soft pulse
} as const;

/** Colour names a drawn icon can take (they are theme tokens). */
export type Tone = "text" | "text-2" | "accent" | "on-accent" | "warn" | "danger" | "ok";

/** The shipped type scale, in points: size and line height (`fs-*` and `lh-*` in theme.json). */
export const TYPE = {
  meta: [13, 18],
  ui: [15, 21],
  compose: [16, 24],
  prose: [16, 26],
  h2: [20, 26],
  h1: [28, 34],
  title: [22, 28],
  large: [34, 41],
} as const;

/** The shipped control heights, in points (`control-h`, `control-h-sm`). */
export const CONTROL = { regular: 36, small: 32 } as const;
