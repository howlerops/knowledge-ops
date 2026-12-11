// Customisation as data, applied (spec 0101, ADR 0015 layer 1).
//
// `GET /v1/custom/effective` says what applies to the signed-in person: settings, keys and theme
// merged by key, one layout taken whole, and the items it had to leave out (`skipped`). This
// module fetches it after sign-in and after any change, keeps the last good copy, and turns it into
// what the app uses:
//   - theme tokens: `setTheme` with the shipped `theme.json` under them (both modes, the lengths and
//     font stacks of the `theme` group). Every style that may follow is a token class (spike 0096);
//   - settings: the colour scheme, density and text size and scale (more tokens), the sidebar, reduced
//     motion, Enter to send, the start screen;
//   - keys: see `commands.ts`;
//   - layout: see `ui/ShellLayout.tsx`, which reads `layout()`.
// If the request fails, or an item is skipped, nothing here throws: the last good values stay and
// the reason is shown in Customise. A value nsh refuses (`setTheme` throws a TypeError) keeps the
// theme that is shown.

import { computed, effect, setColorScheme, setTheme, signal, untracked } from "nsh";
import type { Theme } from "nsh";
import base from "../../theme.json";
import { look, lookTokens } from "../ui/looks";
import { api, describeError } from "../api";
import type { CustomFrom, CustomKind, Effective, KeysDoc, LayoutDoc, LayoutNode, SettingsDoc, SkippedItem, ThemeDoc } from "../api";
import { CONTROL, TYPE } from "../ui/tokens";
import { collapsed } from "./shell";

// ---------------------------------------------------------------------------------------
// What the server said

/** The last good `effective`, or null before the first answer (or when there never was one). */
export const effective = signal<Effective | null>(null);
/** Why the last attempt to read `effective` failed, or null. The values above stay. */
export const effectiveError = signal<string | null>(null);
export const effectiveLoading = signal(false);
/** Why nsh refused the theme (it keeps the one shown), or null. */
export const themeError = signal<string | null>(null);

export const SOURCES = ["org_mandatory", "personal", "team", "org", "default"] as const;

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

function from(v: unknown): CustomFrom {
  if (isObject(v) && typeof v.source === "string" && (SOURCES as readonly string[]).includes(v.source)) return v as unknown as CustomFrom;
  return { source: "default" };
}
function fromMap(v: unknown): Record<string, CustomFrom> {
  const out: Record<string, CustomFrom> = {};
  if (isObject(v)) for (const [k, f] of Object.entries(v)) out[k] = from(f);
  return out;
}

/** Reads the response defensively: a part that is missing or the wrong shape is empty, never an error. */
export function readEffective(raw: unknown): Effective {
  const r = isObject(raw) ? raw : {};
  const part = (k: string) => (isObject(r[k]) ? (r[k] as Record<string, unknown>) : {});
  const doc = (k: string) => (isObject(part(k).value) ? (part(k).value as Record<string, unknown>) : {});
  const layoutValue = part("layout").value;
  return {
    settings: { rule: String(part("settings").rule ?? ""), value: doc("settings") as SettingsDoc, from: fromMap(part("settings").from) },
    keys: { rule: String(part("keys").rule ?? ""), value: doc("keys") as KeysDoc, from: fromMap(part("keys").from) },
    theme: { rule: String(part("theme").rule ?? ""), value: doc("theme") as ThemeDoc, from: fromMap(part("theme").from) },
    layout: {
      rule: String(part("layout").rule ?? ""),
      value: isObject(layoutValue) ? (layoutValue as unknown as LayoutDoc) : null,
      from: from(part("layout").from),
    },
    order: Array.isArray(r.order) ? r.order.filter((s): s is string => typeof s === "string") : [...SOURCES],
    skipped: Array.isArray(r.skipped) ? (r.skipped.filter((s) => isObject(s)) as unknown as SkippedItem[]) : [],
  };
}

/** Reads `effective` again. A failure keeps the last good values and records why. */
export async function loadEffective(): Promise<void> {
  effectiveLoading.set(true);
  try {
    effective.set(readEffective(await api.customEffective()));
    effectiveError.set(null);
  } catch (e) {
    effectiveError.set(describeError(e));
  } finally {
    effectiveLoading.set(false);
  }
}

export function resetCustom(): void {
  effective.set(null);
  effectiveError.set(null);
  effectiveLoading.set(false);
  themeError.set(null);
  preview.set(null);
  keyIssues.set([]);
}

// ---------------------------------------------------------------------------------------
// Preview (Customise): a draft shown before it is saved

/** A draft the Customise screen is showing live. It overlays one kind of `effective`. */
export const preview = signal<{ kind: CustomKind; content: Record<string, unknown> } | null>(null);

const previewOf = (kind: CustomKind): Record<string, unknown> | null => {
  const p = preview();
  return p && p.kind === kind ? p.content : null;
};

// ---------------------------------------------------------------------------------------
// Settings

