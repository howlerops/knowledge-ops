// The Customise screen's state (spec 0101): the items I can see, the one open for editing, and
// what saving, sharing and turning things on and off do. The server decides what is valid; the
// screen shows its answer at the path it names.

import { batch, signal } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { CustomItem, CustomItemRow, CustomKind } from "../api";
import { loadEffective, preview, sanitiseLayout } from "./custom";
import { me } from "./session";

export const KINDS: { id: CustomKind; title: string; hint: string }[] = [
  { id: "settings", title: "Settings", hint: "Colour mode, density, text size, sidebar, motion, sending and the start screen" },
  { id: "keys", title: "Keys", hint: "Keyboard chords for the commands" },
  { id: "theme", title: "Theme", hint: "Colours for light and dark, corner radius and fonts" },
  { id: "layout", title: "Layout", hint: "Where the sidebar, the screens and the panels go" },
];

/** The kind on show. */
export const kind = signal<CustomKind>("settings");

export const items = signal<CustomItemRow[]>([]);
export const itemsStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const itemsError = signal<string | null>(null);

/** What was last done, in a sentence ("Saved.", "Shared with Sales."). */
export const notice = signal<string | null>(null);
/** A failed action that is not a validation error (a team switch, a share). */
export const actionError = signal<string | null>(null);

export async function loadItems(): Promise<void> {
  itemsStatus.set("loading");
  try {
    const rows = await api.customItems();
    batch(() => {
      items.set(rows);
      itemsError.set(null);
      itemsStatus.set("ready");
    });
  } catch (e) {
    batch(() => {
      itemsError.set(describeError(e));
      itemsStatus.set("error");
    });
  }
}

/** Everything the screen shows is read again: my items and what is in effect. */
export async function refreshAll(): Promise<void> {
  await Promise.all([loadItems(), loadEffective()]);
}

export function teamName(scope: string): string {
  const id = scope.startsWith("team:") ? scope.slice(5) : scope;
  return me()?.teams?.find((t) => t.id === id)?.name ?? "a team";
}

// ---------------------------------------------------------------------------------------
// The open item

export interface Draft {
  id: string;
  isNew: boolean;
  kind: CustomKind;
  scope: "personal" | "org";
  name: string;
  mandatory: boolean;
  /** The version being edited (the `If-Match` of a save); null for a new item. */
  version: number | null;
  /** The content as last saved, as compact JSON, for "revert" and "unsaved changes". */
  saved: string;
  /** The current content for settings, keys and theme. */
  content: Record<string, unknown>;
  /** The layout as text, which the person edits. */
  text: string;
  savedName: string;
  savedMandatory: boolean;
}

export const draft = signal<Draft | null>(null);
export const saving = signal(false);
/** A refusal from the server: `path` is the JSON pointer it names (`/content/light/accent`, `/name`). */
export interface Refusal {
  path: string;
  reason: string;
  message: string;
}
export const refusal = signal<Refusal | null>(null);
/** The layout text is not JSON: nothing is previewed or saved. */
export const parseError = signal<string | null>(null);
/** The server holds a newer version than the one being edited. */
export const stale = signal<number | null>(null);
/**
 * A layout draft is shown only when asked for: arranging the shell again rebuilds the screen the
 * editor is on, so doing it on every key typed would take the keyboard from the text box.
 */
export const layoutPreviewOn = signal(false);

const uuid = (): string => {
  try {
    const c = (globalThis as { crypto?: { randomUUID?: () => string } }).crypto;
    if (c?.randomUUID) return c.randomUUID();
  } catch (_) {
    // fall through
  }
  const h = () => Math.floor(Math.random() * 0x10000).toString(16).padStart(4, "0");
  return `${h()}${h()}-${h()}-4${h().slice(1)}-a${h().slice(1)}-${h()}${h()}${h()}`;
};

const compact = (v: unknown): string => JSON.stringify(v);
const pretty = (v: unknown): string => JSON.stringify(v, null, 2);

/** Starts a new item of this kind. */
export function newItem(k: CustomKind, scope: "personal" | "org"): void {
  const content: Record<string, unknown> = k === "layout" ? {} : {};
  batch(() => {
    draft.set({
      id: uuid(),
      isNew: true,
      kind: k,
      scope,
      name: "",
      mandatory: false,
      version: null,
      saved: compact(content),
      content,
      text: k === "layout" ? pretty(EXAMPLE_LAYOUT) : "",
      savedName: "",
      savedMandatory: false,
    });
    refusal.set(null);
    parseError.set(null);
    stale.set(null);
    notice.set(null);
  });
  syncPreview();
}

/** The sidebar on the right, with Ask taking the rest. */
export const EXAMPLE_LAYOUT = {
  root: {
    id: "main",
    direction: "row",
    children: [
      { id: "ask", grow: 1 },
      { id: "sidebar", size: 264 },
    ],
  },
};

