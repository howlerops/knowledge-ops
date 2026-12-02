// Numbers the design fixes once. Colours live in theme.json (light and dark values);
// type sizes, radii, shadows and tracking live in nsh.json under "tailwind" and are used
// as classes (`text-prose`, `rounded-card`, `shadow-float`). Screens use these names and
// never write a literal colour or size.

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
} as const;

/** Durations in milliseconds. */
export const MOTION = {
  row: 120, // fade and rise of a new row
  panel: 180, // slide of a panel
  pulse: 1200, // the active step's soft pulse
} as const;

/** Colour names a drawn icon can take (they are theme tokens). */
export type Tone = "text" | "text-2" | "accent" | "on-accent" | "warn" | "danger" | "ok";
