// The command palette (spec 0191): Ctrl/Cmd+K and the sidebar's search open it. It jumps to any screen,
// finds conversations by title and files by name (the server's `q` search on /v1/files), and starts an
// ask from what was typed. Static entries and conversations are filtered here; files come from the
// server after a short pause, so the palette never filters what the server already ranked.

import { batch, signal } from "nsh";
import { api } from "../api";
import type { VaultItem } from "../api";
import { go, SCREENS } from "./router";
import type { Screen } from "./router";
import { can, signOut } from "./session";
import { drawerOpen, focusRequest } from "./shell";
import { ask as askDraft, draft, goAsk, newThread, threads } from "./thread";
import { setLook, look, LOOKS } from "../ui/looks";
import type { IconName } from "../ui/Icon";

export const paletteOpen = signal(false);
export const paletteQuery = signal("");
export const paletteFiles = signal<VaultItem[]>([]);
export const paletteLoading = signal(false);

export interface Entry {
  id: string;
  label: string;
  group: string;
  keywords?: string[];
  /** A line under the label. */
  detail?: string;
  icon: IconName;
  run: () => void;
}

export function openPalette(): void {
  batch(() => {
    paletteQuery.set("");
    paletteFiles.set([]);
    paletteLoading.set(false);
    paletteOpen.set(true);
  });
}

export function closePalette(): void {
  paletteOpen.set(false);
  stopSearch();
}

export function togglePalette(): void {
  if (paletteOpen()) closePalette();
  else openPalette();
}

let timer: ReturnType<typeof setTimeout> | null = null;
let run = 0;

function stopSearch(): void {
  run++;
  if (timer !== null) clearTimeout(timer);
  timer = null;
}

/** Files by name: asks the server 250 ms after the last keystroke; a late answer for an older query is dropped. */
export function setPaletteQuery(q: string): void {
  paletteQuery.set(q);
  stopSearch();
  const mine = run;
  if (q.trim() === "") {
    batch(() => {
      paletteFiles.set([]);
      paletteLoading.set(false);
    });
    return;
  }
  paletteLoading.set(true);
  timer = setTimeout(async () => {
    timer = null;
    try {
      const page = await api.files({ q: q.trim(), in: "name", limit: 6, sort: "name" });
      if (mine !== run) return;
      batch(() => {
        paletteFiles.set(page.items);
        paletteLoading.set(false);
      });
    } catch (_) {
      if (mine !== run) return;
      batch(() => {
        paletteFiles.set([]);
        paletteLoading.set(false);
      });
    }
  }, 250);
}

function open(screen: Screen): void {
  if (screen === "ask") goAsk();
  else if (screen === "settings") go({ screen: "settings", branch: null, section: can("admin") ? "models" : "customise" });
  else go({ screen, branch: null });
  drawerOpen.set(false);
}

/** Starts an ask from the palette's text, in a fresh conversation. */
export function askFromPalette(text: string): void {
  newThread();
  go({ screen: "ask", branch: null, thread: null });
  drawerOpen.set(false);
  // After the address has been synced (it clears a thread the address does not name), the question is asked.
  setTimeout(() => {
    draft.set(text);
    askDraft();
    focusRequest.update((n) => n + 1);
  }, 0);
}

/** Every entry the palette can show for the query now, in the order it shows them. */
export function entries(q: string): Entry[] {
  const text = q.trim();
  const out: Entry[] = [];
  if (text !== "") {
    out.push({
      id: "ask:",
      label: `Ask: ${text}`,
      group: "Ask",
      icon: "spark",
      detail: "Start a new conversation with this question",
      run: () => askFromPalette(text),
    });
  }
  const has = (s: string, extra: string[] = []) => text === "" || [s, ...extra].some((x) => x.toLowerCase().includes(text.toLowerCase()));
  for (const s of SCREENS) {
    if (has(s.label, ["go to", "open"])) out.push({ id: `screen:${s.id}`, label: s.label, group: "Go to", icon: s.icon, detail: undefined, run: () => open(s.id) });
  }
  const actions: Entry[] = [
    { id: "act:new", label: "New question", group: "Actions", icon: "plus", run: () => { newThread(); go({ screen: "ask", branch: null, thread: null }); drawerOpen.set(false); focusRequest.update((n) => n + 1); } },
    { id: "act:customise", label: "Customise", group: "Actions", icon: "pen", keywords: ["theme", "look", "appearance", "settings"], run: () => go({ screen: "settings", branch: null, section: "customise" }) },
    // One row per look not in use: "Switch to the Glass look".
    ...LOOKS.filter((l) => l.id !== look()).map((l): Entry => ({ id: `act:look:${l.id}`, label: `Switch to the ${l.label} look`, group: "Actions", icon: "gear", keywords: ["theme", "look", "iron rain", "glass", "classic", "appearance", "gold"], run: () => setLook(l.id) })),
    { id: "act:out", label: "Sign out", group: "Actions", icon: "logout", run: signOut },
  ];
  if (can("admin")) actions.splice(2, 0, { id: "act:settings", label: "Settings", group: "Actions", icon: "gear", keywords: ["models", "admin"], run: () => open("settings") });
  for (const a of actions) if (has(a.label, a.keywords)) out.push(a);
  const matching = threads().filter((t) => has(t.title || "New conversation")).slice(0, text === "" ? 5 : 8);
  for (const t of matching) {
    out.push({ id: `thread:${t.id}`, label: t.title || "New conversation", group: "Conversations", icon: "chat", run: () => { go({ screen: "ask", branch: null, thread: t.id }); drawerOpen.set(false); } });
  }
  for (const f of paletteFiles()) {
    out.push({ id: `file:${f.id}`, label: f.name, group: "Files", icon: "file", run: () => { go({ screen: "vault", branch: null, thread: null, item: f.id }); drawerOpen.set(false); } });
  }
  return out;
}