/** What the shell does with no layout, as a layout: the sidebar, then the open screen (which a layout need not name). */
export const BUILT_IN_LAYOUT = {
  root: { id: "main", direction: "row", children: [{ id: "sidebar" }] },
};

/** Opens one of the caller's items for editing. */
export async function openItem(id: string, force = false): Promise<void> {
  // The item is already open (it was just saved): keep what the person is typing instead of reading it over.
  if (!force && draft()?.id === id && !draft()?.isNew) return;
  actionError.set(null);
  try {
    const it = await api.customItem(id);
    load(it);
  } catch (e) {
    actionError.set(describeError(e));
  }
}

function load(it: CustomItem): void {
  const content = (it.content ?? {}) as Record<string, unknown>;
  batch(() => {
    draft.set({
      id: it.id,
      isNew: false,
      kind: it.kind,
      scope: it.scope === "org" ? "org" : "personal",
      name: it.name,
      mandatory: it.mandatory,
      version: it.version,
      saved: compact(content),
      content,
      text: it.kind === "layout" ? pretty(content) : "",
      savedName: it.name,
      savedMandatory: it.mandatory,
    });
    refusal.set(null);
    parseError.set(null);
    stale.set(null);
    notice.set(null);
  });
  syncPreview();
}

/** Drops the draft and what it previewed. */
export function closeEditor(): void {
  batch(() => {
    layoutPreviewOn.set(false);
    draft.set(null);
    refusal.set(null);
    parseError.set(null);
    stale.set(null);
    preview.set(null);
  });
}

/** Called when the screen is left: nothing previewed stays on. */
export function leaveCustomise(): void {
  closeEditor();
  notice.set(null);
  actionError.set(null);
}

/** The draft's content: the layout text parsed, or the form's object. Null when the text is not JSON. */
export function contentOf(d: Draft): Record<string, unknown> | null {
  if (d.kind !== "layout") return d.content;
  try {
    const v = JSON.parse(d.text === "" ? "{}" : d.text);
    if (typeof v !== "object" || v === null || Array.isArray(v)) {
      parseError.set("A layout is a JSON object: { \"root\": { ... } }.");
      return null;
    }
    parseError.set(null);
    return v as Record<string, unknown>;
  } catch (e) {
    parseError.set(`This is not valid JSON: ${e instanceof Error ? e.message : String(e)}`);
    return null;
  }
}

/** Shows the draft live: it overlays what is in effect until it is saved, reverted or closed. */
export function syncPreview(): void {
  const d = draft();
  if (!d) {
    preview.set(null);
    return;
  }
  const c = contentOf(d);
  // A layout the shell could not draw is not previewed (and the save would be refused).
  if (c === null || (d.kind === "layout" && (!layoutPreviewOn() || sanitiseLayout(c) === null))) {
    preview.set(null);
    return;
  }
  preview.set({ kind: d.kind, content: d.kind === "theme" ? usableTheme(c) : c });
}

