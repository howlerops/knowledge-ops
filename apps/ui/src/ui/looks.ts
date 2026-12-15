// The look of the app. "Iron Rain" (spec 0210) is the default: the warm near-black (or warm paper) colours and the
// one gold accent of the owner's Iron Rain page, on the glass structure of spec 0191 (translucent blurred chrome,
// floating bars) with a faint gold glow for a wash. "Glass" (spec 0191: system blue over a coloured wash) and
// "Classic" (the flat theme of spec 0031) stay selectable. The theme tokens of each are plain values; the look
// only picks which set goes under a person's customisation (`buildTheme` in state/custom.ts), so customised
// tokens still apply to any of them. `theme.json` holds the Glass tokens; Iron Rain (`ironRain.ts`) and Classic
// (below) are overrides of them.
//
// The choice is per device (nsh `Storage`): the server's settings schema has no key for it. A device that never
// chose has no stored value and gets the default; a stored "glass" or "classic" is kept.
//
// Blur. nsh 0.8.0 expresses it as the `backdropFilter` style of a View (`blur(28px) saturate(1.8)`),
// drawn by the web and Windows runtimes as a real backdrop filter, by iOS, macOS and Android as a
// system blur material (`ios={{ backdropMaterial }}` picks the thickness), and by Linux, GPUI and the
// terminal not at all. `glassEffect: "regular"` asks iOS 26 and macOS 26 for Apple's own Liquid Glass.
// Where the blur is not drawn (or the person asked for less transparency) the material uses the
// opaque `glass-solid` tint instead, so text never sits on unblurred content showing through.

import { platform, reduceMotion, signal, Storage, computed } from "nsh";
import { IRON_RAIN } from "./ironRain";

export type Look = "iron-rain" | "glass" | "classic";

/** The looks in the order Customise offers them, with their names. */
export const LOOKS: { id: Look; label: string }[] = [
  { id: "iron-rain", label: "Iron Rain" },
  { id: "glass", label: "Glass" },
  { id: "classic", label: "Classic" },
];

export const DEFAULT_LOOK: Look = "iron-rain";

export const look = signal<Look>(DEFAULT_LOOK);
/** The person's own choice on this device: opaque material instead of translucent. */
export const lessTransparency = signal(false);

/** Whether this target draws a backdrop blur at all. */
export const blurDrawn: boolean = platform.os !== "linux" && platform.idiom !== "terminal";

/** `prefers-reduced-transparency`, read where the runtime exposes a media query (nsh 0.8.0 has no accessor of its own). */
function systemLessTransparency(): boolean {
  try {
    const g = globalThis as unknown as { matchMedia?: (q: string) => { matches: boolean } };
    return typeof g.matchMedia === "function" && g.matchMedia("(prefers-reduced-transparency: reduce)").matches;
  } catch (_) {
    return false;
  }
}
const systemSaysLess = systemLessTransparency();

/** True when the glass material must be opaque and unblurred. */
export const solidMaterial = computed(() => look() === "classic" || lessTransparency() || systemSaysLess || !blurDrawn);

/** Whether the wash and the highlight are drawn at all (not in Classic). */
export const washShown = computed(() => look() !== "classic");

/** Whether the accent is the gold of Iron Rain (badges that are amber in Glass are gold here). */
export const goldAccent = computed(() => look() === "iron-rain");

/** Motion that may run: not when the person or the system asked for less. */
export const motionReduced = (): boolean => reduceMotion();

const KEY_LOOK = "ko.look";
const KEY_LESS = "ko.less_transparency";

export function setLook(next: Look): void {
  look.set(next);
  void Storage.setItem(KEY_LOOK, next).catch(() => undefined);
}
export function setLessTransparency(on: boolean): void {
  lessTransparency.set(on);
  void (on ? Storage.setItem(KEY_LESS, "1") : Storage.removeItem(KEY_LESS)).catch(() => undefined);
}

try {
  void Storage.getItem(KEY_LOOK).then(
    (v) => {
      if (v === "classic" || v === "glass" || v === "iron-rain") look.set(v);
    },
    () => undefined,
  );
  void Storage.getItem(KEY_LESS).then(
    (v) => lessTransparency.set(v === "1"),
    () => undefined,
  );
} catch (_) {
  // no storage: the defaults stay
}

/** The flat theme of spec 0031, as overrides of the glass tokens. Glass-only tokens become flat. */
export const CLASSIC = {
  theme: {
    "font-sans": "system-ui, -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, 'Helvetica Neue', sans-serif",
    radius: "8px",
    "radius-control": "8px",
    "radius-card": "12px",
    "radius-bubble": "16px",
    "radius-composer": "18px",
    "radius-pill": "8px",
  },
  light: {
    bg: "#FAFAFB", surface: "#FFFFFF", "surface-2": "#F2F3F5", border: "#E3E5E9", control: "#7E848E", text: "#16181D", "text-2": "#5F6672",
    accent: "#3B4CCA", "accent-fill": "#3B4CCA", "accent-soft": "#ECEEFB", "on-accent": "#FFFFFF", warn: "#9A5B00", "warn-soft": "#FFF4DE",
    danger: "#B3261E", "danger-soft": "#FDECEA", ok: "#1E7A4C", background: "#FAFAFB", foreground: "#16181D",
    glass: "#FFFFFF", "glass-strong": "#FFFFFF", "glass-solid": "#FFFFFF", "glass-border": "#E3E5E9", "glass-hi": "#FFFFFF00",
    "wash-1": "#00000000", "wash-2": "#00000000", "wash-3": "#00000000",
  },
  dark: {
    bg: "#101114", surface: "#17191D", "surface-2": "#1F2227", border: "#2C3037", control: "#6C7380", text: "#E8EAEE", "text-2": "#9AA1AD",
    accent: "#8E9BFF", "accent-fill": "#8E9BFF", "accent-soft": "#1E2240", "on-accent": "#0E1020", warn: "#E3AE55", "warn-soft": "#2B2314",
    danger: "#F2857D", "danger-soft": "#2E1917", ok: "#6CC495", background: "#101114", foreground: "#E8EAEE",
    glass: "#17191D", "glass-strong": "#17191D", "glass-solid": "#17191D", "glass-border": "#2C3037", "glass-hi": "#FFFFFF00",
    "wash-1": "#00000000", "wash-2": "#00000000", "wash-3": "#00000000",
  },
} as const;

/** The tokens a look puts over the shipped (Glass) ones of `theme.json`, per group. */
export function lookTokens(l: Look): { theme: Record<string, string>; light: Record<string, string>; dark: Record<string, string> } {
  if (l === "classic") return CLASSIC;
  if (l === "iron-rain") return IRON_RAIN;
  return { theme: {}, light: {}, dark: {} };
}
