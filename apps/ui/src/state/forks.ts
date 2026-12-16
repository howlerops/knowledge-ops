// Branch from here, New chat from here, and Edit a question (spec 0228, ADR 0023). A fork is a new private thread of the
// person's own made on the server (POST /v1/threads/{id}/fork, spec 0227); this module asks for one from a turn of the open
// thread, opens it by its address (so what it holds comes from the server), and keeps the small state the screens show:
// which turn is waiting, a failure under a turn, the one-time note about messages left out, the edit field, and whether
// the list of branches is open. The code says fork and origin; "branch" in the router is a knowledge branch, not this.

import { batch, signal } from "nsh";
import { ApiError, api } from "../api";
import type { Forked, ThreadSummary } from "../api";
import { go } from "./router";
import { anyWorking, askText, askWhenOpened, current, newThread, refreshThreads, threads } from "./thread";
import type { Thread, Turn } from "./thread";

export type ForkMode = "branch" | "split";

/** The turn a fork is being made from, and how (an edit makes a branch at the turn before it). */
export const forking = signal<{ turn: number; mode: ForkMode | "edit" } | null>(null);
/** A fork that failed, by the turn's local id: said under that turn. */
export const forkErrors = signal<Record<number, string>>({});
/** "N earlier messages you can't see weren't copied": shown once, at the top of the branch it is about. */
export const leftOut = signal<{ thread: string; n: number } | null>(null);
/** The person's own question being edited, and its text. */
export const editing = signal<{ turn: number; text: string } | null>(null);
/** The list of branches of the open thread (the header's menu opens it). */
export const forksOpen = signal(false);

export const NOTHING_TO_CARRY = "There's nothing here you can carry over.";
const FAILED: Record<ForkMode, string> = {
  branch: "Couldn't branch. Try again.",
  split: "Couldn't start a new chat. Try again.",
};

// ---------------------------------------------------------------------------------------
// Words

/** The name of a fork whose first question has not named it yet: "Branch of ‹parent›", "From ‹parent›". */
export function forkTitle(title: string, kind: "branch" | "split" | "side" | null | undefined, parentTitle: string | null | undefined): string {
  if (title !== "") return title;
  if (kind === "branch") return parentTitle ? `Branch of ${parentTitle}` : "Branch of another conversation";
  if (kind === "split") return parentTitle ? `From ${parentTitle}` : "From another conversation";
  return "New conversation";
}

/** The header's title for the open thread. */
export function threadTitle(th: Thread | null): string {
  if (th === null) return "New conversation";
  return forkTitle(th.title, th.origin?.kind ?? null, th.origin?.parent_title ?? null);
}

/** A Recent row's title. */
export function rowTitle(row: ThreadSummary): string {
  return forkTitle(row.title, row.origin_kind ?? null, row.parent_title ?? null);
}

/** What the fork glyph says to a screen reader. */
export function kindLabel(kind: "branch" | "split"): string {
  return kind === "branch" ? "Branch" : "New chat from another";
}

/** "1 earlier message you can't see wasn't copied." / "3 earlier messages you can't see weren't copied." */
export function leftOutLine(n: number): string {
  return n === 1 ? "1 earlier message you can't see wasn't copied." : `${n} earlier messages you can't see weren't copied.`;
}

// ---------------------------------------------------------------------------------------
// Which turns offer what

/** A finished turn the reader can see and the server has stored: it offers Branch from here and New chat from here. */
export function canFork(t: Turn): boolean {
  return !t.hidden && t.status === "done" && t.serverId !== null && current()?.id != null;
}

/** The person's own question in a finished turn: it offers Edit. */
export function canEdit(t: Turn, person: string | null): boolean {
  return !t.hidden && t.status === "done" && t.serverId !== null && current()?.id != null && (t.asker === null || t.asker === person);
}

// ---------------------------------------------------------------------------------------
// Making a fork

function without(m: Record<number, string>, turnId: number): Record<number, string> {
  const next = { ...m };
  delete next[turnId];
  return next;
}

function failure(e: unknown, mode: ForkMode): string {
  return e instanceof ApiError && e.code === "nothing_to_carry" ? NOTHING_TO_CARRY : FAILED[mode];
}