const HEX = /^#([0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/;
const LENGTH = /^(0|\d{1,3}(\.\d{1,2})?(px|rem|em))$/;
const FONT = /^[A-Za-z0-9 ,'_-]{1,200}$/;

/** While a theme is typed, a half-written token is left out of the preview (the server still checks it on Save). */
function usableTheme(c: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, Record<string, string>> = {};
  for (const [g, tokens] of Object.entries(c)) {
    if (typeof tokens !== "object" || tokens === null) continue;
    for (const [t, v] of Object.entries(tokens as Record<string, unknown>)) {
      if (typeof v !== "string") continue;
      const ok = g === "theme" ? (t.startsWith("font-") ? FONT.test(v) : LENGTH.test(v)) : HEX.test(v);
      if (ok) (out[g] ??= {})[t] = v;
    }
  }
  return out;
}

function edit(fn: (d: Draft) => Draft): void {
  const d = draft();
  if (!d) return;
  batch(() => {
    draft.set(fn(d));
    refusal.set(null);
    notice.set(null);
  });
  syncPreview();
}

export function setName(name: string): void {
  edit((d) => ({ ...d, name }));
}
export function setMandatory(mandatory: boolean): void {
  edit((d) => ({ ...d, mandatory }));
}
export function setLayoutText(text: string): void {
  layoutPreviewOn.set(false);
  edit((d) => ({ ...d, text }));
}
/** Shows the layout draft in the app (or stops showing it). */
export function previewLayout(on: boolean): void {
  layoutPreviewOn.set(on);
  syncPreview();
}
/** A setting or a key: sets it, or removes it when `value` is undefined. */
export function setKey(key: string, value: unknown): void {
  edit((d) => {
    const content = { ...d.content };
    if (value === undefined) delete content[key];
    else content[key] = value;
    return { ...d, content };
  });
}
/** A theme token of a group (`light`, `dark` or `theme`); an empty value removes it. */
export function setToken(group: "light" | "dark" | "theme", token: string, value: string): void {
  edit((d) => {
    const g = { ...((d.content[group] as Record<string, unknown> | undefined) ?? {}) };
    if (value === "") delete g[token];
    else g[token] = value;
    const content = { ...d.content };
    if (Object.keys(g).length === 0) delete content[group];
    else content[group] = g;
    return { ...d, content };
  });
}

export const dirty = (d: Draft | null): boolean => {
  if (!d) return false;
  const c = d.kind === "layout" ? safeParse(d.text) : d.content;
  return d.isNew || d.name !== d.savedName || d.mandatory !== d.savedMandatory || compact(c) !== d.saved;
};

function safeParse(text: string): unknown {
  try {
    return JSON.parse(text === "" ? "{}" : text);
  } catch (_) {
    return text;
  }
}

/** Back to the last saved copy: the form and the preview return to it. */
export function revert(): void {
  const d = draft();
  if (!d) return;
  if (d.isNew) {
    closeEditor();
    return;
  }
  const content = JSON.parse(d.saved) as Record<string, unknown>;
  batch(() => {
    draft.set({ ...d, name: d.savedName, mandatory: d.savedMandatory, content, text: d.kind === "layout" ? pretty(content) : "" });
    refusal.set(null);
    parseError.set(null);
    notice.set(null);
  });
  syncPreview();
}

function refusedAt(e: unknown): Refusal | null {
  if (!(e instanceof ApiError) || e.code !== "invalid_item") return null;
  const d = e.details as { path?: unknown; reason?: unknown } | undefined;
  const path = typeof d?.path === "string" ? d.path : "";
  const reason = typeof d?.reason === "string" ? d.reason : e.message;
  return { path, reason, message: e.message };
}

/** Saves the draft: a new item is created, an existing one replaced at the version being edited. */
export async function save(): Promise<void> {
  const d = draft();
  if (!d || saving()) return;
  const content = contentOf(d);
  if (content === null) return;
  saving.set(true);
  batch(() => {
    refusal.set(null);
    notice.set(null);
    actionError.set(null);
    stale.set(null);
  });
  try {
    const saved = await api.putCustomItem(
      d.id,
      { kind: d.kind, name: d.name, scope: d.scope, content, ...(d.scope === "org" ? { mandatory: d.mandatory } : {}) },
      d.isNew ? undefined : (d.version ?? undefined),
    );
    batch(() => {
      draft.set({
        ...d,
        isNew: false,
        version: saved.version,
        saved: compact(content),
        savedName: d.name,
        savedMandatory: d.mandatory,
        content: d.kind === "layout" ? d.content : content,
      });
      notice.set(`Saved as version ${saved.version}.`);
    });
    // What is in effect changes with the save, so the preview hands over to the real thing.
    preview.set(null);
    await refreshAll();
    syncPreview();
  } catch (e) {
    const r = refusedAt(e);
    if (r) refusal.set(r);
    else if (e instanceof ApiError && e.code === "version_mismatch") {
      const current = (e.details as { current_version?: unknown } | undefined)?.current_version;
      stale.set(typeof current === "number" ? current : 0);
    } else actionError.set(describeError(e));
  } finally {
    saving.set(false);
  }
}

/** Discards the edits and reads the item again (after a version mismatch). */
export async function reloadLatest(): Promise<void> {
  const d = draft();
  if (!d) return;
  stale.set(null);
  await openItem(d.id, true);
}

export const deleteAsk = signal<string | null>(null);

/** Removes an item (mine, a team copy I may remove, or an organisation item as an admin). */
export async function remove(id: string): Promise<void> {
  deleteAsk.set(null);
  actionError.set(null);
  try {
    await api.deleteCustomItem(id);
    if (draft()?.id === id) closeEditor();
    notice.set("Deleted.");
    await refreshAll();
  } catch (e) {
    actionError.set(describeError(e));
  }
}

/** Shares one of mine with a team I am in; sharing again moves the team's copy to this version. */
export async function share(id: string, team: string): Promise<void> {
  actionError.set(null);
  notice.set(null);
  try {
    const copy = await api.shareCustomItem(id, team);
    notice.set(`Shared with ${teamName(team)} as version ${copy.version}. Members choose whether to turn it on.`);
    await loadItems();
  } catch (e) {
    actionError.set(describeError(e));
  }
}

/** Turns a team item on or off for me. Mandatory organisation items refuse (409) and stay on. */
export async function setTeamItem(id: string, on: boolean): Promise<void> {
  actionError.set(null);
  notice.set(null);
  try {
    if (on) await api.enableCustomItem(id);
    else await api.disableCustomItem(id);
    await refreshAll();
  } catch (e) {
    actionError.set(describeError(e));
  }
}

export function resetCustomise(): void {
  batch(() => {
    kind.set("settings");
    items.set([]);
    itemsStatus.set("idle");
    itemsError.set(null);
    notice.set(null);
    actionError.set(null);
    draft.set(null);
    refusal.set(null);
    parseError.set(null);
    stale.set(null);
    deleteAsk.set(null);
  });
}