export const DEFAULTS = {
  theme_mode: "system",
  density: "comfortable",
  text_size: "medium",
  ui_scale_percent: 100,
  sidebar_collapsed: false,
  reduce_motion: false,
  send_on_enter: true,
  start_screen: "ask",
} as const;
export type Prefs = { [K in keyof typeof DEFAULTS]: (typeof DEFAULTS)[K] extends boolean ? boolean : (typeof DEFAULTS)[K] extends number ? number : string };

const ENUMS: Record<string, readonly string[]> = {
  theme_mode: ["system", "light", "dark"],
  density: ["compact", "comfortable"],
  text_size: ["small", "medium", "large"],
  start_screen: ["ask", "interview", "vault", "questions", "conflicts", "ontology", "ledger", "memory"],
};

/** A value that does not fit its setting is ignored (the built-in value stays), never applied. */
function cleanSettings(doc: Record<string, unknown>): Partial<Prefs> {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(doc)) {
    const d = (DEFAULTS as Record<string, unknown>)[k];
    if (d === undefined) continue;
    if (typeof d === "boolean" && typeof v === "boolean") out[k] = v;
    else if (typeof d === "number" && typeof v === "number" && Number.isFinite(v)) out[k] = Math.min(150, Math.max(80, Math.round(v)));
    else if (typeof d === "string" && typeof v === "string" && ENUMS[k]?.includes(v)) out[k] = v;
  }
  return out as Partial<Prefs>;
}

/** The settings in force: built-in, then `effective`, then a draft being previewed. */
export const prefs = computed<Prefs>(() => ({
  ...(DEFAULTS as unknown as Prefs),
  ...cleanSettings((effective()?.settings.value ?? {}) as Record<string, unknown>),
  ...cleanSettings(previewOf("settings") ?? {}),
}));

// ---------------------------------------------------------------------------------------
// Keys and layout, as the commands and the shell read them

/** The shipped binding: "/" jumps to the composer. It holds until `effective` says otherwise. */
export const BUILT_IN_KEYS: KeysDoc = { "composer.focus": "/" };

export const keys = computed<KeysDoc>(() => {
  const out: KeysDoc = { ...BUILT_IN_KEYS };
  for (const src of [(effective()?.keys.value ?? {}) as Record<string, unknown>, previewOf("keys") ?? {}]) {
    for (const [id, chord] of Object.entries(src)) if (chord === null || typeof chord === "string") out[id] = chord;
  }
  return out;
});

/** Chords the keyboard could not take (reserved by the platform, or twice), for Customise to say. */
export const keyIssues = signal<string[]>([]);

const SCREEN_IDS = ["ask", "interview", "vault", "questions", "conflicts", "ontology", "ledger", "memory", "settings"];
const PANEL_IDS = ["topbar", "sidebar", "main", "thread", "composer", "evidence"];

/** A layout the shell can draw: known ids once each, screens as leaves, bounded depth. Else null (today's shell). */
export function sanitiseLayout(doc: unknown): LayoutDoc | null {
  if (!isObject(doc) || !isObject(doc.root)) return null;
  const seen = new Set<string>();
  let count = 0;
  const walk = (n: unknown, depth: number): LayoutNode | null => {
    if (!isObject(n) || depth > 6 || ++count > 64) return null;
    const id = n.id;
    if (typeof id !== "string" || seen.has(id) || !(SCREEN_IDS.includes(id) || PANEL_IDS.includes(id))) return null;
    seen.add(id);
    const node: LayoutNode = { id };
    if (typeof n.size === "number" && n.size >= 0 && n.size <= 2000) node.size = n.size;
    if (typeof n.grow === "number" && n.grow >= 0 && n.grow <= 12) node.grow = n.grow;
    if (n.direction === "row" || n.direction === "column") node.direction = n.direction;
    if (Array.isArray(n.children) && !SCREEN_IDS.includes(id)) {
      const kids: LayoutNode[] = [];
      for (const c of n.children) {
        const k = walk(c, depth + 1);
        if (k === null) return null;
        kids.push(k);
      }
      node.children = kids;
    }
    return node;
  };
  const root = walk(doc.root, 1);
  return root ? { root } : null;
}

/** The layout in force, or null for today's shell. */
export const layout = computed<LayoutDoc | null>(() => {
  const draft = previewOf("layout");
  return sanitiseLayout(draft ?? effective()?.layout.value ?? null);
});

/** The layout places the evidence panel itself, so Ask does not draw its own. */
export const evidencePlaced = computed(() => {
  const walk = (n: LayoutNode): boolean => (n.id === "evidence" && (n.children?.length ?? 0) === 0) || (n.children ?? []).some(walk);
  const l = layout();
  return l !== null && walk(l.root);
});

// ---------------------------------------------------------------------------------------
// Theme: shipped theme.json under the customised tokens

const cssVars = base.cssVars as { theme: Record<string, string | number>; light: Record<string, string | number>; dark: Record<string, string | number> };

