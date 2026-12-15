// The tree a mod returns (spec 0120): schema, token classes, limits, and the check that turns whatever
// a mod returned into a tree the renderer may draw, or into the one-line reason it may not.
//
// A mod never draws. It returns data: `type` from a closed list, `class` (theme token classes only),
// `text`, `children`, and `on` (handler ids, never code). The host draws it with its own components.
// Pure TypeScript with no `nsh` import.

export const ELEMENT_TYPES = ["column", "row", "text", "heading", "button", "input", "list", "divider", "badge", "callout"] as const;
export type ElementType = (typeof ELEMENT_TYPES)[number];

export const LIMITS = {
  /** Deepest nesting, the root being depth 1. */
  depth: 8,
  /** Most nodes in one tree. */
  nodes: 200,
  /** Longest `text`, `label` or `value`. */
  text: 2000,
  /** Most classes on one node. */
  classes: 8,
  /** Most `on` handlers on one node. */
  handlers: 3,
} as const;

/** Which events each element takes (a handler id for any other event is refused). */
export const EVENTS: Record<ElementType, readonly string[]> = {
  column: [],
  row: [],
  text: [],
  heading: [],
  button: ["press"],
  input: ["change", "submit"],
  list: [],
  divider: [],
  badge: [],
  callout: [],
};

const CONTAINERS: readonly ElementType[] = ["column", "row", "list", "callout"];
const HAS_TEXT: readonly ElementType[] = ["text", "heading", "button", "badge", "callout"];

export const NODE_FIELDS = ["type", "class", "text", "label", "value", "on", "children"] as const;

/**
 * The classes a mod may use, each mapped to the class string the app draws with. Every key is a token
 * of the shipped theme (`theme.json`: a colour, a type size or a radius; a test checks this against the
 * file). The values are literal strings in this source on purpose: the mod's string is never handed to
 * nsh, so a class that is not in this table can never reach the style system.
 */
export const TOKEN_CLASSES: Readonly<Record<string, string>> = Object.freeze({
  "bg-bg": "bg-bg", "bg-surface": "bg-surface", "bg-surface-2": "bg-surface-2", "bg-border": "bg-border",
  "bg-text": "bg-text", "bg-text-2": "bg-text-2", "bg-accent": "bg-accent", "bg-accent-soft": "bg-accent-soft",
  "bg-on-accent": "bg-on-accent", "bg-warn": "bg-warn", "bg-warn-soft": "bg-warn-soft", "bg-danger": "bg-danger",
  "bg-danger-soft": "bg-danger-soft", "bg-ok": "bg-ok", "bg-accent-fill": "bg-accent-fill", "bg-control": "bg-control",
  "text-bg": "text-bg", "text-surface": "text-surface", "text-surface-2": "text-surface-2", "text-border": "text-border",
  "text-text": "text-text", "text-text-2": "text-text-2", "text-accent": "text-accent", "text-accent-soft": "text-accent-soft",
  "text-on-accent": "text-on-accent", "text-warn": "text-warn", "text-warn-soft": "text-warn-soft", "text-danger": "text-danger",
  "text-danger-soft": "text-danger-soft", "text-ok": "text-ok", "text-accent-fill": "text-accent-fill", "text-control": "text-control",
  "border-bg": "border-bg", "border-surface": "border-surface", "border-surface-2": "border-surface-2", "border-border": "border-border",
  "border-text": "border-text", "border-text-2": "border-text-2", "border-accent": "border-accent", "border-accent-soft": "border-accent-soft",
  "border-on-accent": "border-on-accent", "border-warn": "border-warn", "border-warn-soft": "border-warn-soft", "border-danger": "border-danger",
  "border-danger-soft": "border-danger-soft", "border-ok": "border-ok", "border-accent-fill": "border-accent-fill", "border-control": "border-control",
  // The glass, wash and chart colours the theme gained later (spec 0215: the list had fallen behind theme.json).
  "bg-glass": "bg-glass", "bg-glass-strong": "bg-glass-strong", "bg-glass-solid": "bg-glass-solid", "bg-glass-border": "bg-glass-border",
  "bg-glass-hi": "bg-glass-hi", "bg-wash-1": "bg-wash-1", "bg-wash-2": "bg-wash-2", "bg-wash-3": "bg-wash-3",
  "bg-chart-1": "bg-chart-1", "bg-chart-2": "bg-chart-2", "bg-chart-3": "bg-chart-3", "bg-chart-4": "bg-chart-4",
  "bg-chart-5": "bg-chart-5", "bg-chart-6": "bg-chart-6",
  "text-glass": "text-glass", "text-glass-strong": "text-glass-strong", "text-glass-solid": "text-glass-solid", "text-glass-border": "text-glass-border",
  "text-glass-hi": "text-glass-hi", "text-wash-1": "text-wash-1", "text-wash-2": "text-wash-2", "text-wash-3": "text-wash-3",
  "text-chart-1": "text-chart-1", "text-chart-2": "text-chart-2", "text-chart-3": "text-chart-3", "text-chart-4": "text-chart-4",
  "text-chart-5": "text-chart-5", "text-chart-6": "text-chart-6",
  "border-glass": "border-glass", "border-glass-strong": "border-glass-strong", "border-glass-solid": "border-glass-solid", "border-glass-border": "border-glass-border",
  "border-glass-hi": "border-glass-hi", "border-wash-1": "border-wash-1", "border-wash-2": "border-wash-2", "border-wash-3": "border-wash-3",
  "border-chart-1": "border-chart-1", "border-chart-2": "border-chart-2", "border-chart-3": "border-chart-3", "border-chart-4": "border-chart-4",
  "border-chart-5": "border-chart-5", "border-chart-6": "border-chart-6",
  // Type sizes: the app's own size tokens (nsh fixes scale classes at build, so these are the token forms).
  "text-meta": "text-(length:--fs-meta) leading-(--lh-meta)",
  "text-ui": "text-(length:--fs-ui) leading-(--lh-ui)",
  "text-prose": "text-(length:--fs-prose) leading-(--lh-prose)",
  "text-h2": "text-(length:--fs-h2) leading-(--lh-h2)",
  "text-h1": "text-(length:--fs-h1) leading-(--lh-h1)",
  // Radii.
  "rounded-control": "rounded-(--radius-control)",
  "rounded-card": "rounded-(--radius-card)",
  "rounded-bubble": "rounded-(--radius-bubble)",
});

