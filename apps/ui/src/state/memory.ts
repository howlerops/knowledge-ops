// Personal memory (spec 0032): the caller's own notes, and the on/off switch. Private to the
// person; the server never returns anyone else's.

import { batch, signal } from "nsh";
import { api, describeError } from "../api";
import type { Memory, MemoryKind } from "../api";

export const memories = signal<Memory[]>([]);
export const memoryStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const memoryError = signal<string | null>(null);
/** null until the first answer from the server. */
export const memoryEnabled = signal<boolean | null>(null);
/** Something went wrong with a single action (save, delete, switch); shown on the page. */
export const memoryActionError = signal<string | null>(null);

export const KINDS: { id: MemoryKind; title: string; hint: string }[] = [
  { id: "about_me", title: "About you", hint: "Your role and what you focus on" },
  { id: "preference", title: "How you like answers", hint: "Length, format, what to lead with" },
  { id: "working_context", title: "What you're working on", hint: "Standing context for your questions" },
];

export async function refreshMemory(): Promise<void> {
  memoryStatus.set("loading");
  try {
    const [list, enabled] = await Promise.all([api.memories(), api.memoryEnabled()]);
    batch(() => {
      memories.set(list);
      memoryEnabled.set(enabled);
      memoryError.set(null);
      memoryStatus.set("ready");
    });
  } catch (e) {
    batch(() => {
      memoryError.set(describeError(e));
      memoryStatus.set("error");
    });
  }
}

/** The switch: optimistic, put back when the server refuses. */
export async function setEnabled(on: boolean): Promise<void> {
  const before = memoryEnabled();
  batch(() => {
    memoryEnabled.set(on);
    memoryActionError.set(null);
  });
  try {
    await api.setMemoryEnabled(on);
  } catch (e) {
    batch(() => {
      memoryEnabled.set(before);
      memoryActionError.set(describeError(e));
    });
  }
}

export async function add(kind: MemoryKind, text: string): Promise<boolean> {
  memoryActionError.set(null);
  try {
    const m = await api.addMemory(kind, text.trim());
    memories.update((l) => [...l, m]);
    return true;
  } catch (e) {
    memoryActionError.set(describeError(e));
    return false;
  }
}

export async function edit(id: string, text: string): Promise<boolean> {
  memoryActionError.set(null);
  try {
    const m = await api.updateMemory(id, text.trim());
    memories.update((l) => l.map((x) => (x.id === id ? m : x)));
    return true;
  } catch (e) {
    memoryActionError.set(describeError(e));
    return false;
  }
}

export async function remove(id: string): Promise<boolean> {
  memoryActionError.set(null);
  try {
    await api.deleteMemory(id);
    memories.update((l) => l.filter((x) => x.id !== id));
    return true;
  } catch (e) {
    memoryActionError.set(describeError(e));
    return false;
  }
}

/**
 * After a "noted" turn: has a memory been added or changed since the list we hold? The server
 * remembers in the background, so this looks a few times. True also refreshes the list.
 */
export async function remembered(): Promise<boolean> {
  const known = new Map(memories().map((m) => [m.id, m.updated_at]));
  for (const wait of [0, 1500, 4000]) {
    if (wait > 0) await new Promise((r) => setTimeout(r, wait));
    try {
      const list = await api.memories();
      if (list.some((m) => known.get(m.id) !== m.updated_at)) {
        memories.set(list);
        return true;
      }
    } catch (_) {
      return false;
    }
  }
  return false;
}

export function resetMemory(): void {
  batch(() => {
    memories.set([]);
    memoryStatus.set("idle");
    memoryError.set(null);
    memoryEnabled.set(null);
    memoryActionError.set(null);
  });
}