/** The new thread goes to the top of Recent at once (the list is read again behind it). */
function listed(made: Forked, parentTitle: string): void {
  const kind = made.origin_kind ?? (made.origin?.kind === "branch" || made.origin?.kind === "split" ? made.origin.kind : null);
  const row: ThreadSummary = {
    id: made.id,
    title: made.title,
    role: made.role,
    owner: made.owner,
    shared: made.shared,
    created_at: made.created_at,
    updated_at: made.updated_at,
    origin_kind: kind,
    parent_title: made.parent_title ?? made.origin?.parent_title ?? parentTitle,
  };
  threads.update((l) => [row, ...l.filter((x) => x.id !== made.id)]);
  void refreshThreads();
}

async function fork(turnId: number, mode: ForkMode): Promise<void> {
  const th = current();
  const t = th?.turns.find((x) => x.id === turnId);
  if (!th?.id || !t || !canFork(t) || t.serverId === null || forking() !== null || anyWorking()) return;
  batch(() => {
    forking.set({ turn: turnId, mode });
    forkErrors.update((m) => without(m, turnId));
  });
  try {
    const made = await api.forkThread(th.id, t.serverId, mode);
    batch(() => {
      if (mode === "branch" && made.left_out > 0) leftOut.set({ thread: made.id, n: made.left_out });
      listed(made, th.title);
    });
    // The address opens it: the copies (or the carried summary) are read from the server.
    go({ screen: "ask", branch: null, thread: made.id });
  } catch (e) {
    forkErrors.update((m) => ({ ...m, [turnId]: failure(e, mode) }));
  } finally {
    forking.set(null);
  }
}

/** Branch from here: a new conversation with the turns up to this one. */
export function branchFrom(turnId: number): void {
  void fork(turnId, "branch");
}

/** New chat from here: a new, empty conversation that starts from a summary of this one. */
export function newChatFrom(turnId: number): void {
  void fork(turnId, "split");
}

// ---------------------------------------------------------------------------------------
// Edit a question

export function startEdit(turnId: number): void {
  const t = current()?.turns.find((x) => x.id === turnId);
  if (!t || forking() !== null) return;
  batch(() => {
    editing.set({ turn: turnId, text: t.question });
    forkErrors.update((m) => without(m, turnId));
  });
}

export function editText(text: string): void {
  editing.update((e) => (e === null ? e : { ...e, text }));
}

export function cancelEdit(): void {
  editing.set(null);
}

/**
 * Ask in a branch: the edited question is asked in a new branch made at the turn before it, so the original conversation
 * stays as it was. The first question has nothing before it: it is asked in a new, empty conversation.
 */
export async function askInBranch(): Promise<void> {
  const e = editing();
  const th = current();
  if (e === null || th === null || forking() !== null || anyWorking()) return;
  const text = e.text.trim();
  if (text === "") return;
  const at = th.turns.findIndex((x) => x.id === e.turn);
  if (at < 0) return;
  let before: Turn | null = null;
  for (let i = at - 1; i >= 0; i--) {
    const x = th.turns[i];
    if (!x.hidden && x.serverId !== null) {
      before = x;
      break;
    }
  }
  if (at === 0 || before === null || before.serverId === null || !th.id) {
    editing.set(null);
    newThread();
    go({ screen: "ask", branch: null, thread: null });
    // After the address has been synced (it clears a thread the address does not name), the question is asked.
    setTimeout(() => askText(text), 0);
    return;
  }
  forking.set({ turn: e.turn, mode: "edit" });
  try {
    const made = await api.forkThread(th.id, before.serverId, "branch");
    batch(() => {
      editing.set(null);
      if (made.left_out > 0) leftOut.set({ thread: made.id, n: made.left_out });
      listed(made, th.title);
    });
    askWhenOpened(made.id, text);
    go({ screen: "ask", branch: null, thread: made.id });
  } catch (err) {
    forkErrors.update((m) => ({ ...m, [e.turn]: failure(err, "branch") }));
  } finally {
    forking.set(null);
  }
}

// ---------------------------------------------------------------------------------------
// Moving between threads

/** Another thread is on screen: the edit, the failures, the list and a note about another branch are dropped. */
export function leaveThread(id: string | null): void {
  batch(() => {
    editing.set(null);
    forkErrors.set({});
    forksOpen.set(false);
    // The note is for the branch it was made with; a thread still loading (null) is not "another".
    const note = leftOut();
    if (note !== null && id !== null && id !== note.thread) leftOut.set(null);
  });
}