/** A node the renderer draws: already checked, classes already mapped, nothing else carried over. */
export interface Node {
  type: ElementType;
  /** The mod's token classes that were kept, as the mod wrote them (for tests and reports). */
  tokens: string[];
  /** The class string to draw with (the mapped values). */
  class: string;
  text?: string;
  label?: string;
  value?: string;
  on?: Record<string, string>;
  children?: Node[];
}

export interface Issue {
  /** Where, for example `root.children[1]`. */
  path: string;
  message: string;
}

export type TreeResult = { ok: true; tree: Node; dropped: Issue[]; nodes: number; handlers: string[] } | { ok: false; error: string };

const HANDLER_ID = /^[a-z][a-z0-9_-]{0,47}$/;
export const isHandlerId = (s: unknown): s is string => typeof s === "string" && HANDLER_ID.test(s);

const isPlainObject = (v: unknown): v is Record<string, unknown> => {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
};

class Refused extends Error {}
const refuse = (path: string, why: string): never => {
  throw new Refused(`${path}: ${why}`);
};

/**
 * Checks what a mod's `view()` returned. Refuses the whole tree (so the host keeps the last good one) for
 * anything that cannot be drawn safely: an unknown element, a handler that is not an id, a value that
 * is not plain data, or a tree over the limits. Drops and reports what is only decoration: a class that
 * is not a theme token, a field the schema does not have.
 */