/** nsh reads `#rrggbb` and `#rrggbbaa`: the short forms the server allows are widened here. */
function colour(v: string): string {
  const m = /^#([0-9a-fA-F]{3,4})$/.exec(v);
  return m ? `#${m[1].split("").map((c) => c + c).join("")}` : v;
}
/** `rem` and `em` lengths as points (16 to a rem); nsh tokens are points. */
function length(v: string): string {
  const m = /^(\d+(?:\.\d+)?)(r?em)$/.exec(v);
  return m ? `${Math.round(parseFloat(m[1]) * 16 * 100) / 100}px` : v;
}

function strings(v: unknown): Record<string, string> {
  const out: Record<string, string> = {};
  if (isObject(v)) for (const [k, x] of Object.entries(v)) if (typeof x === "string") out[k] = x;
  return out;
}

/** The theme document in force: `effective`, then the draft being previewed, per group and token. */
export const themeDoc = computed<ThemeDoc>(() => {
  const e = (effective()?.theme.value ?? {}) as Record<string, unknown>;
  const d = previewOf("theme") ?? {};
  return {
    theme: { ...strings(e.theme), ...strings(d.theme) },
    light: { ...strings(e.light), ...strings(d.light) },
    dark: { ...strings(e.dark), ...strings(d.dark) },
  };
});

/** Size tokens from text size, scale and density: `fs-*` and `lh-*` (points), `control-h*`. */
export function sizeTokens(p: Pick<Prefs, "text_size" | "ui_scale_percent" | "density">): Record<string, string> {
  const text = p.text_size === "small" ? 0.9 : p.text_size === "large" ? 1.15 : 1;
  const k = (text * p.ui_scale_percent) / 100;
  const pt = (n: number) => `${Math.round(n * k * 2) / 2}px`;
  const out: Record<string, string> = {};
  for (const [name, [size, line]] of Object.entries(TYPE)) {
    out[`fs-${name}`] = pt(size);
    out[`lh-${name}`] = pt(line);
  }
  const box = p.density === "compact" ? { regular: 30, small: 26 } : CONTROL;
  const s = p.ui_scale_percent / 100;
  out["control-h"] = `${Math.round(box.regular * s)}px`;
  out["control-h-sm"] = `${Math.round(box.small * s)}px`;
  return out;
}

/** The whole theme nsh is given: shipped tokens, then derived sizes, then the person's. */
export function buildTheme(doc: ThemeDoc, p: Pick<Prefs, "text_size" | "ui_scale_percent" | "density">): Theme {
  const group = (shipped: Record<string, string | number>, mine: Record<string, string> | undefined, fix: (v: string) => string) => {
    const out: Record<string, string | number> = { ...shipped };
    for (const [k, v] of Object.entries(mine ?? {})) out[k] = fix(v);
    return out;
  };
  const over = lookTokens(look());
  const under = (g: "theme" | "light" | "dark") => ({ ...cssVars[g], ...over[g] });
  // The filled accent (`accent-fill`: the primary button, send, switches) is not a token the server knows, so a
  // person's own accent colours it too; without one, the look's fill stays (gold under Iron Rain's dark-gold text).
  const fill = (mine: Record<string, string> | undefined) => (mine?.accent && !mine["accent-fill"] ? { ...mine, "accent-fill": mine.accent } : mine);
  return {
    cssVars: {
      theme: { ...group(under("theme"), doc.theme, length), ...sizeTokens(p) },
      light: group(under("light"), fill(doc.light), colour),
      dark: group(under("dark"), fill(doc.dark), colour),
    },
  };
}

let shown: Theme | null = null;

/** Gives nsh the theme. A TypeError (a value it cannot read) keeps what is shown and is recorded. */
export function applyTheme(t: Theme): boolean {
  try {
    setTheme(t);
    shown = t;
    themeError.set(null);
    return true;
  } catch (e) {
    themeError.set(e instanceof Error ? e.message : String(e));
    if (shown) {
      try {
        setTheme(shown);
      } catch (_) {
        // the theme nsh already shows stays
      }
    }
    return false;
  }
}

// ---------------------------------------------------------------------------------------
// Installing the effects (once, when the shell mounts)

/**
 * The theme in force: the look's tokens, the derived sizes and the person's own (none before sign-in). Call once,
 * from the app's root, so the sign-in screen is drawn in the look too and not in the build's `theme.json`.
 */
let themeInstalled = false;
export function installTheme(): void {
  if (themeInstalled) return;
  themeInstalled = true;
  effect(() => {
    const t = buildTheme(themeDoc(), prefs());
    untracked(() => applyTheme(t));
  });
}

/** The effects that turn the values above into the running app. Call once from the shell. */
export function installCustomisation(): void {
  effect(() => {
    const mode = prefs().theme_mode;
    untracked(() => setColorScheme(mode as "system" | "light" | "dark"));
  });
  effect(() => {
    const c = prefs().sidebar_collapsed;
    untracked(() => collapsed.set(c));
  });
}

/** What each part of `effective` came from, for one key (settings, keys) or token (`group.token`). */
export function sourceOf(kind: "settings" | "keys" | "theme", key: string): CustomFrom {
  return effective()?.[kind].from[key] ?? { source: "default" };
}
