// Side chats on the Ask screen (spec 0232, ADR 0023 rule 4). A side chat is a small conversation anchored to one turn of
// the thread on screen, with that thread's audience (spec 0231). thread.ts holds the side chat in the panel (`sideThread`)
// and asks in it with the same per-thread streams as the thread itself; this module keeps what the screens need around it:
// whether the panel is open, opening one from a turn or a chip, closing it, the address (`/t/<thread>?side=<id>`), the chips
// under the anchor turns, Bring back, and the words.

import { batch, computed, signal } from "nsh";
import { ApiError, api } from "../api";
import type { ThreadSide } from "../api";
import { go, location } from "./router";
import { addStoredTurn, current, dropSide, endedAt, live, loadSide, sideLoad, sideThread, startSide } from "./thread";
import type { Turn } from "./thread";

/** The panel (beside the chat, or a sheet over it on a phone) is open: on a side chat, one being read, or a new one. */
export const sideOpen = computed(() => sideThread() !== null || sideLoad() !== "idle");

/** Bring back to the main chat: being sent, its failure, or that it went (said under the button). */
export const bringing = signal<{ busy: boolean; error: string | null; done: boolean }>({ busy: false, error: null, done: false });

export const BRING_NOTHING = "There's nothing in this side chat to bring back yet.";
export const BRING_FAILED = "Couldn't bring it back. Try again.";
export const BRING_DONE = "Brought back to the main chat.";

function resetBringing(): void {
  bringing.set({ busy: false, error: null, done: false });
}

// ---------------------------------------------------------------------------------------
// Which turns offer what

/** A finished, stored turn of a main conversation the reader may ask in: its More actions offer Side chat. */
export function canOpenSide(t: Turn): boolean {
  const th = current();
  if (th === null || !th.id || th.role === "viewer" || th.origin?.kind === "side") return false;
  return !t.hidden && t.status === "done" && t.serverId !== null && t.fromSide === null;
}

/** The side chats on a turn of the thread on screen, newest activity first (as the server lists them). */
export function sidesOn(t: Turn): ThreadSide[] {
  const id = t.serverId;
  if (id === null) return [];
  return (current()?.sides ?? []).filter((s) => s.turn === id);
}

/** A side chat's visible turns: the panel's own count when it is the one open there, else the server's. */
export function sideCount(row: ThreadSide): number {
  const s = sideThread();
  if (s !== null && s.id === row.id) return s.turns.filter((t) => !t.hidden && t.serverId !== null).length;
  return row.turns;
}

/** An answer of the person's is being written in the side chat (here, or on the server for another page). */
export function sideAnswering(row: ThreadSide): boolean {
  if (live()[row.id] === true) return true;
  return row.running === true && endedAt()[row.id] === undefined;
}

/** "Side chat · 3", or "Side chat" while it has no turns. */
export function chipText(n: number): string {
  return n > 0 ? `Side chat · ${n}` : "Side chat";
}

/** What the chip says to a screen reader: its text, and that it is answering. */
export function chipLabel(row: ThreadSide): string {
  return `${chipText(sideCount(row))}${sideAnswering(row) ? ", answering" : ""}`;
}

/**
 * The first lines of a turn's reply as plain text, for the quote at the top of the panel: no blocks, no citation markers,
 * no Markdown marks.
 */
export function anchorText(t: Turn): string {
  const raw = t.answer?.text ?? t.clarify ?? t.unanswered?.text ?? t.noted?.text ?? "";
  return raw
    .replace(/```[\s\S]*?(```|$)/g, " ")
    .replace(/\s*\[A?\d+\]/g, "")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^\s{0,3}(#{1,6}|>|[-*+]|\d+\.)\s+/gm, "")
    .replace(/[*_`~|]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** The anchor turn of the side chat in the panel, in the thread on screen (null when this reader can't see it). */
export const anchorTurn = computed<Turn | null>(() => {
  const at = sideThread()?.origin?.turn ?? null;
  if (at === null) return null;
  return current()?.turns.find((t) => t.serverId === at && !t.hidden) ?? null;
});

/** The side chat in the panel has an answer: Bring back is offered from then on. */
export const hasAnswer = computed(() => (sideThread()?.turns ?? []).some((t) => !t.hidden && t.serverId !== null && t.status === "done"));

// ---------------------------------------------------------------------------------------
// Opening and closing

/**
 * Side chat on a turn: the newest side chat on it opens; a turn with none opens a new one at once (made on the server by its
 * first question). A document open beside the chat gives the panel up.
 */
export function openSideOn(turn: Turn): void {
  const th = current();
  if (!th?.id || !canOpenSide(turn)) return;
  const existing = sidesOn(turn)[0];
  resetBringing();
  if (existing) {
    openSideChat(existing.id);
    return;
  }
  startSide(turn);
  const l = location();
  if (l.side || l.doc) go({ screen: "ask", branch: null, thread: th.id, doc: null, side: null });
}

/** Opens a side chat of the thread on screen by its id (a chip, the card of a side chat brought back). */
export function openSideChat(id: string): void {
  const th = current();
  if (!th?.id) return;
  resetBringing();
  if (location().side === id && sideThread()?.id === id) return;
  go({ screen: "ask", branch: null, thread: th.id, side: id });
}

/** Closes the panel. An answer still coming in the side chat goes on (its chip says so). */
export function closeSide(): void {
  const l = location();
  batch(() => {
    resetBringing();
    dropSide();
  });
  if (l.screen === "ask" && l.side) go({ screen: "ask", branch: null, thread: l.thread ?? null, side: null });
}

/**
 * The address says which side chat the panel shows (or none). A new side chat, before its first question, has no address
 * of its own: it stays while the address is its main conversation with nothing else open beside it.
 */
export function syncSide(thread: string | null, side: string | null, doc: string | null): void {
  if (side !== null && thread !== null) {
    if (sideThread()?.id !== side) resetBringing();
    void loadSide(side);
    return;
  }
  const s = sideThread();
  if (s !== null && s.id === null && s.origin?.parent === thread && doc === null) return;
  if (s !== null || sideLoad() !== "idle") {
    resetBringing();
    dropSide();
  }
}

// ---------------------------------------------------------------------------------------
// Bring back

/** Posts a short summary of the side chat into its main conversation, as a turn there; the panel stays open. */
export async function bringBack(): Promise<void> {
  const s = sideThread();
  const parent = s?.origin?.kind === "side" ? s.origin.parent : null;
  if (s === null || !s.id || parent === null || bringing().busy || s.role === "viewer") return;
  const id = s.id;
  bringing.set({ busy: true, error: null, done: false });
  try {
    const turn = await api.bringBack(id);
    addStoredTurn(parent, turn);
    bringing.set({ busy: false, error: null, done: true });
  } catch (e) {
    const nothing = e instanceof ApiError && e.code === "nothing_to_bring";
    bringing.set({ busy: false, error: nothing ? BRING_NOTHING : BRING_FAILED, done: false });
  }
}