export function checkTree(raw: unknown): TreeResult {
  const dropped: Issue[] = [];
  const handlers = new Set<string>();
  let nodes = 0;
  const walk = (v: unknown, path: string, depth: number): Node => {
    if (depth > LIMITS.depth) refuse(path, `the tree is deeper than ${LIMITS.depth} levels`);
    if (++nodes > LIMITS.nodes) refuse(path, `the tree has more than ${LIMITS.nodes} nodes`);
    if (!isPlainObject(v)) return refuse(path, "a node must be a plain object");
    const type = v.type;
    if (typeof type !== "string" || !(ELEMENT_TYPES as readonly string[]).includes(type)) {
      return refuse(path, `unknown element type ${typeof type === "string" ? JSON.stringify(type.slice(0, 40)) : "(missing)"} (known: ${ELEMENT_TYPES.join(", ")})`);
    }
    const t = type as ElementType;
    for (const k of Object.keys(v)) {
      if (!(NODE_FIELDS as readonly string[]).includes(k)) dropped.push({ path, message: `field ${JSON.stringify(k.slice(0, 40))} is not part of the tree schema (dropped)` });
    }
    const out: Node = { type: t, tokens: [], class: "" };
    const textField = (k: "text" | "label" | "value"): string | undefined => {
      const x = v[k];
      if (x === undefined) return undefined;
      if (typeof x !== "string") return refuse(`${path}.${k}`, "must be a string");
      if (x.length > LIMITS.text) return refuse(`${path}.${k}`, `is longer than ${LIMITS.text} characters`);
      return x;
    };
    // class
    if (v.class !== undefined) {
      if (typeof v.class !== "string") return refuse(`${path}.class`, "must be a string");
      const parts = v.class.split(/\s+/).filter((p) => p !== "");
      if (parts.length > LIMITS.classes) refuse(`${path}.class`, `has more than ${LIMITS.classes} classes`);
      for (const p of parts) {
        if (Object.prototype.hasOwnProperty.call(TOKEN_CLASSES, p)) {
          if (!out.tokens.includes(p)) out.tokens.push(p);
        } else {
          dropped.push({ path: `${path}.class`, message: `${JSON.stringify(p.slice(0, 60))} is not a theme token class (dropped)` });
        }
      }
      out.class = out.tokens.map((p) => TOKEN_CLASSES[p]).join(" ");
    }
    // text, label, value
    const text = textField("text");
    if (text !== undefined) {
      if (HAS_TEXT.includes(t)) out.text = text;
      else dropped.push({ path: `${path}.text`, message: `a ${t} has no text (dropped)` });
    }
    const label = textField("label");
    if (label !== undefined) {
      if (t === "input" || t === "button") out.label = label;
      else dropped.push({ path: `${path}.label`, message: `a ${t} has no label (dropped)` });
    }
    const value = textField("value");
    if (value !== undefined) {
      if (t === "input") out.value = value;
      else dropped.push({ path: `${path}.value`, message: `a ${t} has no value (dropped)` });
    }
    if (t === "input" && out.label === undefined) refuse(`${path}.label`, "an input needs a label (its accessible name)");
    // on
    if (v.on !== undefined) {
      if (!isPlainObject(v.on)) return refuse(`${path}.on`, "must be an object of handler ids");
      const names = Object.keys(v.on);
      if (names.length > LIMITS.handlers) refuse(`${path}.on`, `has more than ${LIMITS.handlers} handlers`);
      const on: Record<string, string> = {};
      for (const ev of names) {
        if (!EVENTS[t].includes(ev)) refuse(`${path}.on.${ev.slice(0, 40)}`, `a ${t} has no "${ev.slice(0, 40)}" event (it takes: ${EVENTS[t].join(", ") || "none"})`);
        const id = v.on[ev];
        if (!isHandlerId(id)) refuse(`${path}.on.${ev}`, "a handler must be an id (lower-case letters, digits, - and _, at most 48), never code");
        on[ev] = id as string;
        handlers.add(id as string);
      }
      if (names.length > 0) out.on = on;
    }
    // children
    if (v.children !== undefined) {
      if (!Array.isArray(v.children)) return refuse(`${path}.children`, "must be a list");
      if (CONTAINERS.includes(t)) {
        out.children = v.children.map((c, i) => walk(c, `${path}.children[${i}]`, depth + 1));
      } else {
        dropped.push({ path: `${path}.children`, message: `a ${t} holds no children (dropped)` });
      }
    }
    return out;
  };
  try {
    const tree = walk(raw, "root", 1);
    return { ok: true, tree, dropped, nodes, handlers: [...handlers] };
  } catch (e) {
    if (e instanceof Refused) return { ok: false, error: e.message };
    // A getter or proxy that throws: the value is not plain data.
    return { ok: false, error: "root: the tree could not be read as plain data" };
  }
}

const SIZE_TOKENS = ["text-meta", "text-ui", "text-prose", "text-h2", "text-h1"];

/**
 * The class string of a node: the host's defaults, with a default left out where the mod chose its own
 * (a colour or a size), so two classes of one kind never compete.
 */
export function styleOf(node: Pick<Node, "tokens" | "class">, defaults: { size?: string; colour?: string; base?: string }): string {
  const ownColour = node.tokens.some((t) => t.startsWith("text-") && !SIZE_TOKENS.includes(t));
  const ownSize = node.tokens.some((t) => SIZE_TOKENS.includes(t));
  return [defaults.base ?? "", ownSize ? "" : (defaults.size ?? ""), ownColour ? "" : (defaults.colour ?? ""), node.class].filter((x) => x !== "").join(" ");
}

/** The key that says whether the drawn structure changed: the same tree except the text typed into inputs. */
export function structureKey(node: Node): string {
  return JSON.stringify(node, (k, v: unknown) => (k === "value" ? undefined : v));
}
